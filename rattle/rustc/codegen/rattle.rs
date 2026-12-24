// Copyright 2026 Helix Aero
// SPDX-License-Identifier: Apache-2.0

//! Compiles functions with Rattle's flat code generator where it can, and leaves the others to
//! Cranelift.
//!
//! These variables of the environment choose and report:
//!
//! - `RATTLE_CODEGEN`: `off` leaves every function to Cranelift, and `only` stops at the first one
//!   that Rattle can't compile.
//! - `RATTLE_SYMBOLS`: a string of `0` and `1`. Rattle only gets the functions whose symbol has a
//!   hash that ends in these bits, which finds a miscompiled function by halves.
//! - `RATTLE_REPORT`: a file. Each module adds a line with its counts, and one for each function
//!   that Cranelift got, with the reason.
//! - `RATTLE_DUMP`: a folder for the Cranelift IR of those functions.

use std::cell::RefCell;
use std::fmt::Write as _;
use std::io::Write as _;
use std::sync::LazyLock;

use cranelift_codegen::binemit::Reloc;
use cranelift_codegen::ir::{ExternalName, LibCall};
use cranelift_module::{DataId, ModuleReloc, ModuleRelocTarget, ModuleResult};
use gimli::write::{CallFrameInstruction, FrameDescriptionEntry};
use rattle_clif::{Backend, Compiled, How, Target};
use target_lexicon::{Architecture, BinaryFormat};

use crate::debuginfo::address_for_func;
use crate::prelude::*;

const ALIGNMENT: u64 = 16;

#[derive(PartialEq)]
enum Mode {
    Off,
    On,
    Only,
}

struct Options {
    mode: Mode,
    symbols: String,
    report: Option<String>,
    dump: Option<String>,
}

static OPTIONS: LazyLock<Options> = LazyLock::new(|| Options {
    mode: match std::env::var("RATTLE_CODEGEN").as_deref() {
        Ok("off") => Mode::Off,
        Ok("only") => Mode::Only,
        _ => Mode::On,
    },
    symbols: std::env::var("RATTLE_SYMBOLS").unwrap_or_default(),
    report: std::env::var("RATTLE_REPORT").ok(),
    dump: std::env::var("RATTLE_DUMP").ok(),
});

thread_local! {
    static BACKEND: RefCell<Backend> = RefCell::new(Backend::new());
    static LINES: RefCell<Lines> = RefCell::new(Lines::default());
}

/// Where the source locations of a function's code start, and the code's size.
#[derive(Default)]
pub(crate) struct Lines {
    pub(crate) starts: Vec<(u32, SourceLoc)>,
    pub(crate) size: u32,
}

/// Those of the function that this thread has just compiled.
pub(crate) fn latest_lines() -> Lines {
    LINES.take()
}

/// A call's return offset, with the landing pad and its tag.
pub(crate) type CallSites = Vec<(u32, Option<(u32, u32)>)>;

#[derive(Default)]
pub(crate) struct Rattle {
    getters: FxHashMap<DataId, FuncId>,
    compiled: usize,
    left: usize,
    reasons: String,
}

impl Rattle {
    /// Defines the function, unless it is one for Cranelift. Gives what unwinding needs.
    pub(crate) fn define(
        &mut self,
        module: &mut dyn Module,
        func_id: FuncId,
        func: &Function,
    ) -> ModuleResult<Option<(FrameDescriptionEntry, CallSites)>> {
        let triple = module.isa().triple();
        if OPTIONS.mode == Mode::Off
            || triple.architecture != Architecture::X86_64
            || triple.binary_format != BinaryFormat::Elf
        {
            return Ok(None);
        }
        let name = module.declarations().get_function_decl(func_id).linkage_name(func_id);
        if !is_chosen(&name) {
            return Ok(None);
        }

        let compiled =
            BACKEND.with_borrow_mut(|backend| rattle_clif::compile(backend, func));
        let compiled = match compiled {
            Ok(compiled) => compiled,
            Err(why) => {
                if OPTIONS.mode == Mode::Only {
                    panic!("Rattle can't compile {name}: {why}");
                }
                self.left += 1;
                if let Some(folder) = &OPTIONS.dump {
                    let short: String = name.chars().take(200).collect();
                    let _ = std::fs::write(format!("{folder}/{short}.clif"), func.to_string());
                }
                if OPTIONS.report.is_some() {
                    writeln!(self.reasons, "left {name}: {why}").unwrap();
                }
                return Ok(None);
            }
        };

        let mut relocs = Vec::with_capacity(compiled.relocations.len());
        for it in &compiled.relocations {
            let (kind, name) = match &it.target {
                Target::Name(name) => (it.how, module_name(func, name)),
                Target::ThreadLocal(name) => {
                    let ModuleRelocTarget::User { index, .. } = module_name(func, name) else {
                        bug!("a thread's static without a name")
                    };
                    let getter = self.getter(module, DataId::from_u32(index))?;
                    (it.how, getter.into())
                }
            };
            let kind = match kind {
                How::Call => Reloc::X86CallPLTRel4,
                How::Distance => Reloc::X86PCRel4,
                How::Got => Reloc::X86GOTPCRel4,
            };
            relocs.push(ModuleReloc { offset: it.offset, kind, name, addend: it.addend });
        }
        module.define_function_bytes(func_id, ALIGNMENT, &compiled.bytes, &relocs)?;
        self.compiled += 1;

        LINES.set(lines(&compiled));
        let sites = compiled.sites.iter().map(|site| (site.returns_to, site.pad)).collect();
        Ok(Some((frame_entry(func_id, &compiled), sites)))
    }

    /// The function that gives the address of this thread's copy.
    fn getter(&mut self, module: &mut dyn Module, data: DataId) -> ModuleResult<FuncId> {
        if let Some(&getter) = self.getters.get(&data) {
            return Ok(getter);
        }
        let mut signature = module.make_signature();
        signature.returns.push(AbiParam::new(types::I64));
        let getter = module.declare_anonymous_function(&signature)?;
        // The linker recognizes the general dynamic model by exactly these 16 bytes after the first
        // instruction (ELF Handling For Thread-Local Storage, section 3.4.6 for x86-64).
        #[rustfmt::skip]
        let bytes = [
            0x48, 0x83, 0xEC, 0x08,                         // sub rsp, 8
            0x66, 0x48, 0x8D, 0x3D, 0, 0, 0, 0,             // data16 lea rdi, [rip + data@tlsgd]
            0x66, 0x66, 0x48, 0xE8, 0, 0, 0, 0,             // data16 data16 rex.W call __tls_get_addr
            0x48, 0x83, 0xC4, 0x08,                         // add rsp, 8
            0xC3,                                           // ret
        ];
        let relocs = [
            ModuleReloc {
                offset: 8,
                kind: Reloc::ElfX86_64TlsGd,
                name: data.into(),
                addend: -4,
            },
            ModuleReloc {
                offset: 16,
                kind: Reloc::X86CallPLTRel4,
                name: ModuleRelocTarget::LibCall(LibCall::ElfTlsGetAddr),
                addend: -4,
            },
        ];
        module.define_function_bytes(getter, ALIGNMENT, &bytes, &relocs)?;
        self.getters.insert(data, getter);
        Ok(getter)
    }
}

impl Drop for Rattle {
    fn drop(&mut self) {
        let Some(report) = &OPTIONS.report else { return };
        let text = format!("module {} {}\n{}", self.compiled, self.left, self.reasons);
        let file = std::fs::OpenOptions::new().append(true).create(true).open(report);
        let _ = file.and_then(|mut file| file.write_all(text.as_bytes()));
    }
}

fn is_chosen(name: &str) -> bool {
    if OPTIONS.symbols.is_empty() {
        return true;
    }
    let mut hash = 0xCBF2_9CE4_8422_2325u64;
    for byte in name.bytes() {
        hash = (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01B3);
    }
    hash ^= hash >> 29;
    OPTIONS.symbols.bytes().rev().enumerate().all(|(bit, wanted)| {
        hash >> bit & 1 == u64::from(wanted - b'0')
    })
}

fn module_name(func: &Function, name: &ExternalName) -> ModuleRelocTarget {
    match *name {
        ExternalName::User(name) => {
            let name = &func.params.user_named_funcs()[name];
            ModuleRelocTarget::user(name.namespace, name.index)
        }
        ExternalName::LibCall(call) => ModuleRelocTarget::LibCall(call),
        ExternalName::KnownSymbol(symbol) => ModuleRelocTarget::KnownSymbol(symbol),
        ExternalName::TestCase(_) => unreachable!(),
    }
}

/// The code up to a call's end counts as the call's line, back to the call before it.
fn lines(compiled: &Compiled) -> Lines {
    let mut starts = Vec::with_capacity(compiled.sites.len() + 1);
    let mut start = 0;
    for site in &compiled.sites {
        starts.push((start, site.source));
        start = site.returns_to;
    }
    let size = compiled.bytes.len() as u32;
    if start < size {
        starts.push((start, SourceLoc::default()));
    }
    Lines { starts, size }
}

fn frame_entry(func_id: FuncId, compiled: &Compiled) -> FrameDescriptionEntry {
    let mut entry =
        FrameDescriptionEntry::new(address_for_func(func_id), compiled.bytes.len() as u32);
    let (mut at, mut depth) = (0, 8);
    // The numbers that x86 and DWARF have for the registers, in the order of the pushes.
    for (own, dwarf) in [(3, gimli::X86_64::RBX), (5, gimli::X86_64::RBP), (12, gimli::X86_64::R12), (13, gimli::X86_64::R13)] {
        if compiled.frame.pushed >> own & 1 == 1 {
            at += if own < 8 { 1 } else { 2 };
            depth += 8;
            entry.add_instruction(at, CallFrameInstruction::CfaOffset(depth));
            entry.add_instruction(at, CallFrameInstruction::Offset(dwarf, -depth));
        }
    }
    if compiled.frame.size > 0 {
        depth += compiled.frame.size as i32;
        entry.add_instruction(compiled.frame.body, CallFrameInstruction::CfaOffset(depth));
    }
    entry
}
