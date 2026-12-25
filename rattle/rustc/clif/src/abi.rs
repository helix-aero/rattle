// Copyright 2026 Helix Aero
// SPDX-License-Identifier: Apache-2.0

//! The calling conventions, as Cranelift assigns them.

use crate::Unsupported;
use cranelift_codegen::ir::{AbiParam, ArgumentPurpose, Signature, Type, types};
use cranelift_codegen::isa::CallConv;
use rattle_flat::flat_ir::{RAX, RCX, RDI, RDX, RSI, XMM0};
use rattle_flat::quick::convention::{self, Convention};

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
    /// The address of 16 bytes.
    Address(Slot),
}

pub struct Assignment {
    pub ways: Vec<Way>,
    /// Always even.
    pub stack_words: u32,
}

const WORDS: [u8; 6] = [RDI, RSI, RDX, RCX, 8, 9];
const WINDOWS_WORDS: [u8; 4] = [RCX, RDX, 8, 9];
const RESULTS: [u8; 2] = [RAX, RDX];
const MAX_STRUCT_WORDS: u32 = 128;
const MAX_WINDOWS_PARAMETERS: usize = 100;

pub fn is_in_xmm(ty: Type) -> bool {
    ty.is_float() || ty.is_vector()
}

/// Gives the signature's convention, which has to be the process's.
fn check(signature: &Signature) -> Result<Convention, Unsupported> {
    let convention = match signature.call_conv {
        CallConv::SystemV => Convention::SystemV,
        CallConv::WindowsFastcall => Convention::Windows,
        _ => return Err(Unsupported::Case("an unusual calling convention")),
    };
    if convention != convention::current() {
        return Err(Unsupported::Case("the calling convention of another system"));
    }
    Ok(convention)
}

pub fn parameters(signature: &Signature) -> Result<Assignment, Unsupported> {
    let mut assigner = match check(signature)? {
        Convention::SystemV => Assigner { words: 0, floats: 0, stack: 0 },
        Convention::Windows => return windows_parameters(signature),
    };
    let mut ways = Vec::with_capacity(signature.params.len());
    for parameter in &signature.params {
        ways.push(match parameter.purpose {
            ArgumentPurpose::StructArgument(size) => {
                let count = size.div_ceil(8);
                if count > MAX_STRUCT_WORDS {
                    return Err(Unsupported::Case("a large struct on the stack"));
                }
                let start = assigner.stack;
                assigner.stack += count;
                Way::Struct(start, count)
            }
            ArgumentPurpose::Normal | ArgumentPurpose::StructReturn => assigner.way(parameter),
            _ => return Err(Unsupported::Case("a special parameter")),
        });
    }
    Ok(Assignment { ways, stack_words: assigner.stack.next_multiple_of(2) })
}

/// The first four words or floats have registers by their position, and each has room on the stack.
fn windows_parameters(signature: &Signature) -> Result<Assignment, Unsupported> {
    let mut position = 0;
    let mut next = |is_float: bool| {
        position += 1;
        match WINDOWS_WORDS.get(position as usize - 1) {
            Some(_) if is_float => Slot::Register(XMM0 + position - 1),
            Some(&register) => Slot::Register(register),
            None => Slot::Stack(position as u32 - 1),
        }
    };
    let mut ways = Vec::with_capacity(signature.params.len());
    if signature.params.len() > MAX_WINDOWS_PARAMETERS {
        return Err(Unsupported::Case("a long list of parameters"));
    }
    for parameter in &signature.params {
        let ty = parameter.value_type;
        ways.push(match parameter.purpose {
            ArgumentPurpose::Normal | ArgumentPurpose::StructReturn if ty == types::I128 => {
                Way::Two(next(false), next(false))
            }
            ArgumentPurpose::Normal | ArgumentPurpose::StructReturn if ty.bytes() <= 8 => {
                Way::One(next(is_in_xmm(ty)))
            }
            ArgumentPurpose::Normal if ty.bytes() == 16 => Way::Address(next(false)),
            _ => return Err(Unsupported::Case("a parameter that goes by reference")),
        });
    }
    Ok(Assignment { ways, stack_words: u32::from(position).next_multiple_of(2) })
}

struct Assigner {
    words: usize,
    floats: u8,
    stack: u32,
}

impl Assigner {
    fn way(&mut self, parameter: &AbiParam) -> Way {
        let ty = parameter.value_type;
        if ty == types::I128 {
            let (first, second) = (WORDS.get(self.words), WORDS.get(self.words + 1));
            self.words += 2;
            if let (Some(&first), Some(&second)) = (first, second) {
                return Way::Two(Slot::Register(first), Slot::Register(second));
            }
            let start = self.stack.next_multiple_of(2);
            self.stack = start + 2;
            return Way::Two(Slot::Stack(start), Slot::Stack(start + 1));
        }
        if is_in_xmm(ty) {
            if self.floats < 8 {
                self.floats += 1;
                return Way::One(Slot::Register(XMM0 + self.floats - 1));
            }
        } else if let Some(&register) = WORDS.get(self.words) {
            self.words += 1;
            return Way::One(Slot::Register(register));
        }
        let count = ty.bytes().div_ceil(8);
        let start = self.stack.next_multiple_of(count);
        self.stack = start + count;
        Way::One(Slot::Stack(start))
    }
}

pub fn results(signature: &Signature) -> Result<Vec<Way>, Unsupported> {
    check(signature)?;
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
