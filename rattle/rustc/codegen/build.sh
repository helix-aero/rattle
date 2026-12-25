#!/usr/bin/env bash
# Copyright 2026 Helix Aero
# SPDX-License-Identifier: Apache-2.0
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
toolchain=${RATTLE_TOOLCHAIN:-$(<"$here/toolchain")}
source=$(rustc "+$toolchain" --print sysroot)/lib/rustlib/rustc-src/rust/compiler/rustc_codegen_cranelift
work=$here/target/source

if [ ! -d "$source" ]; then
    echo "The rustc-dev component is missing: rustup toolchain install $toolchain --component rustc-dev,llvm-tools,rust-src" >&2
    exit 1
fi

fresh=$here/target/fresh
rm -rf "$fresh"
mkdir -p "$fresh" "$work"
cp -r "$source/." "$fresh"
rm -f "$fresh/rust-toolchain.toml"
patch --quiet --directory "$fresh" --strip 1 < "$here/hook.patch"
cp "$here"/{codeview,msvc,rattle,vendor,windows}.rs "$fresh/src/"
[ ! -f "$work/Cargo.lock" ] || cp "$work/Cargo.lock" "$fresh/Cargo.lock"
(cd "$fresh" && find . -type f) | while read -r file; do
    if ! cmp --silent "$fresh/$file" "$work/$file"; then
        mkdir -p "$(dirname "$work/$file")"
        cp "$fresh/$file" "$work/$file"
    fi
done

case $(uname -s) in
    MINGW* | MSYS* | CYGWIN*) prefix= suffix=.dll program=.exe ;;
    Darwin) prefix=lib suffix=.dylib program= ;;
    *) prefix=lib suffix=.so program= ;;
esac
RUSTC_BOOTSTRAP=1 CARGO_TARGET_DIR=$here/target/build RUSTC_WRAPPER= \
    cargo "+$toolchain" build --release --manifest-path "$work/Cargo.toml" --features unwinding,inline_asm_sym
rustc "+$toolchain" --edition 2024 -O "$here/rustc-rattle.rs" -o "$here/target/new-rustc-rattle$program"
mv "$here/target/new-rustc-rattle$program" "$here/target/rustc-rattle$program"
backend=$here/target/${prefix}rustc_codegen_rattle$suffix
cp "$here/target/build/release/${prefix}rustc_codegen_cranelift$suffix" "$backend.new"
mv "$backend.new" "$backend"
echo "$here/target/rustc-rattle$program"
