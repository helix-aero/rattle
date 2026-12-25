# Rattle's code generator for rustc

This folder makes `rustc` compile ordinary Rust with Rattle's quick code generator. The Rust source stays as it is: rustc still parses, checks and expands it, with its macros, build scripts and crates, and Rattle writes the x86-64 code in place of LLVM.

```sh
rustup toolchain install 1.100.1 --component rustc-dev,llvm-tools,rust-src
rustc/codegen/build.sh          # writes the backend and rustc-rattle to rustc/codegen/target
RUSTC_WRAPPER=$PWD/rustc/codegen/target/rustc-rattle cargo +1.100.1 build
```

The backend is a part of one version of rustc, which [`toolchain`](codegen/toolchain) names, and only works with that one. `hook.patch` has to be ported to use another. For Rust 1.101.0, run `git apply rattle/rustc/codegen/1.101.0.patch` from the repository's root before building. That port passes the comparisons with LLVM and the tests of four of the planner's crates, and is much less tested than 1.100.1.

On Windows, run these commands in Git Bash with the `x86_64-pc-windows-msvc` toolchain.

## How it works

| Step | Code | From |
|---|---|---|
| Rust to MIR | rustc | the toolchain |
| MIR to Cranelift's IR, data, debug information | `rustc_codegen_cranelift` | the toolchain's `rustc-dev`, with [`hook.patch`](codegen/hook.patch) and [`rattle.rs`](codegen/rattle.rs) |
| Cranelift's IR to Rattle's flat operations | [`clif`](clif) | this folder |
| Flat operations to machine code | [the quick backend](../compiler/backend/codegen/quick/README.md) | Rattle, through [`flat-host`](flat-host) |

`flat-host` translates the quick backend's `.rt` files to Rust when it is built. It leaves out the contracts and the ghost code, which have no effect at run time. [`edits.rs`](flat-host/build/edits.rs) lists each place where the host changes one of these files, and [`overlay`](flat-host/overlay) holds the files that it replaces: Rust needs landing pads, thread locals, atomics, vectors and calls through the System V calling convention, and Rattle's own programs don't.

Rattle gets each function first. Cranelift compiles the few that Rattle refuses, so every program compiles.

LLVM still has two jobs:

- **Crates that ask for optimization.** Rattle has no optimizer, so [`rustc-rattle`](codegen/rustc-rattle.rs) leaves a crate to LLVM when its Cargo profile sets an `opt-level` other than 0. `RATTLE_OPTIMIZED=1` gives these crates to Rattle too.
- **Instructions that neither Rattle nor Cranelift knows.** [`vendor.rs`](codegen/vendor.rs) puts each such vendor intrinsic in a small function that LLVM compiles, along with C calls that pass floats to a function with any number of arguments.

## Speed

A debug build of the HELIX flight planner, a workspace of 239 crates, for Linux on 4 cores. The last column gives Rattle the 74 crates that ask for optimization too, which makes the program slower.

| Build | LLVM | Rattle | Rattle, `RATTLE_OPTIMIZED=1` |
|---|---|---|---|
| From nothing | 534 s | 488 s | 286 to 312 s |
| After an edit in a large crate | 8.8 to 9.8 s | 7.8 to 8.7 s | 9.0 to 10.8 s |

These are one or two runs each, and those of the last column are from an earlier version. The gain is far from the one that Rattle has on its own programs, because rustc spends most of its time on its analysis, which stays.

## What is proven

The proofs in this repository are about Rattle's compiler, and they don't cover a program that is compiled here.

| | |
|---|---|
| Proven, for Rattle's own use | the quick backend's passes, before the edits and the overlay |
| Tested only | the translation to Rust, the edits, the overlay, `clif`, and the hook |
| Trusted | rustc, `rustc_codegen_cranelift`, the linker |

## Limits

- x86-64 only, for Linux and for Windows. On other targets every function goes to Cranelift.
- Windows programs have only run under Wine so far, and the MSVC ones with a small stand-in for Microsoft's C runtime and `rust-lld`, never with `link.exe`. A panic is a C++ exception there: each function with cleanup catches it and throws it again ([`msvc.rs`](codegen/msvc.rs)).
- On Windows, an exception skips the cleanup of a function that Cranelift compiles.
- The code needs a processor with AVX2, BMI1, BMI2, FMA, LZCNT and POPCNT.
- There is no optimization: the backend is for debug builds.
- Cranelift compiles functions with 128-bit atomics, arithmetic on vectors that aren't 128 bits long, and some vector instructions.
- Every atomic operation is sequentially consistent, which is stronger than what the source asks for.
- A line in the debug information covers the code up to the end of a call. Backtraces are exact, and stepping through a function is coarse.
- For MSVC, the PDB has the names and lines of the functions ([`codeview.rs`](codegen/codeview.rs)), and neither types nor variables.

## Finding a problem

| Variable | Effect |
|---|---|
| `RATTLE_CODEGEN=off` | leaves every function to Cranelift |
| `RATTLE_CODEGEN=only` | stops at the first function that Rattle can't compile |
| `RATTLE_SYMBOLS=0101` | gives Rattle only the functions whose symbol has a hash that ends in these bits, to find a miscompiled function by halves |
| `RATTLE_REPORT=file` | adds the count of functions for each module, and the reason for each one that Cranelift got |
| `RATTLE_OPTIMIZED=1` | gives Rattle the crates that ask for optimization too |
| `RATTLE_DUMP=folder` | writes the Cranelift IR of those functions, which `cargo run --example compile` in `clif` reads |

Cargo doesn't know about these variables or about a new build of the backend, so use an empty target folder after a change.

## Testing

```sh
cd clif
cargo test                                             # each operator, and random programs, against Cranelift
RATTLE_CASES=60000 RATTLE_SEED=7 cargo test --release  # more programs

cd ../codegen
./compare.sh                                           # whole programs, against LLVM
./compare.sh x86_64-pc-windows-gnu wine                # the same for Windows
```

To change the hook, edit `codegen/target/source` and run `codegen/update-patch.sh`.
