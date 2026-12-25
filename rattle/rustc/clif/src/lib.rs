// Copyright 2026 Helix Aero
// SPDX-License-Identifier: Apache-2.0

//! Compiles functions of Cranelift's IR to x86-64 with Rattle's flat code generator.

mod abi;
mod atomics;
mod floats;
mod lower;
mod order;
mod vectors;
mod words;

use cranelift_codegen::ir::{ExternalName, Function, Opcode, SourceLoc};
use rattle_flat::object::{Field, Symbol};
use rattle_flat::quick::convention;
pub use rattle_flat::quick::convention::Convention;
pub use rattle_flat::quick::{Backend, Refusal, Shape};

/// Why a function has to be compiled another way.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Unsupported {
    Instruction(Opcode),
    Case(&'static str),
    /// The pass that gave up.
    TooLarge(&'static str),
}

impl std::fmt::Display for Unsupported {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Unsupported::Instruction(opcode) => write!(f, "the instruction {opcode}"),
            Unsupported::Case(what) => f.write_str(what),
            Unsupported::TooLarge(what) => write!(f, "a function that is too large for {what}"),
        }
    }
}

/// A function's code, for x86-64 with AVX2, BMI, FMA, LZCNT and POPCNT.
#[derive(Debug)]
pub struct Compiled {
    pub bytes: Vec<u8>,
    pub relocations: Vec<Relocation>,
    /// By rising return offsets.
    pub sites: Vec<Site>,
    pub frame: Shape,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum How {
    /// Four bytes, for `R_X86_64_PLT32`.
    Call,
    /// Four bytes, for `R_X86_64_PC32`.
    Distance,
    /// Four bytes, for `R_X86_64_GOTPCREL`.
    Got,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Target {
    Name(ExternalName),
    /// A function without parameters that gives the address of this thread's copy of a static.
    /// The caller has to supply it.
    ThreadLocal(ExternalName),
}

/// The addend already accounts for the four bytes.
#[derive(Clone, Debug)]
pub struct Relocation {
    pub offset: u32,
    pub how: How,
    pub target: Target,
    pub addend: i64,
}

#[derive(Clone, Copy, Debug)]
pub struct Site {
    /// Just behind the call.
    pub returns_to: u32,
    pub source: SourceLoc,
    /// Where the unwinder enters, with the exception's address in `rax`, and the handler's tag.
    pub pad: Option<(u32, u32)>,
}

const BREAKPOINT: u8 = 0xCC;

pub(crate) struct Extern {
    pub target: Target,
    pub is_near: bool,
}

pub fn compile(backend: &mut Backend, func: &Function) -> Result<Compiled, Unsupported> {
    let mut lowered = lower::lower(backend, func, false)?;
    let (code, frame) = match backend.finish() {
        Ok(done) => done,
        Err(Refusal::NeedsPadding) => {
            lowered = lower::lower(backend, func, true)?;
            backend.finish().map_err(refused)?
        }
        Err(refusal) => return Err(refused(refusal)),
    };
    Ok(assemble(backend, lowered, code, frame))
}

fn refused(refusal: Refusal) -> Unsupported {
    Unsupported::Case(match refusal {
        Refusal::TooLarge(what) => return Unsupported::TooLarge(what),
        Refusal::FrameTooLarge => "a frame that is too large",
        Refusal::Unwinding(what) => what,
        Refusal::NeedsPadding => "an object that can't be aligned",
    })
}

fn assemble(
    backend: &Backend,
    lowered: lower::Lowered,
    code: rattle_flat::object::Code,
    frame: Shape,
) -> Compiled {
    let mut bytes = code.bytes;
    let ends_with_call = |it: &rattle_flat::object::Relocation<Symbol>| {
        matches!(it.target, Symbol::Site(_)) && it.offset as usize == bytes.len()
    };
    if convention::is_windows() && code.relocations.iter().any(ends_with_call) {
        // Windows looks for a frame by the address that the call returns to.
        bytes.push(BREAKPOINT);
    }
    let mut relocations = Vec::with_capacity(code.relocations.len());
    let landing = &backend.landing;
    let mut returns = vec![0; landing.sites.len() as usize];
    let mut pads = vec![0; landing.sites.len() as usize + 1];
    for it in code.relocations {
        match it.target {
            Symbol::Site(site) => returns[site as usize] = it.offset,
            Symbol::Pad(pad) => pads[pad as usize] = it.offset,
            Symbol::Runtime(_) => unreachable!(),
            Symbol::Function(index) => {
                let target = &lowered.externs[index as usize];
                let (offset, how) = match it.field {
                    Field::Near => (it.offset, How::Call),
                    Field::Address(_) if target.is_near => (it.offset + 3, How::Distance),
                    Field::Address(_) => {
                        bytes[it.offset as usize + 1] = 0x8B;
                        (it.offset + 3, How::Got)
                    }
                    Field::Mark => unreachable!(),
                };
                relocations.push(Relocation { offset, how, target: target.target.clone(), addend: -4 });
            }
        }
    }

    let mut sites: Vec<Site> = (0..landing.sites.len())
        .map(|index| {
            let site = landing.sites.item(index);
            let call = &lowered.calls[site.source as usize];
            Site {
                returns_to: returns[index as usize],
                source: call.source,
                pad: call.tag.map(|tag| (pads[site.pad as usize], tag)),
            }
        })
        .collect();
    sites.sort_by_key(|site| site.returns_to);
    Compiled { bytes, relocations, sites, frame }
}
