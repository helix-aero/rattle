// Copyright 2026 Helix Aero
// SPDX-License-Identifier: Apache-2.0

//! Atomic accesses. All are sequentially consistent, as Cranelift's are.

use crate::Unsupported;
use crate::lower::{Lowerer, Result, one, width};
use cranelift_codegen::ir::{AtomicRmwOp, Inst, InstructionData, Opcode, Type};
use rattle_flat::flat_ir::*;
use rattle_flat::quick::fold::arithmetic::alu;
use rattle_flat::quick::fold::bytes::{compare, extend};
use rattle_flat::quick::scalars::clamping::pick;

impl Lowerer<'_> {
    pub fn atomic(&mut self, inst: Inst, data: InstructionData) -> Result<()> {
        match data {
            InstructionData::LoadNoOffset { opcode: Opcode::AtomicLoad, arg, .. } => {
                let ty = self.atomic_type(self.ty(self.func.dfg.first_result(inst)))?;
                let word = self.b.push(op(Kind::Atomic, width(ty), ATOMIC_LOAD, 8, self.word(arg), ANY));
                self.give(inst, one(word))
            }
            InstructionData::StoreNoOffset { opcode: Opcode::AtomicStore, args: [value, pointer], .. } => {
                let ty = self.atomic_type(self.ty(value))?;
                let (value, pointer) = (self.word(value), self.word(pointer));
                self.b.push(op(Kind::Atomic, width(ty), SWAP, 8, pointer, value));
                Ok(())
            }
            InstructionData::AtomicCas { args: [pointer, expected, new], .. } => {
                let ty = self.atomic_type(self.ty(expected))?;
                let (pointer, expected, new) = (self.word(pointer), self.word(expected), self.word(new));
                let word = self.b.push(Op {
                    c: new,
                    ..op(Kind::Atomic, width(ty), COMPARE_SWAP, 8, pointer, expected)
                });
                self.give(inst, one(word))
            }
            InstructionData::AtomicRmw { args: [pointer, operand], op: operator, .. } => {
                let ty = self.atomic_type(self.ty(operand))?;
                let (pointer, operand) = (self.word(pointer), self.word(operand));
                let word = self.fetch(ty, operator, pointer, operand);
                self.give(inst, one(word))
            }
            _ => Err(Unsupported::Instruction(data.opcode())),
        }
    }

    fn atomic_type(&self, ty: Type) -> Result<Type> {
        if ty.is_int() && ty.bytes() <= 8 { Ok(ty) } else { Err(Unsupported::Case("an atomic access of 128 bits")) }
    }

    fn fetch(&mut self, ty: Type, operator: AtomicRmwOp, pointer: Value, operand: Value) -> Value {
        let at = width(ty);
        match operator {
            AtomicRmwOp::Xchg => return self.b.push(op(Kind::Atomic, at, SWAP, 8, pointer, operand)),
            AtomicRmwOp::Add => return self.b.push(op(Kind::Atomic, at, FETCH_ADD, 8, pointer, operand)),
            AtomicRmwOp::Sub => {
                let zero = self.number(0);
                let opposite = alu(self.b, SUB, 8, zero, operand);
                return self.b.push(op(Kind::Atomic, at, FETCH_ADD, 8, pointer, opposite));
            }
            _ => {}
        }

        let (guess, again) = (self.b.variable(false), self.b.label());
        let loaded = self.b.push(op(Kind::Atomic, at, ATOMIC_LOAD, 8, pointer, ANY));
        let first = extend(self.b, loaded, at, false);
        self.b.set(guess, first, false);
        self.b.start_loop(again);
        let old = self.b.get(guess);
        let new = self.combine(at, operator, old, operand);
        let there = self.b.push(Op {
            c: new,
            ..op(Kind::Atomic, at, COMPARE_SWAP, 8, pointer, old)
        });
        let found = extend(self.b, there, at, false);
        self.b.set(guess, found, false);
        self.b.branch(NOT_EQUAL, 8, found, old, again);
        self.b.end_loop(again);
        self.b.get(guess)
    }

    fn combine(&mut self, at: u8, operator: AtomicRmwOp, old: Value, operand: Value) -> Value {
        let (condition, is_signed) = match operator {
            AtomicRmwOp::And => return alu(self.b, AND, 8, old, operand),
            AtomicRmwOp::Or => return alu(self.b, OR, 8, old, operand),
            AtomicRmwOp::Xor => return alu(self.b, XOR, 8, old, operand),
            AtomicRmwOp::Nand => {
                let both = alu(self.b, AND, 8, old, operand);
                let ones = self.number(u64::MAX);
                return alu(self.b, XOR, 8, both, ones);
            }
            AtomicRmwOp::Umin => (BELOW, false),
            AtomicRmwOp::Umax => (ABOVE, false),
            AtomicRmwOp::Smin => (LESS, true),
            _ => (GREATER, true),
        };
        let left = extend(self.b, old, at, is_signed);
        let right = extend(self.b, operand, at, is_signed);
        let keeps = compare(self.b, condition, 8, left, right);
        pick(self.b, keeps, left, right)
    }
}
