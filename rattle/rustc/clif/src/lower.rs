// Copyright 2026 Helix Aero
// SPDX-License-Identifier: Apache-2.0

//! The control flow, the calls and the memory of a function.

use crate::abi::{self, Slot, Way};
use crate::order::{self, Item, Order};
use crate::{Extern, Target, Unsupported};
use cranelift_codegen::entity::SecondaryMap;
use cranelift_codegen::ir::{
    self, ArgumentExtension, ArgumentPurpose, Block, BlockArg, BlockCall, ExceptionTable,
    ExceptionTableItem, FuncRef, Function, GlobalValue, GlobalValueData, Inst, InstructionData,
    Opcode, SigRef, SourceLoc, StackSlot, Type, types,
};
use rattle_flat::flat_ir::*;
use rattle_flat::object::{Runtime, Symbol};
use rattle_flat::quick::Backend;
use rattle_flat::quick::builder::Builder;
use rattle_flat::quick::emit::landing::UNWOUND;
use rattle_flat::quick::fold::bytes::{extend, to_float, to_word};
use rattle_flat::quick::fold::{self, address, vectors as whole};

pub type Result<T> = std::result::Result<T, Unsupported>;

/// What a value of the source is here: one flat value, or two for an integer of 128 bits.
///
/// An integer's bytes above its type's are unknown.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Held {
    pub low: Value,
    pub high: Value,
}

pub const NOT_HELD: Held = Held { low: NONE, high: NONE };

pub fn one(low: Value) -> Held {
    Held { low, high: NONE }
}

pub fn two(low: Value, high: Value) -> Held {
    Held { low, high }
}

pub struct Call {
    pub source: SourceLoc,
    pub tag: Option<u32>,
}

pub struct Lowered {
    pub externs: Vec<Extern>,
    pub calls: Vec<Call>,
}

#[derive(Clone, Copy)]
enum Callee {
    Direct(u32),
    Pointer(Value),
}

/// A loop's labels: one for the ways in, and one for the ends of turns.
struct OpenLoop {
    outside: Label,
    turn: Label,
    /// Which entry comes next, if there are several.
    choice: Variable,
    is_open: bool,
}

pub struct Lowerer<'a> {
    pub func: &'a Function,
    pub b: &'a mut Builder,
    pub(crate) values: SecondaryMap<ir::Value, Held>,
    variables: SecondaryMap<ir::Value, Held>,
    labels: SecondaryMap<Block, Label>,
    ways_in: SecondaryMap<Block, u32>,
    entry_of: SecondaryMap<Block, (u32, u32)>,
    loops: Vec<OpenLoop>,
    slots: SecondaryMap<StackSlot, Value>,
    functions: SecondaryMap<FuncRef, u32>,
    globals: SecondaryMap<GlobalValue, u32>,
    out: Lowered,
    exception: Value,
    barrier: Value,
    struct_result: Value,
    trap: u32,
    is_rare: bool,
}

pub fn lower(backend: &mut Backend, func: &Function, pads: bool) -> Result<Lowered> {
    let Some(entry) = func.layout.entry_block() else {
        return Err(Unsupported::Case("a function without blocks"));
    };
    backend.clear();
    let order = order::order(func, entry);
    let mut l = Lowerer {
        func,
        b: &mut backend.b,
        values: SecondaryMap::with_default(NOT_HELD),
        variables: SecondaryMap::with_default(NOT_HELD),
        labels: SecondaryMap::with_default(NONE),
        ways_in: SecondaryMap::new(),
        entry_of: SecondaryMap::with_default((NONE, 0)),
        loops: Vec::new(),
        slots: SecondaryMap::with_default(NONE),
        functions: SecondaryMap::with_default(NONE),
        globals: SecondaryMap::with_default(NONE),
        out: Lowered { externs: Vec::new(), calls: Vec::new() },
        exception: NONE,
        barrier: NONE,
        struct_result: NONE,
        trap: 0,
        is_rare: false,
    };
    l.trap = l.b.name(Symbol::Runtime(Runtime::Panic));
    l.receive(entry)?;
    let object = l.make_objects(pads)?;
    l.prepare_blocks(&order);
    for &item in &order.items {
        match item {
            Item::Block(block) => l.block(entry, block)?,
            Item::Start(number) => l.start_loop(&order, number),
            Item::End(number) => {
                let it = &l.loops[number as usize];
                if it.is_open {
                    l.b.end_loop(it.turn);
                }
            }
        }
    }
    let out = l.out;
    backend.landing.slot = object;
    Ok(out)
}

pub fn check(ty: Type) -> Result<()> {
    match ty {
        types::I8 | types::I16 | types::I32 | types::I64 | types::I128 | types::F32 | types::F64 => Ok(()),
        _ if ty.is_vector() && ty.bits() == 128 => Ok(()),
        types::F16 | types::F128 => Err(Unsupported::Case("a float of 16 or 128 bits")),
        _ => Err(Unsupported::Case("a vector that isn't 128 bits long")),
    }
}

/// Whether a value of the type can at least be loaded, stored and passed on.
fn check_moved(ty: Type) -> Result<()> {
    let is_small = ty.is_vector() && matches!(ty.bytes(), 2 | 4 | 8);
    if is_small || matches!(ty, types::F16 | types::F128) { Ok(()) } else { check(ty) }
}

/// The width at which a float or vector of at most 8 bytes goes between the kinds of registers.
fn width_in_xmm(ty: Type) -> u8 {
    width(ty).max(4)
}

pub fn width(ty: Type) -> u8 {
    ty.bytes() as u8
}

/// The width at which to compute with an integer.
pub fn wide(ty: Type) -> u8 {
    width(ty).max(4)
}

impl<'a> Lowerer<'a> {
    pub fn ty(&self, value: ir::Value) -> Type {
        self.func.dfg.value_type(value)
    }

    pub fn held(&self, value: ir::Value) -> Held {
        let value = self.func.dfg.resolve_aliases(value);
        let held = self.values[value];
        debug_assert!(held.low != NONE, "{value} isn't defined here");
        held
    }

    pub fn word(&self, value: ir::Value) -> Value {
        self.held(value).low
    }

    /// The word with nothing unknown above the type's bytes.
    pub fn clean(&mut self, value: ir::Value, is_signed: bool) -> Value {
        let (word, width) = (self.word(value), width(self.ty(value)));
        extend(self.b, word, width, is_signed)
    }

    pub fn number(&mut self, number: u64) -> Value {
        fold::constant(self.b, number)
    }

    pub fn give(&mut self, inst: Inst, held: Held) -> Result<()> {
        let result = self.func.dfg.first_result(inst);
        check_moved(self.ty(result))?;
        self.values[result] = held;
        Ok(())
    }

    pub fn give_both(&mut self, inst: Inst, first: Held, second: Held) -> Result<()> {
        let &[one, two] = self.func.dfg.inst_results(inst) else {
            return Err(Unsupported::Case("an instruction with an odd number of results"));
        };
        check(self.ty(one))?;
        self.values[one] = first;
        self.values[two] = second;
        Ok(())
    }

    fn receive(&mut self, entry: Block) -> Result<()> {
        let assignment = abi::parameters(&self.func.signature)?;
        abi::results(&self.func.signature)?;
        self.b.stack_parameters = assignment.stack_words;
        let parameters = self.func.dfg.block_params(entry);
        let mut words = Vec::with_capacity(assignment.ways.len());
        for (way, &parameter) in assignment.ways.iter().zip(parameters) {
            check_moved(self.ty(parameter))?;
            let is_float = abi::is_in_xmm(self.ty(parameter));
            match *way {
                Way::One(slot) => {
                    let first = self.incoming(slot, is_float);
                    let is_long = matches!(slot, Slot::Stack(_)) && self.ty(parameter).bytes() == 16;
                    let second = match slot {
                        Slot::Stack(at) if is_long => self.incoming(Slot::Stack(at + 1), false),
                        _ => NONE,
                    };
                    words.push(vec![first, second]);
                }
                Way::Two(low, high) => {
                    let low = self.incoming(low, false);
                    words.push(vec![low, self.incoming(high, false)]);
                }
                Way::Address(slot) => words.push(vec![self.incoming(slot, false)]),
                Way::Struct(start, count) => {
                    words.push((start..start + count).map(|at| self.incoming(Slot::Stack(at), false)).collect());
                }
            }
        }
        for (index, &parameter) in parameters.iter().enumerate() {
            let (ty, words) = (self.ty(parameter), &words[index]);
            let held = match assignment.ways[index] {
                Way::One(Slot::Stack(_)) if ty.bytes() == 16 => {
                    one(self.join(words[0], words[1]))
                }
                Way::One(Slot::Stack(_)) if abi::is_in_xmm(ty) => {
                    one(to_float(self.b, words[0], width_in_xmm(ty)))
                }
                Way::One(_) => one(words[0]),
                Way::Two(..) => two(words[0], words[1]),
                Way::Address(_) => {
                    let from = address::address(self.b, words[0]);
                    one(whole::load(self.b, from))
                }
                Way::Struct(..) => {
                    let start = self.b.object(8 * words.len() as u32, 16);
                    for (at, &word) in words.iter().enumerate() {
                        let to = address::advance(self.b, address::address(self.b, start), 8 * at as u64);
                        address::store(self.b, to, 8, word);
                    }
                    one(start)
                }
            };
            self.values[parameter] = held;
            if self.func.signature.params[index].purpose == ArgumentPurpose::StructReturn {
                self.struct_result = held.low;
            }
        }
        Ok(())
    }

    fn incoming(&mut self, slot: Slot, is_float: bool) -> Value {
        match slot {
            Slot::Register(register) => {
                let class = if is_float { FLOAT } else { 8 };
                self.b.push(op(Kind::Incoming, 8, register, class, ANY, ANY))
            }
            Slot::Stack(at) => self.b.push(Op { x: ON_STACK, ..marker(Kind::Incoming, 0, at) }),
        }
    }

    /// Gives the object that holds an exception's address, or `NONE`.
    fn make_objects(&mut self, pads: bool) -> Result<Object> {
        for (slot, data) in self.func.sized_stack_slots.iter() {
            let align = 1u32 << data.align_shift.max(3);
            if !fold::storage::may_align(data.size, align as u64) {
                return Err(Unsupported::Case("a stack slot with a large alignment"));
            }
            self.slots[slot] = fold::storage::storage(self.b, data.size.max(1), align, pads);
        }
        let (mut unwinds, mut fences) = (false, false);
        for block in self.func.layout.blocks() {
            for inst in self.func.layout.block_insts(block) {
                fences |= self.func.dfg.insts[inst].opcode() == Opcode::Fence;
            }
            if let Some(last) = self.func.layout.last_inst(block) {
                unwinds |= self.func.dfg.insts[last].exception_table().is_some();
            }
        }
        if fences {
            self.barrier = self.b.object(8, 8);
            let nothing = self.number(0);
            let to = address::address(self.b, self.barrier);
            address::store(self.b, to, 8, nothing);
        }
        if !unwinds {
            return Ok(NONE);
        }
        self.exception = self.b.object(8, 8);
        self.b.push(op(Kind::Expose, 8, 0, 8, self.exception, ANY));
        Ok(self.b.at(self.exception).c)
    }

    fn prepare_blocks(&mut self, order: &Order) {
        for block in self.func.layout.blocks() {
            let Some(last) = self.func.layout.last_inst(block) else {
                continue;
            };
            for call in self.func.dfg.insts[last]
                .branch_destination(&self.func.dfg.jump_tables, &self.func.dfg.exception_tables)
            {
                self.ways_in[call.block(&self.func.dfg.value_lists)] += 1;
            }
        }
        for (number, it) in order.loops.iter().enumerate() {
            for (index, &entry) in it.entries.iter().enumerate() {
                self.entry_of[entry] = (number as u32, index as u32);
            }
            let open = OpenLoop {
                outside: self.b.label(),
                turn: self.b.label(),
                choice: if it.entries.len() > 1 { self.b.variable(false) } else { NONE },
                is_open: false,
            };
            self.loops.push(open);
        }
        for &item in &order.items {
            let Item::Block(block) = item else {
                continue;
            };
            self.labels[block] = self.b.label();
            if self.ways_in[block] == 1 && self.entry_of[block].0 == NONE {
                continue;
            }
            if Some(block) == self.func.layout.entry_block() && self.ways_in[block] == 0 {
                continue;
            }
            for &parameter in self.func.dfg.block_params(block) {
                let ty = self.ty(parameter);
                let low = self.b.variable(abi::is_in_xmm(ty));
                let high = if ty == types::I128 { self.b.variable(false) } else { NONE };
                self.variables[parameter] = two(low, high);
            }
        }
    }

    fn start_loop(&mut self, order: &Order, number: u32) {
        let it = &self.loops[number as usize];
        let (outside, turn, choice) = (it.outside, it.turn, it.choice);
        self.b.bind(outside);
        if !self.b.is_reached {
            return;
        }
        self.loops[number as usize].is_open = true;
        self.b.start_loop(turn);
        if choice == NONE {
            return;
        }
        let entries = &order.loops[number as usize].entries;
        let chosen = self.b.get(choice);
        for (index, &entry) in entries.iter().enumerate().skip(1) {
            let index = self.number(index as u64);
            self.b.branch(EQUAL, 4, chosen, index, self.labels[entry]);
        }
        self.b.jump(self.labels[entries[0]]);
    }

    fn block(&mut self, entry: Block, block: Block) -> Result<()> {
        if block != entry || self.ways_in[block] > 0 {
            self.b.bind(self.labels[block]);
        }
        if !self.b.is_reached {
            return Ok(());
        }
        self.is_rare = self.func.layout.is_cold(block);
        for &parameter in self.func.dfg.block_params(block) {
            let from = self.variables[parameter];
            if from.low != NONE {
                check_moved(self.ty(parameter))?;
                let low = self.b.get(from.low);
                let high = if from.high == NONE { NONE } else { self.b.get(from.high) };
                self.values[parameter] = two(low, high);
            }
        }
        for inst in self.func.layout.block_insts(block) {
            self.inst(inst)?;
        }
        Ok(())
    }

    fn inst(&mut self, inst: Inst) -> Result<()> {
        let data = self.func.dfg.insts[inst];
        let opcode = data.opcode();
        match data {
            InstructionData::Jump { destination, .. } => {
                self.follow(destination, &[]);
                Ok(())
            }
            InstructionData::Brif { arg, blocks, .. } => {
                self.branch(arg, blocks[0], blocks[1]);
                Ok(())
            }
            InstructionData::BranchTable { arg, table, .. } => {
                self.table(arg, table);
                Ok(())
            }
            InstructionData::Trap { opcode: Opcode::Trap, .. } => {
                self.stop();
                Ok(())
            }
            InstructionData::CondTrap { arg, .. } => {
                let past = self.b.label();
                let word = self.test_word(arg);
                let zero = self.number(0);
                let condition = if opcode == Opcode::Trapz { NOT_EQUAL } else { EQUAL };
                self.b.branch(condition, wide(self.ty(arg)), word, zero, past);
                self.stop();
                self.b.bind(past);
                Ok(())
            }
            InstructionData::Call { func_ref, .. } => {
                let signature = self.func.dfg.ext_funcs[func_ref].signature;
                let callee = Callee::Direct(self.function(func_ref));
                let results = self.call(inst, callee, signature, self.func.dfg.inst_args(inst), None)?;
                self.give_all(inst, &results)
            }
            InstructionData::CallIndirect { sig_ref, .. } => {
                let args = self.func.dfg.inst_args(inst);
                let callee = Callee::Pointer(self.word(args[0]));
                let results = self.call(inst, callee, sig_ref, &args[1..], None)?;
                self.give_all(inst, &results)
            }
            InstructionData::TryCall { func_ref, exception, .. } => {
                let callee = Callee::Direct(self.function(func_ref));
                self.try_call(inst, callee, self.func.dfg.inst_args(inst), exception)
            }
            InstructionData::TryCallIndirect { exception, .. } => {
                let args = self.func.dfg.inst_args(inst);
                let callee = Callee::Pointer(self.word(args[0]));
                self.try_call(inst, callee, &args[1..], exception)
            }
            InstructionData::MultiAry { opcode: Opcode::Return, .. } => self.send_back(inst),
            InstructionData::FuncAddr { func_ref, .. } => {
                let name = self.function(func_ref);
                let place = self.b.push(marker(Kind::Symbol, name, 0));
                self.give(inst, one(place))
            }
            InstructionData::UnaryGlobalValue { global_value, .. } => {
                let place = self.global(inst, global_value, opcode == Opcode::TlsValue)?;
                self.give(inst, one(place))
            }
            InstructionData::StackAddr { stack_slot, offset, .. } => {
                let start = self.slots[stack_slot];
                let place = address::advance(self.b, address::address(self.b, start), i64::from(offset) as u64);
                let place = address::pointer(self.b, place);
                self.give(inst, one(place))
            }
            InstructionData::Load { arg, offset, .. } => {
                self.load(inst, opcode, self.word(arg), i64::from(offset))
            }
            InstructionData::Store { args, offset, .. } => {
                self.store(opcode, args[0], self.word(args[1]), i64::from(offset))
            }
            InstructionData::NullAry { opcode: Opcode::Nop | Opcode::SequencePoint } => Ok(()),
            InstructionData::NullAry { opcode: Opcode::Fence } => {
                let nothing = self.number(0);
                self.b.push(op(Kind::Atomic, 8, FETCH_ADD, 8, self.barrier, nothing));
                Ok(())
            }
            InstructionData::AtomicRmw { .. }
            | InstructionData::AtomicCas { .. }
            | InstructionData::LoadNoOffset { opcode: Opcode::AtomicLoad, .. }
            | InstructionData::StoreNoOffset { .. } => self.atomic(inst, data),
            _ => self.compute(inst, data),
        }
    }

    fn compute(&mut self, inst: Inst, data: InstructionData) -> Result<()> {
        let ty = self.func.dfg.ctrl_typevar(inst);
        let operand = self.func.dfg.inst_args(inst).first().map(|&it| self.ty(it));
        let result = self.func.dfg.inst_results(inst).first().map(|&it| self.ty(it));
        if let (Opcode::Bitcast, Some(from), Some(to)) = (data.opcode(), operand, result)
            && (check(from).is_err() || check(to).is_err())
        {
            return self.recast_small(inst, from, to);
        }
        if let InstructionData::UnaryIeee16 { imm, .. } = data {
            let word = self.number(imm.bits() as u64);
            let value = to_float(self.b, word, 4);
            return self.give(inst, one(value));
        }
        let all = [Some(ty), operand, result];
        for ty in all.into_iter().flatten() {
            if !ty.is_invalid() {
                check(ty)?;
            }
        }
        let is = |test: fn(Type) -> bool| all.into_iter().flatten().any(test);
        if is(|it| it.is_vector()) {
            self.vector(inst, data)
        } else if is(|it| it.is_float()) {
            self.float(inst, data)
        } else {
            self.integer(inst, data)
        }
    }

    /// A bitcast between types of which at least one can only be moved.
    fn recast_small(&mut self, inst: Inst, from: Type, to: Type) -> Result<()> {
        check_moved(from)?;
        check_moved(to)?;
        let held = self.held(self.func.dfg.inst_args(inst)[0]);
        let held = match (abi::is_in_xmm(from), abi::is_in_xmm(to)) {
            (true, true) => held,
            _ if from.bytes() == 16 => return Err(Unsupported::Case("a float of 128 bits as an integer")),
            (true, false) => one(to_word(self.b, held.low, width_in_xmm(from))),
            (false, _) => one(to_float(self.b, held.low, width_in_xmm(to))),
        };
        self.give(inst, held)
    }

    /// The word to compare with zero, at the type's `wide` width.
    fn test_word(&mut self, value: ir::Value) -> Value {
        let ty = self.ty(value);
        if ty == types::I128 {
            let held = self.held(value);
            return fold::arithmetic::alu(self.b, OR, 8, held.low, held.high);
        }
        self.clean(value, false)
    }

    /// One if the integer isn't zero, or else zero.
    pub fn truth(&mut self, value: ir::Value) -> Value {
        let word = self.test_word(value);
        let zero = self.number(0);
        fold::bytes::compare(self.b, NOT_EQUAL, wide(self.ty(value)).min(8), word, zero)
    }

    fn stop(&mut self) {
        if !self.b.is_reached {
            return;
        }
        let last = self.b.at(self.b.position() - 1);
        if last.kind == Kind::Call && last.x != FOR_GOOD {
            self.b.stop(marker(Kind::Unreachable, 0, 0));
        } else {
            self.b.stop(Op { x: FOR_GOOD, ..marker(Kind::Call, self.trap, 0) });
        }
    }

    fn target(&self, call: BlockCall) -> Block {
        call.block(&self.func.dfg.value_lists)
    }

    fn has_moves(&self, call: BlockCall) -> bool {
        let block = self.target(call);
        call.len(&self.func.dfg.value_lists) > 0
            || self.entry_of[block].0 != NONE && self.loops[self.entry_of[block].0 as usize].choice != NONE
    }

    /// Where to jump, once the block's parameters are set.
    fn label(&self, block: Block) -> Label {
        let (number, _) = self.entry_of[block];
        if number == NONE {
            return self.labels[block];
        }
        let it = &self.loops[number as usize];
        if it.is_open { it.turn } else { it.outside }
    }

    /// The last of `extra` is the exception's address, or they are the call's results.
    fn follow(&mut self, call: BlockCall, extra: &[Held]) {
        if !self.b.is_reached {
            return;
        }
        let block = self.target(call);
        let lists = &self.func.dfg.value_lists;
        let args: Vec<Held> = call
            .args(lists)
            .map(|arg| match arg {
                BlockArg::Value(value) => self.held(value),
                BlockArg::TryCallRet(index) | BlockArg::TryCallExn(index) => extra[index as usize],
            })
            .collect();
        for (&parameter, held) in self.func.dfg.block_params(block).iter().zip(args) {
            let to = self.variables[parameter];
            if to.low == NONE {
                self.values[parameter] = held;
                continue;
            }
            self.b.set(to.low, held.low, false);
            if to.high != NONE {
                self.b.set(to.high, held.high, false);
            }
        }
        let (number, index) = self.entry_of[block];
        if number != NONE && self.loops[number as usize].choice != NONE {
            let index = self.number(index as u64);
            self.b.set(self.loops[number as usize].choice, index, false);
        }
        self.b.jump(self.label(block));
    }

    fn branch(&mut self, value: ir::Value, taken: BlockCall, other: BlockCall) {
        let word = self.test_word(value);
        let (zero, width) = (self.number(0), wide(self.ty(value)).min(8));
        if !self.has_moves(taken) {
            self.b.branch(NOT_EQUAL, width, word, zero, self.label(self.target(taken)));
            return self.follow(other, &[]);
        } else if !self.has_moves(other) {
            self.b.branch(EQUAL, width, word, zero, self.label(self.target(other)));
            return self.follow(taken, &[]);
        }
        let side = self.b.label();
        self.b.branch(NOT_EQUAL, width, word, zero, side);
        self.follow(other, &[]);
        self.b.bind(side);
        self.follow(taken, &[]);
    }

    fn table(&mut self, value: ir::Value, table: ir::JumpTable) {
        let word = self.clean(value, false);
        let width = wide(self.ty(value));
        let table = &self.func.dfg.jump_tables[table];
        let mut sides = Vec::new();
        for (index, &call) in table.as_slice().iter().enumerate() {
            let key = self.number(index as u64);
            let label = if self.has_moves(call) {
                let label = self.b.label();
                sides.push((label, call));
                label
            } else {
                self.label(self.target(call))
            };
            self.b.branch(EQUAL, width, word, key, label);
        }
        self.follow(table.default_block(), &[]);
        for (label, call) in sides {
            self.b.bind(label);
            self.follow(call, &[]);
        }
    }

    fn name(&mut self, target: Target, is_near: bool) -> u32 {
        self.out.externs.push(Extern { target, is_near });
        self.b.name(Symbol::Function(self.out.externs.len() as u32 - 1))
    }

    fn function(&mut self, func_ref: FuncRef) -> u32 {
        if self.functions[func_ref] == NONE {
            let data = &self.func.dfg.ext_funcs[func_ref];
            self.functions[func_ref] = self.name(Target::Name(data.name.clone()), data.colocated);
        }
        self.functions[func_ref]
    }

    fn global(&mut self, inst: Inst, value: GlobalValue, is_local: bool) -> Result<Value> {
        let GlobalValueData::Symbol { name, offset, colocated, tls } = &self.func.global_values[value] else {
            return Err(Unsupported::Case("a global value that isn't a symbol"));
        };
        if *tls != is_local {
            return Err(Unsupported::Case("the template of a thread's static"));
        }
        if self.globals[value] == NONE {
            let target = if is_local { Target::ThreadLocal(name.clone()) } else { Target::Name(name.clone()) };
            self.globals[value] = self.name(target, *colocated);
        }
        let start = if is_local {
            self.push_call(inst, 0, self.globals[value], None);
            self.incoming(Slot::Register(RAX), false)
        } else {
            self.b.push(marker(Kind::Symbol, self.globals[value], 0))
        };
        let place = address::advance(self.b, address::address(self.b, start), offset.bits() as u64);
        Ok(address::pointer(self.b, place))
    }

    fn give_all(&mut self, inst: Inst, results: &[Held]) -> Result<()> {
        for (&result, &held) in self.func.dfg.inst_results(inst).iter().zip(results) {
            self.values[result] = held;
        }
        Ok(())
    }

    fn push_call(&mut self, inst: Inst, x: u8, name: u32, tag: Option<u32>) {
        let source = self.func.srcloc(inst);
        let number = self.out.calls.len() as u32;
        self.out.calls.push(Call { source, tag });
        let rarity = if self.is_rare { 3 } else { 0 };
        self.b.push(Op { x, ..marker(Kind::Call, name, number << 2 | rarity) });
    }

    fn call(
        &mut self,
        inst: Inst,
        callee: Callee,
        signature: SigRef,
        args: &[ir::Value],
        tag: Option<u32>,
    ) -> Result<Vec<Held>> {
        let signature = &self.func.dfg.signatures[signature];
        let assignment = abi::parameters(signature)?;
        let ways = abi::results(signature)?;
        let mut front: Vec<(Slot, Value, bool)> = Vec::with_capacity(args.len() + 1);
        for ((way, &arg), parameter) in assignment.ways.iter().zip(args).zip(&signature.params) {
            let (held, ty) = (self.held(arg), self.ty(arg));
            match *way {
                Way::One(slot @ Slot::Stack(at)) if ty.bytes() == 16 => {
                    let low = whole::get_lane(self.b, 8, 0, held.low);
                    let high = whole::get_lane(self.b, 8, 1, held.low);
                    front.push((slot, low, false));
                    front.push((Slot::Stack(at + 1), high, false));
                }
                Way::One(slot @ Slot::Stack(_)) if abi::is_in_xmm(ty) => {
                    let word = to_word(self.b, held.low, width_in_xmm(ty));
                    front.push((slot, word, false));
                }
                Way::One(slot) if abi::is_in_xmm(ty) => front.push((slot, held.low, true)),
                Way::One(slot) => {
                    let word = match parameter.extension {
                        ArgumentExtension::None => held.low,
                        ArgumentExtension::Uext => self.clean(arg, false),
                        ArgumentExtension::Sext => self.clean(arg, true),
                    };
                    front.push((slot, word, false));
                }
                Way::Two(low, high) => {
                    front.push((low, held.low, false));
                    front.push((high, held.high, false));
                }
                Way::Address(slot) => {
                    let copy = self.b.object(16, 16);
                    let to = address::address(self.b, copy);
                    whole::store(self.b, to, held.low);
                    front.push((slot, copy, false));
                }
                Way::Struct(start, count) => {
                    for at in 0..count {
                        let from = address::advance(self.b, address::address(self.b, held.low), 8 * at as u64);
                        let word = address::load(self.b, from, 8, false);
                        front.push((Slot::Stack(start + at), word, false));
                    }
                }
            }
        }
        if let Callee::Pointer(pointer) = callee {
            front.push((Slot::Register(R10), pointer, false));
        }

        for (slot, value, is_float) in front {
            let class = if is_float { FLOAT } else { 8 };
            self.b.push(match slot {
                Slot::Register(register) => op(Kind::Outgoing, 8, register, class, value, ANY),
                Slot::Stack(at) => Op { x: ON_STACK, a: value, ..marker(Kind::Outgoing, 0, at) },
            });
        }
        match callee {
            Callee::Direct(name) => self.push_call(inst, 0, name, tag),
            Callee::Pointer(_) => self.push_call(inst, BY_POINTER, 0, tag),
        }
        let mut results = Vec::with_capacity(ways.len());
        for (way, result) in ways.iter().zip(&signature.returns) {
            check_moved(result.value_type)?;
            let is_float = abi::is_in_xmm(result.value_type);
            results.push(match *way {
                Way::Two(low, high) => {
                    let low = self.incoming(low, false);
                    two(low, self.incoming(high, false))
                }
                Way::One(slot) => one(self.incoming(slot, is_float)),
                Way::Address(_) | Way::Struct(..) => unreachable!(),
            });
        }
        Ok(results)
    }

    fn try_call(
        &mut self,
        inst: Inst,
        callee: Callee,
        args: &[ir::Value],
        table: ExceptionTable,
    ) -> Result<()> {
        let table = &self.func.dfg.exception_tables[table];
        let mut items = table.items();
        let handler = match items.next() {
            None => None,
            Some(ExceptionTableItem::Tag(tag, block)) if items.next().is_none() => Some((tag.as_u32(), block)),
            Some(_) => return Err(Unsupported::Case("a call with several handlers")),
        };
        let results = self.call(inst, callee, table.signature(), args, handler.map(|it| it.0))?;
        let Some((_, handler)) = handler else {
            self.follow(*table.normal_return(), &results);
            return Ok(());
        };

        let pad = self.b.label();
        let has_unwound = self.b.push(op(Kind::Incoming, 8, UNWOUND, 8, ANY, ANY));
        let zero = self.number(0);
        self.b.branch(NOT_EQUAL, 8, has_unwound, zero, pad);
        self.follow(*table.normal_return(), &results);
        self.b.bind(pad);
        let from = address::address(self.b, self.exception);
        let exception = address::load(self.b, from, 8, false);
        self.follow(handler, &[one(exception)]);
        Ok(())
    }

    fn send_back(&mut self, inst: Inst) -> Result<()> {
        let signature = &self.func.signature;
        let mut front = Vec::new();
        let args = self.func.dfg.inst_args(inst);
        for ((way, &arg), result) in abi::results(signature)?.iter().zip(args).zip(&signature.returns) {
            let held = self.held(arg);
            match *way {
                Way::One(slot) => {
                    let word = match result.extension {
                        ArgumentExtension::None => held.low,
                        ArgumentExtension::Uext => self.clean(arg, false),
                        ArgumentExtension::Sext => self.clean(arg, true),
                    };
                    front.push((slot, word));
                }
                Way::Two(low, high) => front.extend([(low, held.low), (high, held.high)]),
                Way::Address(_) | Way::Struct(..) => unreachable!(),
            }
        }
        if args.is_empty() && self.struct_result != NONE {
            front.push((Slot::Register(RAX), self.struct_result));
        }
        for (slot, value) in front {
            let Slot::Register(register) = slot else {
                unreachable!()
            };
            self.b.push(op(Kind::Outgoing, 8, register, 8, value, ANY));
        }
        self.b.stop(marker(Kind::Return, 0, 0));
        Ok(())
    }

    fn load(&mut self, inst: Inst, opcode: Opcode, pointer: Value, offset: i64) -> Result<()> {
        let ty = self.ty(self.func.dfg.first_result(inst));
        check_moved(ty)?;
        let from = address::advance(self.b, address::address(self.b, pointer), offset as u64);
        let (width, is_signed) = match opcode {
            Opcode::Load if ty.bytes() == 16 && ty != types::I128 => {
                let value = whole::load(self.b, from);
                return self.give(inst, one(value));
            }
            Opcode::Load if ty == types::I128 => {
                let low = address::load(self.b, from, 8, false);
                let next = address::advance(self.b, from, 8);
                let high = address::load(self.b, next, 8, false);
                return self.give(inst, two(low, high));
            }
            Opcode::Load if abi::is_in_xmm(ty) && ty.bytes() == 2 => {
                let word = address::load(self.b, from, 2, false);
                let value = to_float(self.b, word, 4);
                return self.give(inst, one(value));
            }
            Opcode::Load if abi::is_in_xmm(ty) => {
                let value = address::load_float(self.b, from, width(ty));
                return self.give(inst, one(value));
            }
            Opcode::Load => (width(ty), false),
            Opcode::Uload8 => (1, false),
            Opcode::Sload8 => (1, true),
            Opcode::Uload16 => (2, false),
            Opcode::Sload16 => (2, true),
            Opcode::Uload32 => (4, false),
            Opcode::Sload32 => (4, true),
            _ => return Err(Unsupported::Case("a load that widens lanes")),
        };
        let word = address::load(self.b, from, width, is_signed);
        self.give(inst, one(word))
    }

    fn store(&mut self, opcode: Opcode, value: ir::Value, pointer: Value, offset: i64) -> Result<()> {
        let (ty, held) = (self.ty(value), self.held(value));
        check_moved(ty)?;
        let to = address::advance(self.b, address::address(self.b, pointer), offset as u64);
        match opcode {
            Opcode::Store if ty == types::I128 => {
                address::store(self.b, to, 8, held.low);
                let next = address::advance(self.b, to, 8);
                address::store(self.b, next, 8, held.high);
            }
            Opcode::Store if ty.bytes() == 16 => whole::store(self.b, to, held.low),
            Opcode::Store if abi::is_in_xmm(ty) && ty.bytes() == 2 => {
                let word = to_word(self.b, held.low, 4);
                address::store(self.b, to, 2, word);
            }
            Opcode::Store => address::store(self.b, to, width(ty), held.low),
            Opcode::Istore8 => address::store(self.b, to, 1, held.low),
            Opcode::Istore16 => address::store(self.b, to, 2, held.low),
            Opcode::Istore32 => address::store(self.b, to, 4, held.low),
            _ => return Err(Unsupported::Case("an unusual store")),
        }
        Ok(())
    }

    /// The vector with these two words.
    pub fn join(&mut self, low: Value, high: Value) -> Value {
        let first = whole::set_lane(self.b, 8, 0, ANY, low);
        whole::set_lane(self.b, 8, 1, first, high)
    }
}
