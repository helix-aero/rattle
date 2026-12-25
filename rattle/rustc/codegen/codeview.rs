// Copyright 2026 Helix Aero
// SPDX-License-Identifier: Apache-2.0

//! Debug information for Microsoft's linker and debuggers: the names and the lines of the functions,
//! in the CodeView format of a `.debug$S` section.
//!
//! <https://llvm.org/docs/PDB/CodeViewSymbols.html>

use cranelift_object::ObjectProduct;
use gimli::write::FileId;
use object::write::Relocation;
use object::{RelocationEncoding, RelocationFlags, RelocationKind, SectionKind};
use rustc_span::{FileName, RemapPathScopeComponents, SourceFile, SourceFileHashAlgorithm};

use crate::prelude::*;

const C13_SIGNATURE: u32 = 4;
const SYMBOLS: u32 = 0xF1;
const LINES: u32 = 0xF2;
const STRINGS: u32 = 0xF3;
const CHECKSUMS: u32 = 0xF4;

const S_END: u16 = 0x0006;
const S_GPROC32: u16 = 0x1110;
const S_COMPILE3: u16 = 0x113C;
const RUST: u32 = 0x15;
const X64: u16 = 0xD0;

const LARGEST_LINE: u64 = 0xFF_FFFF;
const IS_STATEMENT: u32 = 1 << 31;
/// A record holds its length in 16 bits.
const LONGEST_NAME: usize = 0xF000;

pub(crate) struct CodeView {
    producer: String,
    directory: String,
    files: FxHashMap<FileId, u32>,
    strings: Vec<u8>,
    checksums: Vec<u8>,
    functions: Vec<Function>,
}

struct Function {
    func_id: FuncId,
    name: String,
    size: u32,
    rows: Vec<Row>,
}

pub(crate) struct Row {
    pub(crate) start: u32,
    pub(crate) file: FileId,
    pub(crate) line: u64,
}

impl CodeView {
    pub(crate) fn new(producer: String, directory: String) -> CodeView {
        CodeView {
            producer,
            directory,
            files: FxHashMap::default(),
            strings: vec![0],
            checksums: Vec::new(),
            functions: Vec::new(),
        }
    }

    pub(crate) fn add_file(&mut self, id: FileId, file: &SourceFile) {
        let name = match &file.name {
            FileName::Real(path) => {
                let path = path.path(RemapPathScopeComponents::DEBUGINFO).to_string_lossy();
                let is_absolute = path.starts_with(['/', '\\']) || path[1..].starts_with(':');
                if is_absolute { path.into_owned() } else { format!("{}\\{path}", self.directory) }
            }
            other => other.prefer_remapped_unconditionally().to_string(),
        };
        self.files.insert(id, self.checksums.len() as u32);
        self.checksums.extend((self.strings.len() as u32).to_le_bytes());
        self.strings.extend(name.bytes().chain([0]));
        let kind = match file.src_hash.kind {
            SourceFileHashAlgorithm::Md5 => 1,
            SourceFileHashAlgorithm::Sha1 => 2,
            SourceFileHashAlgorithm::Sha256 => 3,
            _ => 0,
        };
        let hash = if kind == 0 { &[] } else { file.src_hash.hash_bytes() };
        self.checksums.extend([hash.len() as u8, kind]);
        self.checksums.extend(hash);
        pad(&mut self.checksums);
    }

    pub(crate) fn add_function(
        &mut self,
        func_id: FuncId,
        name: String,
        size: u32,
        rows: Vec<Row>,
    ) {
        self.functions.push(Function { func_id, name, size, rows });
    }

    pub(crate) fn emit(self, product: &mut ObjectProduct) {
        let mut section =
            Section { data: C13_SIGNATURE.to_le_bytes().to_vec(), addresses: Vec::new() };
        section.part(SYMBOLS, |section| {
            section.record(S_COMPILE3, |section| {
                section.data.extend(RUST.to_le_bytes());
                section.data.extend(X64.to_le_bytes());
                section.data.extend([0; 16]);
                section.data.extend(self.producer.bytes().chain([0]));
            });
        });
        for function in &self.functions {
            section.part(SYMBOLS, |section| section.function(function));
            section.part(LINES, |section| section.lines(function, &self.files));
        }
        section.part(CHECKSUMS, |section| section.data.extend(&self.checksums));
        section.part(STRINGS, |section| section.data.extend(&self.strings));
        section.emit(product);
    }
}

fn pad(data: &mut Vec<u8>) {
    data.resize(data.len().next_multiple_of(4), 0);
}

struct Section {
    data: Vec<u8>,
    addresses: Vec<(usize, FuncId)>,
}

impl Section {
    fn part(&mut self, kind: u32, write: impl FnOnce(&mut Section)) {
        self.data.extend(kind.to_le_bytes());
        let length = self.data.len();
        self.data.extend([0; 4]);
        write(self);
        let size = (self.data.len() - length - 4) as u32;
        self.data[length..length + 4].copy_from_slice(&size.to_le_bytes());
        pad(&mut self.data);
    }

    fn record(&mut self, kind: u16, write: impl FnOnce(&mut Section)) {
        let length = self.data.len();
        self.data.extend([0; 2]);
        self.data.extend(kind.to_le_bytes());
        write(self);
        pad(&mut self.data);
        let size = (self.data.len() - length - 2) as u16;
        self.data[length..length + 2].copy_from_slice(&size.to_le_bytes());
    }

    fn address(&mut self, func_id: FuncId) {
        self.addresses.push((self.data.len(), func_id));
        self.data.extend([0; 6]);
    }

    fn function(&mut self, function: &Function) {
        self.record(S_GPROC32, |section| {
            section.data.extend([0; 12]);
            section.data.extend(function.size.to_le_bytes());
            section.data.extend(0u32.to_le_bytes());
            section.data.extend(function.size.to_le_bytes());
            section.data.extend([0; 4]);
            section.address(function.func_id);
            section.data.push(0);
            let name = &function.name;
            let name = &name[..name.floor_char_boundary(LONGEST_NAME)];
            section.data.extend(name.bytes().chain([0]));
        });
        self.record(S_END, |_| {});
    }

    fn lines(&mut self, function: &Function, files: &FxHashMap<FileId, u32>) {
        self.address(function.func_id);
        self.data.extend([0; 2]);
        self.data.extend(function.size.to_le_bytes());
        for rows in function.rows.chunk_by(|one, next| one.file == next.file) {
            self.data.extend(files[&rows[0].file].to_le_bytes());
            self.data.extend((rows.len() as u32).to_le_bytes());
            self.data.extend((12 + 8 * rows.len() as u32).to_le_bytes());
            for row in rows {
                self.data.extend(row.start.to_le_bytes());
                let line = row.line.min(LARGEST_LINE) as u32;
                self.data.extend((line | IS_STATEMENT).to_le_bytes());
            }
        }
    }

    fn emit(self, product: &mut ObjectProduct) {
        let id = product.object.add_section(Vec::new(), b".debug$S".to_vec(), SectionKind::Debug);
        product.object.set_section_data(id, self.data, 4);
        for (offset, func_id) in self.addresses {
            let symbol = product.function_symbol(func_id);
            for (offset, kind, size) in [
                (offset, RelocationKind::SectionOffset, 32),
                (offset + 4, RelocationKind::SectionIndex, 16),
            ] {
                let flags =
                    RelocationFlags::Generic { kind, encoding: RelocationEncoding::Generic, size };
                let relocation = Relocation { offset: offset as u64, symbol, flags, addend: 0 };
                product.object.add_relocation(id, relocation).unwrap();
            }
        }
    }
}
