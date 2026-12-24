// Copyright 2026 Helix Aero
// SPDX-License-Identifier: Apache-2.0

//! Runs a function's code from both compilers.

#![allow(dead_code)]

use cranelift_codegen::Context;
use cranelift_codegen::control::ControlPlane;
use cranelift_codegen::ir::Function;
use cranelift_codegen::isa::{self, OwnedTargetIsa};
use cranelift_codegen::settings::{self, Configurable};
use cranelift_codegen::binemit::Reloc;
use cranelift_codegen::FinalizedRelocTarget;
use cranelift_codegen::ir::ExternalName;
use rattle_clif::{Backend, How, Target, Unsupported, compile};

pub struct Page {
    start: *mut u8,
    len: usize,
}

unsafe extern "C" {
    fn mmap(at: *mut u8, len: usize, protection: i32, flags: i32, file: i32, offset: i64) -> *mut u8;
    fn munmap(at: *mut u8, len: usize) -> i32;
}

impl Page {
    pub fn new(code: &[u8]) -> Page {
        let len = code.len().next_multiple_of(4096);
        // SAFETY: a private anonymous mapping, which is as long as what is written to it.
        unsafe {
            let start = mmap(std::ptr::null_mut(), len, 7, 0x22, -1, 0);
            assert!(start as isize != -1);
            std::ptr::copy_nonoverlapping(code.as_ptr(), start, code.len());
            Page { start, len }
        }
    }

    pub fn start(&self) -> *const u8 {
        self.start
    }

    /// Calls it as `extern "C" fn(*const u8, *mut u8)`.
    pub fn run(&self, input: &[u128], output: &mut [u128]) {
        // SAFETY: the tests' functions only touch these two arrays.
        unsafe {
            let code: extern "C" fn(*const u128, *mut u128) = std::mem::transmute(self.start);
            code(input.as_ptr(), output.as_mut_ptr());
        }
    }
}

impl Drop for Page {
    fn drop(&mut self) {
        // SAFETY: it was mapped in `new`.
        unsafe { munmap(self.start, self.len) };
    }
}

pub fn target() -> OwnedTargetIsa {
    let mut flags = settings::builder();
    flags.set("enable_llvm_abi_extensions", "true").unwrap();
    flags.set("opt_level", "none").unwrap();
    let mut builder = isa::lookup_by_name("x86_64-unknown-linux-gnu").unwrap();
    for flag in ["has_sse41", "has_ssse3", "has_avx", "has_avx2", "has_fma", "has_popcnt", "has_lzcnt", "has_bmi1", "has_bmi2"] {
        builder.enable(flag).unwrap();
    }
    builder.finish(settings::Flags::new(flags)).unwrap()
}

pub fn parse(text: &str) -> Vec<Function> {
    cranelift_reader::parse_functions(text).unwrap_or_else(|e| panic!("{e}\n{text}"))
}

pub fn by_cranelift(isa: &OwnedTargetIsa, func: &Function) -> Vec<u8> {
    let mut context = Context::for_function(func.clone());
    let code = context
        .compile(&**isa, &mut ControlPlane::default())
        .unwrap_or_else(|e| panic!("{:?}\n{func}", e.inner));
    code.code_buffer().to_vec()
}

pub fn by_rattle(backend: &mut Backend, func: &Function) -> Result<Vec<u8>, Unsupported> {
    let compiled = compile(backend, func)?;
    assert!(compiled.relocations.is_empty());
    Ok(compiled.bytes)
}

/// Runs both on the input, and fails if the outputs differ.
pub fn agree(isa: &OwnedTargetIsa, backend: &mut Backend, func: &Function, inputs: &[Vec<u128>]) -> Result<(), Unsupported> {
    let ours = by_rattle(backend, func)?;
    let theirs = by_cranelift(isa, func);
    let (page, model) = (Page::new(&ours), Page::new(&theirs));
    for input in inputs {
        let (mut mine, mut expected) = ([0u128; 16], [0u128; 16]);
        model.run(input, &mut expected);
        page.run(input, &mut mine);
        if mine != expected {
            std::fs::write("/tmp/rattle-ours.bin", &ours).unwrap();
            panic!("{func}\ninput    {input:x?}\nexpected {expected:x?}\ngot      {mine:x?}\n{ours:02x?}");
        }
    }
    Ok(())
}

/// Lays functions that call each other out in one page. The first one is the entry.
pub fn link(parts: Vec<(Vec<u8>, Vec<(u32, How, u32, i64)>)>) -> Page {
    let mut code = Vec::new();
    let starts: Vec<usize> = parts
        .iter()
        .map(|(bytes, _)| {
            code.resize(code.len().next_multiple_of(32), 0xCC);
            code.extend_from_slice(bytes);
            code.len() - bytes.len()
        })
        .collect();
    code.resize(code.len().next_multiple_of(8), 0xCC);
    let table = code.len();
    code.resize(table + 8 * starts.len(), 0);
    for ((_, relocations), start) in parts.iter().zip(&starts) {
        for &(offset, how, target, addend) in relocations {
            let at = start + offset as usize;
            let to = if how == How::Got { table + 8 * target as usize } else { starts[target as usize] };
            let value = (to as i64 + addend - at as i64) as i32;
            code[at..at + 4].copy_from_slice(&value.to_le_bytes());
        }
    }
    let page = Page::new(&code);
    for (index, start) in starts.iter().enumerate() {
        // SAFETY: the table is inside the page.
        unsafe { *page.start.add(table + 8 * index).cast::<u64>() = page.start as u64 + *start as u64 };
    }
    page
}

fn index_of(name: &ExternalName) -> u32 {
    let ExternalName::TestCase(name) = name else {
        panic!("{name:?}")
    };
    String::from_utf8(name.raw().to_vec()).unwrap()[1..].parse().unwrap()
}

/// Functions are called `%f0`, `%f1` and so on.
pub fn part_by_cranelift(isa: &OwnedTargetIsa, func: &Function) -> (Vec<u8>, Vec<(u32, How, u32, i64)>) {
    let mut context = Context::for_function(func.clone());
    let code = context
        .compile(&**isa, &mut ControlPlane::default())
        .unwrap_or_else(|e| panic!("{:?}\n{func}", e.inner));
    let relocations = code
        .buffer
        .relocs()
        .iter()
        .map(|it| {
            assert!(matches!(it.kind, Reloc::X86CallPCRel4 | Reloc::X86PCRel4), "{:?}", it.kind);
            let FinalizedRelocTarget::ExternalName(name) = &it.target else {
                panic!()
            };
            (it.offset, How::Distance, index_of(name), it.addend)
        })
        .collect();
    (code.code_buffer().to_vec(), relocations)
}

pub fn part_by_rattle(backend: &mut Backend, func: &Function) -> Result<(Vec<u8>, Vec<(u32, How, u32, i64)>), Unsupported> {
    let compiled = compile(backend, func)?;
    let relocations = compiled
        .relocations
        .iter()
        .map(|it| {
            let Target::Name(name) = &it.target else { panic!() };
            (it.offset, it.how, index_of(name), it.addend)
        })
        .collect();
    Ok((compiled.bytes, relocations))
}
