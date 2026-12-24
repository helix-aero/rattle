// Copyright 2026 Helix Aero
// SPDX-License-Identifier: Apache-2.0

//! The System V calling convention, as Cranelift assigns it.

use crate::Unsupported;
use cranelift_codegen::ir::{AbiParam, ArgumentPurpose, Signature, Type, types};
use cranelift_codegen::isa::CallConv;
use rattle_flat::flat_ir::{RAX, RCX, RDI, RDX, RSI, XMM0};

/// Where one word, float or vector goes.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Slot {
    Register(u8),
    /// Counted in words from the first argument on the stack.
    Stack(u32),
}

#[derive(Clone, Debug)]
pub enum Way {
    One(Slot),
    Two(Slot, Slot),
    /// A struct of this many words, which is copied.
    Struct(u32, u32),
}

pub struct Assignment {
    pub ways: Vec<Way>,
    /// Always even.
    pub stack_words: u32,
}

const WORDS: [u8; 6] = [RDI, RSI, RDX, RCX, 8, 9];
const RESULTS: [u8; 2] = [RAX, RDX];
const MAX_STRUCT_WORDS: u32 = 128;

pub fn is_in_xmm(ty: Type) -> bool {
    ty.is_float() || ty.is_vector()
}

pub fn check(signature: &Signature) -> Result<(), Unsupported> {
    match signature.call_conv {
        CallConv::SystemV => Ok(()),
        _ => Err(Unsupported::Case("a calling convention other than System V")),
    }
}

pub fn parameters(signature: &Signature) -> Result<Assignment, Unsupported> {
    check(signature)?;
    let (mut words, mut floats, mut stack) = (0, 0, 0);
    let mut ways = Vec::with_capacity(signature.params.len());
    for parameter in &signature.params {
        ways.push(match parameter.purpose {
            ArgumentPurpose::StructArgument(size) => {
                let count = size.div_ceil(8);
                if count > MAX_STRUCT_WORDS {
                    return Err(Unsupported::Case("a large struct on the stack"));
                }
                let start = stack;
                stack += count;
                Way::Struct(start, count)
            }
            ArgumentPurpose::Normal | ArgumentPurpose::StructReturn => {
                parameter_way(parameter, &mut words, &mut floats, &mut stack)
            }
            _ => return Err(Unsupported::Case("a special parameter")),
        });
    }
    Ok(Assignment { ways, stack_words: stack.next_multiple_of(2) })
}

fn parameter_way(parameter: &AbiParam, words: &mut usize, floats: &mut u8, stack: &mut u32) -> Way {
    let ty = parameter.value_type;
    if ty == types::I128 {
        let (first, second) = (WORDS.get(*words), WORDS.get(*words + 1));
        *words += 2;
        if let (Some(&first), Some(&second)) = (first, second) {
            return Way::Two(Slot::Register(first), Slot::Register(second));
        }
        let start = stack.next_multiple_of(2);
        *stack = start + 2;
        return Way::Two(Slot::Stack(start), Slot::Stack(start + 1));
    }
    if is_in_xmm(ty) {
        if *floats < 8 {
            *floats += 1;
            return Way::One(Slot::Register(XMM0 + *floats - 1));
        }
    } else if let Some(&register) = WORDS.get(*words) {
        *words += 1;
        return Way::One(Slot::Register(register));
    }
    let count = ty.bytes().div_ceil(8);
    let start = stack.next_multiple_of(count);
    *stack = start + count;
    Way::One(Slot::Stack(start))
}

pub fn results(signature: &Signature) -> Result<Vec<Way>, Unsupported> {
    let (mut words, mut floats) = (0, 0);
    let mut next = |ty: Type| {
        if is_in_xmm(ty) {
            floats += 1;
            (floats <= 2).then(|| Slot::Register(XMM0 + floats - 1))
        } else {
            words += 1;
            RESULTS.get(words - 1).map(|&it| Slot::Register(it))
        }
    };
    let mut ways = Vec::with_capacity(signature.returns.len());
    for result in &signature.returns {
        let ty = result.value_type;
        let way = if ty == types::I128 {
            next(ty).zip(next(ty)).map(|(low, high)| Way::Two(low, high))
        } else {
            next(ty).map(Way::One)
        };
        ways.push(way.ok_or(Unsupported::Case("more results than registers"))?);
    }
    Ok(ways)
}
