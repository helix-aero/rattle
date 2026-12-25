// Copyright 2026 Helix Aero
// SPDX-License-Identifier: Apache-2.0

//! The operators on vectors of 128 bits that have an instruction.

use crate::Unsupported;
use crate::lower::{Lowerer, Result, one, two, width};
use cranelift_codegen::ir::condcodes::{CondCode, FloatCC, IntCC};
use cranelift_codegen::ir::{Inst, InstructionData, Opcode, Type, types};
use rattle_flat::flat_ir::*;
use rattle_flat::quick::fold::arithmetic::{alu, shift_by};
use rattle_flat::quick::fold::bytes::{extend, insert, to_float, to_word};
use rattle_flat::quick::fold::vectors::{broadcast, get_lane, lanes, mul_add};

impl Lowerer<'_> {
    pub fn vector(&mut self, inst: Inst, data: InstructionData) -> Result<()> {
        let opcode = data.opcode();
        let args = self.func.dfg.inst_args(inst);
        let result = self.ty(self.func.dfg.first_result(inst));
        let value = match (data, args) {
            (InstructionData::UnaryConst { constant_handle, .. }, _) => {
                let bytes = self.func.dfg.constants.get(constant_handle).as_slice();
                let mut all = [0; 16];
                all[..bytes.len()].copy_from_slice(bytes);
                let bits = u128::from_le_bytes(all);
                let (low, high) = (self.number(bits as u64), self.number((bits >> 64) as u64));
                self.join(low, high)
            }
            (InstructionData::BinaryImm8 { opcode: Opcode::Extractlane, imm, .. }, &[vector]) => {
                self.lane(self.ty(vector), self.word(vector), imm)
            }
            (InstructionData::TernaryImm8 { opcode: Opcode::Insertlane, imm, .. }, &[vector, value]) => {
                let word = self.lane_word(result, self.word(value));
                self.with_lane(result, self.word(vector), imm, word)
            }
            (InstructionData::IntCompare { cond, .. }, &[left, right]) => {
                let (ty, left, right) = (self.ty(left), self.word(left), self.word(right));
                self.compare_lanes(ty, cond, left, right)?
            }
            (InstructionData::FloatCompare { cond, .. }, &[left, right]) => {
                let (ty, left, right) = (self.ty(left), self.word(left), self.word(right));
                self.compare_float_lanes(ty, cond, left, right)?
            }
            (_, &[value]) => match opcode {
                Opcode::Splat => {
                    let word = self.lane_word(result, self.word(value));
                    broadcast(self.b, width(result.lane_type()), word)
                }
                Opcode::Bitcast => return self.recast(inst, result, value),
                Opcode::Bnot => {
                    let ones = self.ones();
                    lanes(self.b, LANE_XOR, 8, self.word(value), ones)
                }
                Opcode::Ineg => {
                    let zero = self.zeros();
                    lanes(self.b, LANE_SUB, width(result.lane_type()), zero, self.word(value))
                }
                Opcode::Fneg | Opcode::Fabs => {
                    let lane = result.lane_type();
                    let sign = 1u64 << (lane.bits() - 1);
                    let (operator, bits) =
                        if opcode == Opcode::Fneg { (LANE_XOR, sign) } else { (LANE_AND, sign - 1) };
                    let bits = self.number(bits);
                    let bits = broadcast(self.b, width(lane), bits);
                    lanes(self.b, operator, 8, self.word(value), bits)
                }
                Opcode::X86Cvtt2dq => {
                    let value = self.word(value);
                    self.plain(LANE_SINGLES_TO_INTS, types::F32X4, value, value)?
                }
                Opcode::Floor => self.plain(LANE_FLOAT_DOWN, result, self.word(value), self.word(value))?,
                Opcode::Ceil => self.plain(LANE_FLOAT_UP, result, self.word(value), self.word(value))?,
                Opcode::Trunc => self.plain(LANE_FLOAT_TO_ZERO, result, self.word(value), self.word(value))?,
                Opcode::Sqrt => self.plain(LANE_FLOAT_ROOT, result, self.word(value), self.word(value))?,
                _ => return Err(Unsupported::Instruction(opcode)),
            },
            (_, &[left, right]) => {
                let (left, right) = (self.word(left), self.word(right));
                self.plain(lane_operator(opcode)?, result, left, right)?
            }
            (_, &[left, right, addend]) if opcode == Opcode::Fma => {
                let (left, right, addend) = (self.word(left), self.word(right), self.word(addend));
                mul_add(self.b, width(result.lane_type()), left, right, addend)
            }
            (_, &[test, first, second]) if opcode == Opcode::Select && !self.ty(test).is_vector() => {
                let flag = self.truth(test);
                let zero = self.number(0);
                let all = alu(self.b, SUB, 8, zero, flag);
                let mask = broadcast(self.b, 8, all);
                self.blend(mask, self.word(first), self.word(second))
            }
            (_, &[mask, first, second]) if matches!(opcode, Opcode::Bitselect) => {
                self.blend(self.word(mask), self.word(first), self.word(second))
            }
            _ => return Err(Unsupported::Instruction(opcode)),
        };
        self.give(inst, one(value))
    }

    fn zeros(&mut self) -> Value {
        let zero = self.number(0);
        broadcast(self.b, 8, zero)
    }

    fn ones(&mut self) -> Value {
        let ones = self.number(u64::MAX);
        broadcast(self.b, 8, ones)
    }

    fn blend(&mut self, mask: Value, first: Value, second: Value) -> Value {
        let first = lanes(self.b, LANE_AND, 8, mask, first);
        let second = lanes(self.b, LANE_AND_NOT, 8, mask, second);
        lanes(self.b, LANE_OR, 8, first, second)
    }

    fn plain(&mut self, operator: u8, ty: Type, left: Value, right: Value) -> Result<Value> {
        let at = width(ty.lane_type());
        if !has_lanes(operator, at) {
            return Err(Unsupported::Case("an operator on lanes of this width"));
        }
        Ok(lanes(self.b, operator, at, left, right))
    }

    /// A lane as an integer.
    fn lane_word(&mut self, ty: Type, value: Value) -> Value {
        let lane = ty.lane_type();
        let word = to_word(self.b, value, width(lane));
        extend(self.b, word, width(lane), false)
    }

    fn lane(&mut self, ty: Type, vector: Value, index: u8) -> Value {
        let lane = ty.lane_type();
        let start = index * width(lane);
        let half = get_lane(self.b, 8, start / 8, vector);
        let word = if start % 8 == 0 { half } else { shift_by(self.b, SHR, 8, half, start % 8 * 8) };
        if lane.is_float() { to_float(self.b, word, width(lane)) } else { word }
    }

    fn with_lane(&mut self, ty: Type, vector: Value, index: u8, word: Value) -> Value {
        let at = width(ty.lane_type());
        let start = index * at;
        let mut halves = [get_lane(self.b, 8, 0, vector), get_lane(self.b, 8, 1, vector)];
        let half = &mut halves[start as usize / 8];
        *half = if at == 8 { word } else { insert(self.b, *half, start % 8, at, word, false) };
        self.join(halves[0], halves[1])
    }

    fn recast(&mut self, inst: Inst, to: Type, value: cranelift_codegen::ir::Value) -> Result<()> {
        let (from, held) = (self.ty(value), self.held(value));
        let held = if from.is_vector() && to.is_vector() {
            held
        } else if to.is_vector() && from == types::I128 {
            one(self.join(held.low, held.high))
        } else if to == types::I128 {
            let low = get_lane(self.b, 8, 0, held.low);
            two(low, get_lane(self.b, 8, 1, held.low))
        } else {
            return Err(Unsupported::Case("a cast between a vector and a short scalar"));
        };
        self.give(inst, held)
    }

    fn compare_lanes(&mut self, ty: Type, cond: IntCC, left: Value, right: Value) -> Result<Value> {
        let at = width(ty.lane_type());
        let (first, second, is_opposite) = match cond {
            IntCC::Equal => (left, right, false),
            IntCC::NotEqual => (left, right, true),
            IntCC::SignedGreaterThan | IntCC::UnsignedGreaterThan => (left, right, false),
            IntCC::SignedLessThan | IntCC::UnsignedLessThan => (right, left, false),
            IntCC::SignedLessThanOrEqual | IntCC::UnsignedLessThanOrEqual => (left, right, true),
            IntCC::SignedGreaterThanOrEqual | IntCC::UnsignedGreaterThanOrEqual => (right, left, true),
        };
        let is_equality = matches!(cond, IntCC::Equal | IntCC::NotEqual);
        let flags = if is_equality {
            lanes(self.b, LANE_EQUAL, at, first, second)
        } else if cond == cond.unsigned() {
            let sign = self.number(1 << (8 * at - 1));
            let sign = broadcast(self.b, at, sign);
            let first = lanes(self.b, LANE_XOR, 8, first, sign);
            let second = lanes(self.b, LANE_XOR, 8, second, sign);
            lanes(self.b, LANE_GREATER, at, first, second)
        } else {
            lanes(self.b, LANE_GREATER, at, first, second)
        };
        if !is_opposite {
            return Ok(flags);
        }
        let ones = self.ones();
        Ok(lanes(self.b, LANE_XOR, 8, flags, ones))
    }

    fn compare_float_lanes(&mut self, ty: Type, cond: FloatCC, left: Value, right: Value) -> Result<Value> {
        let at = width(ty.lane_type());
        if cond == FloatCC::Ordered {
            let first = lanes(self.b, LANE_FLOAT_EQUAL, at, left, left);
            let second = lanes(self.b, LANE_FLOAT_EQUAL, at, right, right);
            return Ok(lanes(self.b, LANE_AND, 8, first, second));
        }
        let (operator, first, second) = match cond {
            FloatCC::Equal => (LANE_FLOAT_EQUAL, left, right),
            FloatCC::NotEqual => (LANE_FLOAT_NOT_EQUAL, left, right),
            FloatCC::LessThan => (LANE_FLOAT_LESS, left, right),
            FloatCC::LessThanOrEqual => (LANE_FLOAT_LESS_OR_EQUAL, left, right),
            FloatCC::GreaterThan => (LANE_FLOAT_LESS, right, left),
            FloatCC::GreaterThanOrEqual => (LANE_FLOAT_LESS_OR_EQUAL, right, left),
            FloatCC::OrderedNotEqual | FloatCC::UnorderedOrEqual => {
                return Err(Unsupported::Case("a comparison of lanes without an instruction"));
            }
            _ => {
                let opposite = self.compare_float_lanes(ty, cond.complement(), left, right)?;
                let ones = self.ones();
                return Ok(lanes(self.b, LANE_XOR, 8, opposite, ones));
            }
        };
        Ok(lanes(self.b, operator, at, first, second))
    }
}

fn lane_operator(opcode: Opcode) -> Result<u8> {
    Ok(match opcode {
        Opcode::Iadd => LANE_ADD,
        Opcode::Isub => LANE_SUB,
        Opcode::Imul => LANE_MULTIPLY,
        Opcode::Band => LANE_AND,
        Opcode::Bor => LANE_OR,
        Opcode::Bxor => LANE_XOR,
        Opcode::Smin => LANE_MIN_SIGNED,
        Opcode::Smax => LANE_MAX_SIGNED,
        Opcode::Umin => LANE_MIN,
        Opcode::Umax => LANE_MAX,
        Opcode::UaddSat => LANE_ADD_CLAMPED,
        Opcode::UsubSat => LANE_SUB_CLAMPED,
        Opcode::SaddSat => LANE_ADD_CLAMPED_SIGNED,
        Opcode::SsubSat => LANE_SUB_CLAMPED_SIGNED,
        Opcode::Fadd => LANE_FLOAT_ADD,
        Opcode::Fsub => LANE_FLOAT_SUB,
        Opcode::Fmul => LANE_FLOAT_MULTIPLY,
        Opcode::Fdiv => LANE_FLOAT_DIVIDE,
        _ => return Err(Unsupported::Instruction(opcode)),
    })
}
