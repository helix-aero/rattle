// Copyright 2026 Helix Aero
// SPDX-License-Identifier: Apache-2.0

//! Writes one Rust file from the `.rt` crates that the flat code generator needs.

mod edits;
mod translate;

use std::path::{Path, PathBuf};

/// A Rattle crate: its name in paths, its root file and the root modules to leave out.
struct Source {
    name: &'static str,
    root: &'static str,
    without: &'static [&'static str],
}

const SOURCES: &[Source] = &[
    Source { name: "limits", root: "compiler/limits/src/lib.rt", without: &["config", "effort", "threads"] },
    Source { name: "machine", root: "compiler/backend/x86/machine/src/lib.rt", without: &[] },
    Source { name: "x64_support", root: "compiler/backend/x86/support/src/lib.rt", without: &[] },
    Source { name: "x64", root: "compiler/backend/x86/inst/src/lib.rt", without: &[] },
    Source { name: "parts", root: "compiler/backend/x86/encode/parts/src/lib.rt", without: &[] },
    Source { name: "x64_encode", root: "compiler/backend/x86/encode/src/lib.rt", without: &[] },
    Source { name: "flat_ir", root: "compiler/backend/codegen/quick/ir/src/lib.rt", without: &[] },
    Source { name: "quick", root: "rustc/flat-host/overlay/flat.rt", without: &[] },
];

fn main() {
    let here = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let rattle = here.join("../..").canonicalize().unwrap();
    println!("cargo::rerun-if-changed=build");
    println!("cargo::rerun-if-changed=overlay");

    let names: Vec<&str> = SOURCES
        .iter()
        .map(|it| it.name)
        .chain(["object", "base", "specializer", "x64_backend", "tables", "mid"])
        .collect();
    let mut out = String::new();
    for source in SOURCES {
        let root = rattle.join(source.root);
        out.push_str(&format!("pub mod {} {{\n", source.name));
        inline(&mut out, &rattle, &root, source, &names, true);
        out.push_str("}\n");
    }
    for (name, path) in [
        ("specializer", "compiler/backend/passes/quick-specialize/src/table.rt"),
    ] {
        let source = Source { name, root: "", without: &[] };
        out.push_str(&format!("pub mod {name} {{ pub mod table {{\nuse crate::rust::ResizeWithCopies;\n"));
        inline(&mut out, &rattle, &rattle.join(path), &source, &names, false);
        out.push_str("} }\n");
    }
    let to = PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("flat.rs");
    std::fs::write(to, out).unwrap();
}

/// Git for Windows can write a symbolic link as a file that holds its target.
fn read(file: &Path) -> String {
    let text = std::fs::read_to_string(file).unwrap_or_else(|e| panic!("{}: {e}", file.display()));
    if text.ends_with(".rt") && !text.contains('\n') {
        return read(&file.with_file_name(text));
    }
    text.replace("\r\n", "\n")
}

/// Appends a file, with each `mod name;` replaced by that module's text.
fn inline(out: &mut String, rattle: &Path, file: &Path, source: &Source, all: &[&str], is_root: bool) {
    println!("cargo::rerun-if-changed={}", file.display());
    let text = edited(rattle, file, read(file));
    let names: Vec<&str> = all
        .iter()
        .copied()
        .filter(|name| !text.contains(&format!("\nmod {name};")))
        .collect();
    let code = translate::translate(&text, source.name, &names)
        .unwrap_or_else(|e| panic!("{}: {e}", file.display()));
    let code = without_exports(code, source.without);
    let folder = folder_of(rattle, file, source, is_root);
    for piece in translate::modules(&code) {
        match piece {
            translate::Piece::Code(code) => out.push_str(code),
            translate::Piece::Module { head, name } => {
                if source.without.contains(&name) {
                    continue;
                }
                let own = overlay_of(rattle, &folder, name).unwrap_or_else(|| folder.join(format!("{name}.rt")));
                out.push_str(head);
                out.push_str(&format!("mod {name} {{\n"));
                inline(out, rattle, &own, source, all, false);
                out.push_str("}\n");
            }
        }
    }
}

fn edited(rattle: &Path, file: &Path, mut text: String) -> String {
    let Ok(own) = file.strip_prefix(rattle.join(QUICK)) else {
        return text;
    };
    for edit in edits::EDITS.iter().filter(|it| Path::new(it.file) == own) {
        let count = text.matches(edit.old).count();
        assert!(count == 1, "{}: {count} places for the edit of `{}`", edit.file, edit.old);
        text = text.replace(edit.old, edit.new);
    }
    for (old, new) in edits::RENAMES {
        text = text.replace(old, new);
    }
    text
}

/// Drops the `pub use` lines of modules that are left out.
fn without_exports(mut code: String, without: &[&str]) -> String {
    for name in without {
        while let Some(start) = code.find(&format!("pub use {name}::")) {
            let end = start + code[start..].find(';').unwrap() + 1;
            code.replace_range(start..end, "");
        }
    }
    code
}

const QUICK: &str = "compiler/backend/codegen/quick/src";
const OVERLAY: &str = "rustc/flat-host/overlay";

/// Where a file's modules lie. The overlay's root stands for the flat backend's.
fn folder_of(rattle: &Path, file: &Path, source: &Source, is_root: bool) -> PathBuf {
    if source.name == "quick" && is_root {
        return rattle.join(QUICK);
    }
    if is_root {
        return file.parent().unwrap().to_path_buf();
    }
    let folder = file.with_extension("");
    match folder.strip_prefix(rattle.join(OVERLAY)) {
        Ok(rest) => rattle.join(QUICK).join(rest),
        Err(_) => folder,
    }
}

/// The host's own version of a module, if it has one.
fn overlay_of(rattle: &Path, folder: &Path, name: &str) -> Option<PathBuf> {
    let rest = folder.strip_prefix(rattle.join(QUICK)).ok()?;
    let own = rattle.join(OVERLAY).join(rest).join(format!("{name}.rt"));
    own.exists().then_some(own)
}
