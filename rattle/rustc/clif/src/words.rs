// Copyright 2026 Helix Aero
// SPDX-License-Identifier: Apache-2.0

//! The operators on integers.

use crate::Unsupported;
use crate::lower::{Held, Lowerer, Result, one, two, wide, width};
use cranelift_codegen::ir::condcodes::IntCC;
use cranelift_codegen::ir::{self, Inst, InstructionData, Opcode, Type, types};
use rattle_flat::flat_ir::*;
use rattle_flat::mid::BinOp;
use rattle_flat::quick::builder::Builder;
use rattle_flat::quick::data::WORD;
use rattle_flat::quick::fold::arithmetic::{alu, divide, multiply, shift, shift_by};
use rattle_flat::quick::fold::bytes::{compare, extend};
use rattle_flat::quick::scalars::clamping::pick;
use rattle_flat::quick::scalars::long::programs;
use rattle_flat::quick::scalars::steps::{self, Step};
use rattle_flat::quick::scalars::{composed, counts};

pub fn condition(cond: IntCC) -> u8 {
    match cond {
        IntCC::Equal => EQUAL,
        IntCC::NotEqual => NOT_EQUAL,
        IntCC::SignedLessThan => LESS,
        IntCC::SignedGreaterThanOrEqual => GREATER_OR_EQUAL,
        IntCC::SignedGreaterThan => GREATER,
        IntCC::SignedLessThanOrEqual => LESS_OR_EQUAL,
        IntCC::UnsignedLessThan => BELOW,
        IntCC::UnsignedGreaterThanOrEqual => ABOVE_OR_EQUAL,
        IntCC::UnsignedGreaterThan => ABOVE,
        IntCC::UnsignedLessThanOrEqual => BELOW_OR_EQUAL,
    }
}

fn run(b: &mut Builder, steps: &[Step], operands: &[Value]) -> Held {
    let (low, high) = steps::run(b, WORD, steps, operands);
    two(low, high)
}

fn four(left: Held, right: Held) -> [Value; 4] {
    [left.low, left.high, right.low, right.high]
}

impl Lowerer<'_> {
    pub fn integer(&mut self, inst: Inst, data: InstructionData) -> Result<()> {
        let opcode = data.opcode();
        let args = self.func.dfg.inst_args(inst);
        let ty = match args.first() {
            Some(&first) => self.ty(first),
            None => self.func.dfg.ctrl_typevar(inst),
        };
        match data {
            InstructionData::UnaryImm { opcode: Opcode::Iconst, imm } => {
                let word = self.number(imm.bits() as u64 & mask(width(ty)));
                return self.give(inst, one(word));
            }
            InstructionData::IntCompare { args: [left, right], cond, .. } => {
                let flag = self.compare(cond, left, right);
                return self.give(inst, one(flag));
            }
            _ => {}
        }
        match (opcode, args) {
            (Opcode::Select | Opcode::SelectSpectreGuard, &[test, first, second]) => {
                let test = self.truth(test);
                let held = self.choose(test, self.held(first), self.held(second));
                self.give(inst, held)
            }
            (Opcode::Uextend | Opcode::Sextend, &[value]) => {
                let is_signed = opcode == Opcode::Sextend;
                let low = self.clean(value, is_signed);
                let held = if self.ty(self.func.dfg.first_result(inst)) != types::I128 {
                    one(low)
                } else if is_signed {
                    two(low, shift_by(self.b, SAR, 8, low, 63))
                } else {
                    two(low, self.number(0))
                };
                self.give(inst, held)
            }
            (Opcode::Ireduce, &[value]) => self.give(inst, one(self.word(value))),
            (Opcode::Iconcat, &[low, high]) => self.give(inst, two(self.word(low), self.word(high))),
            (Opcode::Isplit, &[value]) => {
                let held = self.held(value);
                self.give_both(inst, one(held.low), one(held.high))
            }
            (Opcode::Bitcast, &[value]) => self.give(inst, self.held(value)),
            (_, &[value]) => {
                let held = self.of_one(inst, opcode, ty, value)?;
                self.give(inst, held)
            }
            (_, &[left, right]) if self.func.dfg.inst_results(inst).len() == 2 => {
                let (held, flag) = self.checked(opcode, ty, left, right)?;
                self.give_both(inst, held, one(flag))
            }
            (_, &[left, right]) => {
                let held = if ty == types::I128 {
                    self.long(opcode, left, right)?
                } else {
                    one(self.of_two(opcode, ty, left, right)?)
                };
                self.give(inst, held)
            }
            (
                Opcode::UaddOverflowCin | Opcode::UsubOverflowBin | Opcode::SaddOverflowCin | Opcode::SsubOverflowBin,
                &[left, right, carry],
            ) => {
                let (held, flag) = self.carrying(opcode, ty, left, right, carry)?;
                self.give_both(inst, held, one(flag))
            }
            _ => Err(Unsupported::Instruction(opcode)),
        }
    }

    fn compare(&mut self, cond: IntCC, left: ir::Value, right: ir::Value) -> Value {
        let ty = self.ty(left);
        if ty == types::I128 {
            let words = four(self.held(left), self.held(right));
            return self.compare_long(condition(cond), words);
        }
        let is_signed = condition(cond) >= LESS;
        let (left, right) = if width(ty) >= 4 {
            (self.word(left), self.word(right))
        } else {
            (self.clean(left, is_signed), self.clean(right, is_signed))
        };
        compare(self.b, condition(cond), wide(ty), left, right)
    }

    fn compare_long(&mut self, condition: u8, words: [Value; 4]) -> Value {
        let steps = match condition {
            EQUAL | NOT_EQUAL => programs::equality(condition),
            BELOW => programs::order(BELOW, BELOW),
            BELOW_OR_EQUAL => programs::order(BELOW, BELOW_OR_EQUAL),
            ABOVE => programs::order(ABOVE, ABOVE),
            ABOVE_OR_EQUAL => programs::order(ABOVE, ABOVE_OR_EQUAL),
            LESS => programs::order(LESS, BELOW),
            LESS_OR_EQUAL => programs::order(LESS, BELOW_OR_EQUAL),
            GREATER => programs::order(GREATER, ABOVE),
            _ => programs::order(GREATER, ABOVE_OR_EQUAL),
        };
        run(self.b, &steps, &words).high
    }

    /// The first if the test is one, and the second if it is zero.
    pub fn choose(&mut self, test: Value, first: Held, second: Held) -> Held {
        let low = pick(self.b, test, first.low, second.low);
        if first.high == NONE {
            return one(low);
        }
        two(low, pick(self.b, test, first.high, second.high))
    }

    fn of_one(&mut self, inst: Inst, opcode: Opcode, ty: Type, value: ir::Value) -> Result<Held> {
        if ty == types::I128 {
            return self.long_of_one(opcode, value);
        }
        let word = self.word(value);
        let at = wide(ty);
        Ok(one(match opcode {
            Opcode::Ineg => {
                let zero = self.number(0);
                alu(self.b, SUB, at, zero, word)
            }
            Opcode::Bnot => {
                let ones = self.number(mask(at));
                alu(self.b, XOR, at, word, ones)
            }
            Opcode::Iabs => {
                let word = self.clean(value, true);
                let sign = shift_by(self.b, SAR, 8, word, 63);
                let word = if width(ty) == 4 { self.clean(value, true) } else { word };
                let flipped = alu(self.b, XOR, 8, word, sign);
                alu(self.b, SUB, 8, flipped, sign)
            }
            Opcode::Bmask => {
                let flag = self.truth(value);
                let zero = self.number(0);
                let all = alu(self.b, SUB, 8, zero, flag);
                if self.ty(self.func.dfg.first_result(inst)) == types::I128 {
                    return Ok(two(all, all));
                }
                all
            }
            Opcode::Clz => counts::leading_zeros(self.b, width(ty), word),
            Opcode::Ctz => counts::trailing_zeros(self.b, width(ty), word),
            Opcode::Popcnt => counts::ones(self.b, width(ty), word),
            Opcode::Cls => {
                let word = self.clean(value, true);
                let sign = shift_by(self.b, SAR, 8, word, 63);
                let flipped = alu(self.b, XOR, 8, word, sign);
                let zeros = counts::leading_zeros(self.b, 8, flipped);
                let unused = self.number(65 - 8 * width(ty) as u64);
                alu(self.b, SUB, 8, zeros, unused)
            }
            Opcode::Bswap => composed::turn(self.b, width(ty), word),
            Opcode::Bitrev => self.reverse(ty, word),
            _ => return Err(Unsupported::Instruction(opcode)),
        }))
    }

    fn reverse(&mut self, ty: Type, mut word: Value) -> Value {
        for bits in [1, 2, 4] {
            word = composed::exchange(self.b, width(ty), bits, word);
        }
        composed::turn(self.b, width(ty), word)
    }

    fn long_of_one(&mut self, opcode: Opcode, value: ir::Value) -> Result<Held> {
        let Held { low, high } = self.held(value);
        let zero = self.number(0);
        Ok(match opcode {
            Opcode::Ineg => run(self.b, programs::negation(), &[low, high]),
            Opcode::Bnot => run(self.b, programs::complement(), &[low, high]),
            Opcode::Bmask => {
                let flag = self.truth(value);
                let all = alu(self.b, SUB, 8, zero, flag);
                two(all, all)
            }
            Opcode::Iabs => {
                let sign = shift_by(self.b, SAR, 8, high, 63);
                let (first, second) = (alu(self.b, XOR, 8, low, sign), alu(self.b, XOR, 8, high, sign));
                run(self.b, programs::difference(), &[first, second, sign, sign])
            }
            Opcode::Popcnt => {
                let (first, second) = (counts::ones(self.b, 8, low), counts::ones(self.b, 8, high));
                two(alu(self.b, ADD, 8, first, second), zero)
            }
            Opcode::Clz | Opcode::Ctz => {
                let (near, far, count): (_, _, fn(&mut Builder, u8, Value) -> Value) = if opcode == Opcode::Clz {
                    (high, low, counts::leading_zeros)
                } else {
                    (low, high, counts::trailing_zeros)
                };
                let (first, second) = (count(self.b, 8, near), count(self.b, 8, far));
                let whole = self.number(64);
                let second = alu(self.b, ADD, 8, second, whole);
                let is_far = compare(self.b, EQUAL, 8, near, zero);
                two(pick(self.b, is_far, second, first), zero)
            }
            Opcode::Bswap => two(composed::turn(self.b, 8, high), composed::turn(self.b, 8, low)),
            Opcode::Bitrev => two(self.reverse(types::I64, high), self.reverse(types::I64, low)),
            _ => return Err(Unsupported::Instruction(opcode)),
        })
    }

    fn of_two(&mut self, opcode: Opcode, ty: Type, left: ir::Value, right: ir::Value) -> Result<Value> {
        let (first, second) = (self.word(left), self.word(right));
        let at = wide(ty);
        Ok(match opcode {
            Opcode::Iadd => alu(self.b, ADD, at, first, second),
            Opcode::Isub => alu(self.b, SUB, at, first, second),
            Opcode::Band => alu(self.b, AND, at, first, second),
            Opcode::Bor => alu(self.b, OR, at, first, second),
            Opcode::Bxor => alu(self.b, XOR, at, first, second),
            Opcode::Imul => multiply(self.b, at, first, second),
            Opcode::Udiv | Opcode::Urem => {
                let how = if opcode == Opcode::Urem { REMAINDER } else { 0 };
                let (first, second) = (self.clean(left, false), self.clean(right, false));
                divide(self.b, how, at, first, second)
            }
            Opcode::Sdiv | Opcode::Srem => {
                let how = if opcode == Opcode::Srem { SIGNED + REMAINDER } else { SIGNED };
                let (first, second) = (self.clean(left, true), self.clean(right, true));
                divide(self.b, how, at, first, second)
            }
            Opcode::Umulhi | Opcode::Smulhi if ty == types::I64 => {
                let sign = (opcode == Opcode::Smulhi) as u8;
                self.b.push(op(Kind::MultiplyHigh, 8, sign, 8, first, second))
            }
            Opcode::Umulhi | Opcode::Smulhi => {
                let is_signed = opcode == Opcode::Smulhi;
                let (first, second) = (self.clean(left, is_signed), self.clean(right, is_signed));
                let product = multiply(self.b, 8, first, second);
                shift_by(self.b, SHR, 8, product, 8 * width(ty))
            }
            Opcode::Ishl => {
                let count = self.count(ty, second);
                shift(self.b, SHL, at, first, count)
            }
            Opcode::Ushr | Opcode::Sshr => {
                let is_signed = opcode == Opcode::Sshr;
                let first = if width(ty) >= 4 { first } else { self.clean(left, is_signed) };
                let count = self.count(ty, second);
                shift(self.b, if is_signed { SAR } else { SHR }, at, first, count)
            }
            Opcode::Rotl | Opcode::Rotr => self.rotate(ty, left, second, opcode == Opcode::Rotr),
            Opcode::Umin | Opcode::Umax | Opcode::Smin | Opcode::Smax => {
                let is_signed = matches!(opcode, Opcode::Smin | Opcode::Smax);
                let (first, second) = (self.clean(left, is_signed), self.clean(right, is_signed));
                let is_first = compare(self.b, extreme(opcode), 8, first, second);
                pick(self.b, is_first, first, second)
            }
            _ => return Err(Unsupported::Instruction(opcode)),
        })
    }

    /// The instructions take a count modulo 32 or 64 themselves.
    fn count(&mut self, ty: Type, count: Value) -> Value {
        if width(ty) >= 4 {
            return count;
        }
        let most = self.number(8 * width(ty) as u64 - 1);
        alu(self.b, AND, 4, count, most)
    }

    fn rotate(&mut self, ty: Type, value: ir::Value, count: Value, is_right: bool) -> Value {
        let (word, bits) = (self.clean(value, false), 8 * width(ty));
        if let Some(known) = rattle_flat::quick::fold::bits(self.b, count) {
            let known = (known % bits as u64) as u8;
            let turn = if is_right { (bits - known) % bits } else { known };
            if turn == 0 {
                return word;
            }
            if width(ty) >= 4 {
                return self.b.push(Op {
                    d: turn as u32,
                    ..op(Kind::Rotate, width(ty), 0, width(ty), word, ANY)
                });
            }
        }
        let zero = self.number(0);
        let back = alu(self.b, SUB, 4, zero, count);
        let (up, down) = if is_right { (back, count) } else { (count, back) };
        let (up, down) = (self.count(ty, up), self.count(ty, down));
        let high = shift(self.b, SHL, wide(ty), word, up);
        let low = shift(self.b, SHR, wide(ty), word, down);
        alu(self.b, OR, wide(ty), high, low)
    }

    fn long(&mut self, opcode: Opcode, left: ir::Value, right: ir::Value) -> Result<Held> {
        let (first, second) = (self.held(left), self.held(right));
        let words = [first.low, first.high, second.low, second.high];
        let crosses = rattle_flat::quick::fold::bits(self.b, second.low).is_some_and(|it| it % 64 != 0);
        Ok(match opcode {
            Opcode::Iadd => run(self.b, programs::sum(), &words),
            Opcode::Isub => run(self.b, programs::difference(), &words),
            Opcode::Imul => run(self.b, programs::product(), &words),
            Opcode::Band => run(self.b, &programs::on_each(BinOp::And), &words),
            Opcode::Bor => run(self.b, &programs::on_each(BinOp::Or), &words),
            Opcode::Bxor => run(self.b, &programs::on_each(BinOp::Xor), &words),
            Opcode::Ishl | Opcode::Ushr | Opcode::Sshr | Opcode::Rotl | Opcode::Rotr => {
                let words = [first.low, first.high, second.low, second.low];
                match opcode {
                    Opcode::Ishl => run(self.b, &programs::to_left(crosses), &words),
                    Opcode::Ushr => run(self.b, &programs::to_right(crosses, false), &words),
                    Opcode::Sshr => run(self.b, &programs::to_right(crosses, true), &words),
                    _ => run(self.b, &programs::turned(opcode == Opcode::Rotl), &words),
                }
            }
            Opcode::Umin | Opcode::Umax | Opcode::Smin | Opcode::Smax => {
                let is_first = self.compare_long(extreme(opcode), words);
                self.choose(is_first, first, second)
            }
            _ => return Err(Unsupported::Instruction(opcode)),
        })
    }

    /// The wrapped result, and one if the exact one is out of range.
    fn checked(&mut self, opcode: Opcode, ty: Type, left: ir::Value, right: ir::Value) -> Result<(Held, Value)> {
        if ty == types::I128 {
            return self.checked_long(opcode, left, right);
        }
        let is_signed = matches!(opcode, Opcode::SaddOverflow | Opcode::SsubOverflow | Opcode::SmulOverflow);
        if ty != types::I64 {
            let (first, second) = (self.clean(left, is_signed), self.clean(right, is_signed));
            let exact = match opcode {
                Opcode::UaddOverflow | Opcode::SaddOverflow => alu(self.b, ADD, 8, first, second),
                Opcode::UsubOverflow | Opcode::SsubOverflow => alu(self.b, SUB, 8, first, second),
                Opcode::UmulOverflow | Opcode::SmulOverflow => multiply(self.b, 8, first, second),
                _ => return Err(Unsupported::Instruction(opcode)),
            };
            let flag = if opcode == Opcode::UsubOverflow {
                compare(self.b, BELOW, wide(ty), first, second)
            } else {
                let wrapped = extend(self.b, exact, width(ty), is_signed);
                compare(self.b, NOT_EQUAL, 8, exact, wrapped)
            };
            return Ok((one(exact), flag));
        }
        let (first, second) = (self.word(left), self.word(right));
        let zero = self.number(0);
        let (held, flag) = match opcode {
            Opcode::UaddOverflow => {
                let sum = alu(self.b, ADD, 8, first, second);
                (sum, compare(self.b, BELOW, 8, sum, first))
            }
            Opcode::UsubOverflow => {
                let rest = alu(self.b, SUB, 8, first, second);
                (rest, compare(self.b, BELOW, 8, first, second))
            }
            Opcode::SaddOverflow => {
                let sum = alu(self.b, ADD, 8, first, second);
                let fell = compare(self.b, LESS, 8, sum, first);
                let is_negative = compare(self.b, LESS, 8, second, zero);
                (sum, compare(self.b, NOT_EQUAL, 4, fell, is_negative))
            }
            Opcode::SsubOverflow => {
                let rest = alu(self.b, SUB, 8, first, second);
                let rose = compare(self.b, LESS, 8, first, rest);
                let is_negative = compare(self.b, LESS, 8, second, zero);
                (rest, compare(self.b, NOT_EQUAL, 4, rose, is_negative))
            }
            Opcode::UmulOverflow => {
                let high = self.b.push(op(Kind::MultiplyHigh, 8, 0, 8, first, second));
                let low = multiply(self.b, 8, first, second);
                (low, compare(self.b, NOT_EQUAL, 8, high, zero))
            }
            Opcode::SmulOverflow => {
                let high = self.b.push(op(Kind::MultiplyHigh, 8, SIGNED, 8, first, second));
                let low = multiply(self.b, 8, first, second);
                let sign = shift_by(self.b, SAR, 8, low, 63);
                (low, compare(self.b, NOT_EQUAL, 8, high, sign))
            }
            _ => return Err(Unsupported::Instruction(opcode)),
        };
        Ok((one(held), flag))
    }

    fn checked_long(&mut self, opcode: Opcode, left: ir::Value, right: ir::Value) -> Result<(Held, Value)> {
        let (first, second) = (self.held(left), self.held(right));
        let words = four(first, second);
        let is_sum = matches!(opcode, Opcode::UaddOverflow | Opcode::SaddOverflow);
        let steps = match opcode {
            Opcode::UaddOverflow | Opcode::SaddOverflow => programs::sum(),
            Opcode::UsubOverflow | Opcode::SsubOverflow => programs::difference(),
            _ => return Err(Unsupported::Instruction(opcode)),
        };
        let held = run(self.b, steps, &words);
        let flag = match opcode {
            Opcode::UaddOverflow => self.compare_long(BELOW, four(held, first)),
            Opcode::UsubOverflow => self.compare_long(BELOW, words),
            _ => {
                let other = if is_sum { held.high } else { first.high };
                let side = alu(self.b, XOR, 8, first.high, if is_sum { held.high } else { second.high });
                let next = if is_sum { second.high } else { held.high };
                let turned = alu(self.b, XOR, 8, other, next);
                let both = alu(self.b, AND, 8, side, turned);
                shift_by(self.b, SHR, 8, both, 63)
            }
        };
        Ok((held, flag))
    }

    fn carrying(
        &mut self,
        opcode: Opcode,
        ty: Type,
        left: ir::Value,
        right: ir::Value,
        carry: ir::Value,
    ) -> Result<(Held, Value)> {
        let carry = self.truth(carry);
        let is_sum = matches!(opcode, Opcode::UaddOverflowCin | Opcode::SaddOverflowCin);
        let operator = if is_sum { ADD } else { SUB };
        let is_signed = matches!(opcode, Opcode::SaddOverflowCin | Opcode::SsubOverflowBin);
        if ty == types::I128 {
            return Err(Unsupported::Case("a carry into 128 bits"));
        }
        if ty != types::I64 {
            let (first, second) = (self.clean(left, is_signed), self.clean(right, is_signed));
            let part = alu(self.b, operator, 8, first, second);
            let exact = alu(self.b, operator, 8, part, carry);
            let wrapped = extend(self.b, exact, width(ty), is_signed);
            let flag = compare(self.b, NOT_EQUAL, 8, exact, wrapped);
            return Ok((one(exact), flag));
        }
        let (first, second) = (self.word(left), self.word(right));
        let part = alu(self.b, operator, 8, first, second);
        let whole = alu(self.b, operator, 8, part, carry);
        if is_signed {
            let (side, turned) = if is_sum {
                (alu(self.b, XOR, 8, first, whole), alu(self.b, XOR, 8, second, whole))
            } else {
                (alu(self.b, XOR, 8, first, second), alu(self.b, XOR, 8, first, whole))
            };
            let both = alu(self.b, AND, 8, side, turned);
            return Ok((one(whole), shift_by(self.b, SHR, 8, both, 63)));
        }
        let (one_way, other) = if is_sum {
            (compare(self.b, BELOW, 8, part, first), compare(self.b, BELOW, 8, whole, part))
        } else {
            (compare(self.b, BELOW, 8, first, second), compare(self.b, BELOW, 8, part, carry))
        };
        Ok((one(whole), alu(self.b, OR, 4, one_way, other)))
    }
}

/// When the first operand is the result.
fn extreme(opcode: Opcode) -> u8 {
    match opcode {
        Opcode::Umin => BELOW,
        Opcode::Umax => ABOVE,
        Opcode::Smin => LESS,
        _ => GREATER,
    }
}
