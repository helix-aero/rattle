// Copyright 2026 Helix Aero
// SPDX-License-Identifier: Apache-2.0

//! The operators on floats, and those between floats and integers.

use crate::Unsupported;
use crate::lower::{Lowerer, Result, one, width};
use cranelift_codegen::ir::condcodes::FloatCC;
use cranelift_codegen::ir::{Inst, InstructionData, Opcode, Type, types};
use rattle_flat::flat_ir::*;
use rattle_flat::quick::data::{self, Form};
use rattle_flat::quick::fold::arithmetic::alu;
use rattle_flat::quick::fold::bytes::{compare, to_float, to_word};
use rattle_flat::quick::scalars::clamping::{of_float, pick};
use rattle_flat::quick::scalars::comparing::{are_equal, differ, is_below};
use rattle_flat::quick::scalars::floats::*;

fn sign(ty: Type) -> u64 {
    1 << (ty.bits() - 1)
}

fn integer(ty: Type, is_signed: bool) -> data::Type {
    let form = if is_signed { Form::Signed } else { Form::Unsigned };
    data::Type { form, size: ty.bytes() }
}

impl Lowerer<'_> {
    pub fn float(&mut self, inst: Inst, data: InstructionData) -> Result<()> {
        let opcode = data.opcode();
        let args = self.func.dfg.inst_args(inst);
        let result = self.ty(self.func.dfg.first_result(inst));
        let value = match data {
            InstructionData::UnaryIeee32 { imm, .. } => self.float_number(4, imm.bits() as u64),
            InstructionData::UnaryIeee64 { imm, .. } => self.float_number(8, imm.bits()),
            InstructionData::FloatCompare { args: [left, right], cond, .. } => {
                let ty = self.ty(left);
                self.compare_floats(ty, cond, self.word(left), self.word(right))
            }
            _ => match args {
                &[value] => self.float_of_one(opcode, self.ty(value), result, value)?,
                &[left, right] => {
                    let (left, right) = (self.word(left), self.word(right));
                    self.float_of_two(opcode, result, left, right)?
                }
                &[test, first, second] if opcode == Opcode::Select => {
                    let test = self.truth(test);
                    let first = to_word(self.b, self.word(first), width(result));
                    let second = to_word(self.b, self.word(second), width(result));
                    let word = pick(self.b, test, first, second);
                    to_float(self.b, word, width(result))
                }
                &[left, right, addend] if opcode == Opcode::Fma => {
                    let (left, right, addend) = (self.word(left), self.word(right), self.word(addend));
                    self.b.push(Op {
                        c: addend,
                        ..op(Kind::FloatMulAdd, width(result), 0, FLOAT, left, right)
                    })
                }
                _ => return Err(Unsupported::Instruction(opcode)),
            },
        };
        self.give(inst, one(value))
    }

    fn float_number(&mut self, width: u8, bits: u64) -> Value {
        let word = self.number(bits);
        to_float(self.b, word, width)
    }

    fn compare_floats(&mut self, ty: Type, cond: FloatCC, left: Value, right: Value) -> Value {
        let (b, at) = (&mut *self.b, width(ty));
        match cond {
            FloatCC::Ordered => compare(b, NO_PARITY, at, left, right),
            FloatCC::Unordered => compare(b, PARITY, at, left, right),
            FloatCC::Equal => are_equal(b, at, left, right),
            FloatCC::NotEqual => differ(b, at, left, right),
            FloatCC::OrderedNotEqual => compare(b, NOT_EQUAL, at, left, right),
            FloatCC::UnorderedOrEqual => compare(b, EQUAL, at, left, right),
            FloatCC::LessThan => is_below(b, false, at, left, right),
            FloatCC::LessThanOrEqual => is_below(b, true, at, left, right),
            FloatCC::GreaterThan => is_below(b, false, at, right, left),
            FloatCC::GreaterThanOrEqual => is_below(b, true, at, right, left),
            FloatCC::UnorderedOrLessThan => compare(b, BELOW, at, left, right),
            FloatCC::UnorderedOrLessThanOrEqual => compare(b, BELOW_OR_EQUAL, at, left, right),
            FloatCC::UnorderedOrGreaterThan => compare(b, BELOW, at, right, left),
            FloatCC::UnorderedOrGreaterThanOrEqual => compare(b, BELOW_OR_EQUAL, at, right, left),
        }
    }

    fn float_of_one(
        &mut self,
        opcode: Opcode,
        from: Type,
        to: Type,
        value: cranelift_codegen::ir::Value,
    ) -> Result<Value> {
        let held = self.word(value);
        let is_long = from == types::I128 || to == types::I128;
        Ok(match opcode {
            Opcode::Fneg => on_bits(self.b, XOR, width(from), held, sign(from)),
            Opcode::Fabs => on_bits(self.b, AND, width(from), held, sign(from) - 1),
            Opcode::Sqrt => function(self.b, SQUARE_ROOT, width(from), held),
            Opcode::Ceil => function(self.b, UP, width(from), held),
            Opcode::Floor => function(self.b, DOWN, width(from), held),
            Opcode::Trunc => function(self.b, TO_ZERO, width(from), held),
            Opcode::Nearest => function(self.b, TO_EVEN, width(from), held),
            Opcode::Fpromote | Opcode::Fdemote if from == to => held,
            Opcode::Fpromote | Opcode::Fdemote => other_format(self.b, width(from), held),
            Opcode::Bitcast if from.is_float() && to.is_float() => held,
            Opcode::Bitcast if to.is_float() => to_float(self.b, held, width(to)),
            Opcode::Bitcast => to_word(self.b, held, width(from)),
            _ if is_long => return Err(Unsupported::Case("a conversion of 128 bits")),
            Opcode::FcvtFromSint => {
                let word = self.clean(value, true);
                signed_to_float(self.b, width(to), word)
            }
            Opcode::FcvtFromUint if from == types::I64 => large_to_float(self.b, width(to), held),
            Opcode::FcvtFromUint => {
                let word = self.clean(value, false);
                signed_to_float(self.b, width(to), word)
            }
            Opcode::FcvtToSintSat => of_float(self.b, width(from), integer(to, true), held),
            Opcode::FcvtToUintSat => of_float(self.b, width(from), integer(to, false), held),
            _ => return Err(Unsupported::Instruction(opcode)),
        })
    }

    fn float_of_two(&mut self, opcode: Opcode, ty: Type, left: Value, right: Value) -> Result<Value> {
        let at = width(ty);
        Ok(match opcode {
            Opcode::Fadd => arithmetic(self.b, SUM, at, left, right),
            Opcode::Fsub => arithmetic(self.b, DIFFERENCE, at, left, right),
            Opcode::Fmul => arithmetic(self.b, PRODUCT, at, left, right),
            Opcode::Fdiv => quotient(self.b, at, left, right),
            Opcode::Fcopysign => copy_sign(self.b, at, left, right),
            Opcode::Fmin | Opcode::Fmax => self.extreme_float(opcode == Opcode::Fmin, at, left, right),
            _ => return Err(Unsupported::Instruction(opcode)),
        })
    }

    /// A NaN wins, and zeros are ordered by their signs.
    fn extreme_float(&mut self, is_least: bool, at: u8, left: Value, right: Value) -> Value {
        let b = &mut *self.b;
        let is_first = if is_least {
            is_below(b, false, at, left, right)
        } else {
            is_below(b, false, at, right, left)
        };
        let (first, second) = (to_word(b, left, at), to_word(b, right, at));
        let word = pick(b, is_first, first, second);
        let both = alu(b, if is_least { OR } else { AND }, 8, first, second);
        let is_same = are_equal(b, at, left, right);
        let word = pick(b, is_same, both, word);
        let sum = arithmetic(b, SUM, at, left, right);
        let sum = to_word(b, sum, at);
        let has_nan = compare(b, PARITY, at, left, right);
        let word = pick(b, has_nan, sum, word);
        to_float(b, word, at)
    }
}
