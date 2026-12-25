// Copyright 2026 Helix Aero
// SPDX-License-Identifier: Apache-2.0

//! Unwinding with Microsoft's C++ runtime, where a Rust panic is a C++ exception.
//!
//! LLVM gives each cleanup a function of its own that runs above the exception's frames, as
//! `__CxxFrameHandler3` wants. The landing pads here are parts of their function. So a function
//! with a pad for the call catches the exception, and throws it again after the cleanup. By then
//! the frame that held the exception is gone, so the handler moves the exception to the heap.

use cranelift_codegen::ir::condcodes::IntCC;
use cranelift_codegen::ir::{BlockArg, InstBuilder};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};
use cranelift_module::FuncOrDataId;

use crate::prelude::*;
use crate::rattle::CallSites;

const HANDLER: &str = "__rattle_handler";
pub(crate) const RESUME: &str = "__rattle_resume";
pub(crate) const FREE: &str = "__rattle_free";

/// The code of a C++ exception in its `EXCEPTION_RECORD`.
const CPP_EXCEPTION: i64 = 0xE06D_7363;
/// The flags of an `EXCEPTION_RECORD` during the second phase: `EXCEPTION_UNWIND` in `winnt.h`.
const UNWINDS: i64 = 0x66;
const CONTINUE_SEARCH: i64 = 1;

/// A moved exception has two words before it: this one, and its `ThrowInfo`.
const MOVED: i64 = 0x5261_7474_6C65_4D76;
const HEADER: i64 = 16;

pub(crate) fn is_msvc(module: &dyn Module) -> bool {
    module.isa().triple().environment == target_lexicon::Environment::Msvc
}

/// What the handler reads: a count, then for each call with a pad where it returns to and the pad.
pub(crate) fn table_of_calls(call_sites: &CallSites) -> Option<Vec<u8>> {
    let pads: Vec<_> =
        call_sites.iter().filter_map(|&(returns_to, pad)| Some((returns_to, pad?.0))).collect();
    if pads.is_empty() {
        return None;
    }
    let mut table = (pads.len() as u32).to_le_bytes().to_vec();
    for (returns_to, pad) in pads {
        table.extend(returns_to.to_le_bytes());
        table.extend(pad.to_le_bytes());
    }
    Some(table)
}

pub(crate) fn declare_handler(module: &mut dyn Module) -> FuncId {
    let signature = signature(module, 4, 1);
    module.declare_function(HANDLER, Linkage::Import, &signature).unwrap()
}

fn signature(module: &dyn Module, params: usize, returns: usize) -> Signature {
    let mut signature = module.make_signature();
    signature.params = vec![AbiParam::new(types::I64); params];
    signature.returns = vec![AbiParam::new(types::I32); returns];
    signature
}

/// Defines those of this module's functions that something refers to.
pub(crate) fn define(module: &mut dyn Module) {
    let functions: [(&str, usize, usize, fn(&mut Body<'_>)); 3] =
        [(HANDLER, 4, 1, handle), (RESUME, 1, 0, resume), (FREE, 1, 0, free)];
    for (name, params, returns, write) in functions {
        if module.get_name(name).is_none() {
            continue;
        }
        let signature = signature(module, params, returns);
        let func_id = module.declare_function(name, Linkage::Local, &signature).unwrap();
        let mut context = module.make_context();
        context.func.signature = signature;
        let mut builder_context = FunctionBuilderContext::new();
        let mut bcx = FunctionBuilder::new(&mut context.func, &mut builder_context);
        let entry = bcx.create_block();
        bcx.append_block_params_for_function_params(entry);
        bcx.switch_to_block(entry);
        let mut body = Body { module, bcx, entry };
        write(&mut body);
        body.bcx.seal_all_blocks();
        body.bcx.finalize(body.module.target_config());
        module.define_function(func_id, &mut context).unwrap();
    }
}

struct Body<'a> {
    module: &'a mut dyn Module,
    bcx: FunctionBuilder<'a>,
    entry: Block,
}

impl Body<'_> {
    fn param(&self, index: usize) -> Value {
        self.bcx.block_params(self.entry)[index]
    }

    fn word(&mut self, from: Value, offset: i32) -> Value {
        self.bcx.ins().load(types::I64, MemFlagsData::trusted(), from, offset)
    }

    fn half(&mut self, from: Value, offset: i32) -> Value {
        self.bcx.ins().uload32(MemFlagsData::trusted(), from, offset)
    }

    fn store(&mut self, value: Value, to: Value, offset: i32) {
        self.bcx.ins().store(MemFlagsData::trusted(), value, to, offset);
    }

    fn number(&mut self, value: i64) -> Value {
        self.bcx.ins().iconst(types::I64, value)
    }

    /// The source may declare the same function with types of its own, so the call is indirect.
    fn call(&mut self, name: &str, args: &[Value]) -> Value {
        let mut signature = self.module.make_signature();
        signature.params = vec![AbiParam::new(types::I64); args.len()];
        signature.returns = vec![AbiParam::new(types::I64)];
        let callee = match self.module.get_name(name) {
            Some(FuncOrDataId::Func(known)) => known,
            _ => self.module.declare_function(name, Linkage::Import, &signature).unwrap(),
        };
        let callee = self.module.declare_func_in_func(callee, self.bcx.func);
        let address = self.bcx.ins().func_addr(types::I64, callee);
        let signature = self.bcx.import_signature(signature);
        let call = self.bcx.ins().call_indirect(signature, address, args);
        self.bcx.inst_results(call)[0]
    }

    /// Continues in the first block if the condition holds, and gives the other.
    fn branch(&mut self, condition: Value) -> Block {
        let (then, other) = (self.bcx.create_block(), self.bcx.create_block());
        self.bcx.ins().brif(condition, then, &[], other, &[]);
        self.bcx.switch_to_block(then);
        other
    }

    fn end(&mut self) {
        self.bcx.ins().trap(TrapCode::user(1).unwrap());
    }

    fn give_up(&mut self) {
        let value = self.bcx.ins().iconst(types::I32, CONTINUE_SEARCH);
        self.bcx.ins().return_(&[value]);
    }
}

/// The `EXCEPTION_ROUTINE` of the functions with pads. Its arguments are the `EXCEPTION_RECORD`, the
/// frame, the `CONTEXT` and the `DISPATCHER_CONTEXT`.
fn handle(it: &mut Body<'_>) {
    let (record, frame, dispatcher) = (it.param(0), it.param(1), it.param(3));

    let code = it.half(record, 0);
    let is_cpp = it.bcx.ins().icmp_imm_u(IntCC::Equal, code, CPP_EXCEPTION);
    let not_cpp = it.branch(is_cpp);
    let flags = it.half(record, 4);
    let unwinds = it.bcx.ins().band_imm_u(flags, UNWINDS);
    let is_search = it.bcx.ins().icmp_imm_u(IntCC::Equal, unwinds, 0);
    let not_search = it.branch(is_search);

    let (pc, image, function) = (it.word(dispatcher, 0), it.word(dispatcher, 8), it.word(dispatcher, 16));
    let start = it.half(function, 0);
    let start = it.bcx.ins().iadd(image, start);
    let returns_to = it.bcx.ins().isub(pc, start);
    let table = it.word(dispatcher, 56);
    let count = it.half(table, 0);
    let size = it.bcx.ins().ishl_imm_u(count, 3);
    let first = it.bcx.ins().iadd_imm_s(table, 4);
    let end = it.bcx.ins().iadd(first, size);

    let next = it.bcx.create_block();
    let row = it.bcx.append_block_param(next, types::I64);
    it.bcx.ins().jump(next, &[BlockArg::Value(first)]);
    it.bcx.switch_to_block(next);
    let has_row = it.bcx.ins().icmp(IntCC::NotEqual, row, end);
    let no_row = it.branch(has_row);
    let of_row = it.half(row, 0);
    let is_this = it.bcx.ins().icmp(IntCC::Equal, of_row, returns_to);
    let not_this = it.branch(is_this);

    let pad = it.half(row, 4);
    let pad = it.bcx.ins().iadd(start, pad);
    let exception = move_exception(it, record);
    let (context, history) = (it.word(dispatcher, 40), it.word(dispatcher, 64));
    it.call("RtlUnwindEx", &[frame, pad, record, exception, context, history]);
    it.end();

    it.bcx.switch_to_block(not_this);
    let after = it.bcx.ins().iadd_imm_s(row, 8);
    it.bcx.ins().jump(next, &[BlockArg::Value(after)]);

    for block in [not_cpp, not_search, no_row] {
        it.bcx.switch_to_block(block);
        it.give_up();
    }
}

/// The exception on the heap, where an earlier frame may have put it.
fn move_exception(it: &mut Body<'_>, record: Value) -> Value {
    let (exception, throw, image) = (it.word(record, 40), it.word(record, 48), it.word(record, 56));
    let done = it.bcx.create_block();
    let moved = it.bcx.append_block_param(done, types::I64);
    let (mark, known) = (it.word(exception, -16), it.word(exception, -8));
    let is_marked = it.bcx.ins().icmp_imm_u(IntCC::Equal, mark, MOVED);
    let is_known = it.bcx.ins().icmp(IntCC::Equal, known, throw);
    let is_moved = it.bcx.ins().band(is_marked, is_known);
    let on_stack = it.branch(is_moved);
    it.bcx.ins().jump(done, &[BlockArg::Value(exception)]);

    it.bcx.switch_to_block(on_stack);
    let types = it.half(throw, 12);
    let types = it.bcx.ins().iadd(image, types);
    let first = it.half(types, 4);
    let first = it.bcx.ins().iadd(image, first);
    let size = it.half(first, 20);
    let heap = it.call("GetProcessHeap", &[]);
    let whole = it.bcx.ins().iadd_imm_s(size, HEADER);
    let zero = it.number(0);
    let block = it.call("HeapAlloc", &[heap, zero, whole]);
    let mark = it.number(MOVED);
    it.store(mark, block, 0);
    it.store(throw, block, 8);
    let copy = it.bcx.ins().iadd_imm_s(block, HEADER);
    it.call("memcpy", &[copy, exception, size]);
    it.bcx.ins().jump(done, &[BlockArg::Value(copy)]);

    it.bcx.switch_to_block(done);
    moved
}

/// Throws an exception again that a pad got.
fn resume(it: &mut Body<'_>) {
    let exception = it.param(0);
    let throw = it.word(exception, -8);
    it.call("_CxxThrowException", &[exception, throw]);
    it.end();
}

fn free(it: &mut Body<'_>) {
    let block = it.param(0);
    let block = it.bcx.ins().iadd_imm_s(block, -HEADER);
    let heap = it.call("GetProcessHeap", &[]);
    let zero = it.number(0);
    it.call("HeapFree", &[heap, zero, block]);
    it.bcx.ins().return_(&[]);
}
