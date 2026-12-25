// Copyright 2026 Helix Aero
// SPDX-License-Identifier: Apache-2.0

//! For `RUSTC_WRAPPER`: cargo gives the path of rustc and then its arguments. Only the calls that
//! generate code get the backend. The unstable option behind it must not reach the build scripts,
//! which would take the toolchain for a nightly one. Cranelift's objects name each constant, and
//! the linker would keep millions of these names.
//!
//! Rattle has no optimizer, so LLVM compiles the crates whose profile asks for one. With
//! `RATTLE_OPTIMIZED=1`, Rattle takes them too.

use std::env::consts::{DLL_PREFIX, DLL_SUFFIX};
use std::ffi::OsString;
use std::path::PathBuf;
use std::process::{Command, exit};

fn is_set(name: &str) -> bool {
    std::env::var_os(name).is_some_and(|value| !value.is_empty())
}

fn backend() -> PathBuf {
    if let Some(path) = std::env::var_os("RATTLE_BACKEND") {
        return path.into();
    }
    let wrapper = std::env::current_exe().expect("the path of rustc-rattle");
    wrapper.with_file_name(format!("{DLL_PREFIX}rustc_codegen_rattle{DLL_SUFFIX}"))
}

fn main() {
    let mut arguments: Vec<OsString> = std::env::args_os().skip(1).collect();
    if arguments.is_empty() {
        eprintln!("rustc-rattle is for cargo: RUSTC_WRAPPER=<path of rustc-rattle> cargo build");
        exit(2);
    }
    let rustc = arguments.remove(0);
    let mut command = Command::new(&rustc);
    command.args(&arguments);

    let (mut generates, mut optimized, mut is_msvc) = (false, false, cfg!(target_env = "msvc"));
    let mut previous = "";
    for argument in &arguments {
        let argument = argument.to_str().unwrap_or_default();
        if let Some(kinds) = argument.strip_prefix("--emit=") {
            generates |= kinds.contains("link") || kinds.contains("obj");
        }
        if let Some(target) = argument.strip_prefix("--target=") {
            is_msvc = target.ends_with("-msvc");
        } else if previous == "--target" {
            is_msvc = argument.ends_with("-msvc");
        }
        let option =
            argument
                .strip_prefix("-C")
                .unwrap_or(if previous == "-C" { argument } else { "" });
        if let Some(level) = option.strip_prefix("opt-level=") {
            optimized = level != "0";
        } else if argument == "-O" {
            optimized = true;
        }
        previous = argument;
    }

    if generates {
        if cfg!(target_os = "linux") && !is_msvc {
            command.arg("-Clink-arg=-Wl,--discard-locals");
        }
        if !optimized || is_set("RATTLE_OPTIMIZED") {
            let mut option = OsString::from("-Zcodegen-backend=");
            option.push(backend());
            command.arg(option).env("RUSTC_BOOTSTRAP", "1");
        }
    }
    run(command, &rustc);
}

#[cfg(unix)]
fn run(mut command: Command, rustc: &OsString) {
    use std::os::unix::process::CommandExt;
    eprintln!("{}: {}", rustc.display(), command.exec());
    exit(127);
}

#[cfg(not(unix))]
fn run(mut command: Command, rustc: &OsString) {
    match command.status() {
        Ok(status) => exit(status.code().unwrap_or(1)),
        Err(error) => {
            eprintln!("{}: {error}", rustc.display());
            exit(127);
        }
    }
}
