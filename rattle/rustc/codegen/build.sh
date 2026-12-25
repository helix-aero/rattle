#!/usr/bin/env bash
# Copyright 2026 Helix Aero
# SPDX-License-Identifier: Apache-2.0
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
toolchain=${RATTLE_TOOLCHAIN:-stable}
source=$(rustc "+$toolchain" --print sysroot)/lib/rustlib/rustc-src/rust/compiler/rustc_codegen_cranelift
work=$here/target/source

if [ ! -d "$source" ]; then
    echo "The rustc-dev component is missing: rustup component add --toolchain $toolchain rustc-dev llvm-tools" >&2
    exit 1
fi

fresh=$here/target/fresh
rm -rf "$fresh"
mkdir -p "$fresh" "$work"
cp -r "$source/." "$fresh"
rm -f "$fresh/rust-toolchain.toml"
patch --quiet --directory "$fresh" --strip 1 < "$here/hook.patch"
cp "$here"/{msvc,rattle,vendor,windows}.rs "$fresh/src/"
[ ! -f "$work/Cargo.lock" ] || cp "$work/Cargo.lock" "$fresh/Cargo.lock"
(cd "$fresh" && find . -type f) | while read -r file; do
    if ! cmp --silent "$fresh/$file" "$work/$file"; then
        mkdir -p "$(dirname "$work/$file")"
        cp "$fresh/$file" "$work/$file"
    fi
done

RUSTC_BOOTSTRAP=1 CARGO_TARGET_DIR=$here/target/build RUSTC_WRAPPER= \
    cargo "+$toolchain" build --release --manifest-path "$work/Cargo.toml" --features unwinding,inline_asm_sym
backend=$here/target/librustc_codegen_rattle.so
cp "$here/target/build/release/librustc_codegen_cranelift.so" "$backend.new"
mv "$backend.new" "$backend"
echo "$backend"
