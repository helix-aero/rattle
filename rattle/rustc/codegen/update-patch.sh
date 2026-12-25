#!/usr/bin/env bash
# Copyright 2026 Helix Aero
# SPDX-License-Identifier: Apache-2.0
#
# Writes hook.patch from what has been edited in target/source.
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
source=$(rustc "+${RATTLE_TOOLCHAIN:-$(<"$here/toolchain")}" --print sysroot)/lib/rustlib/rustc-src/rust/compiler/rustc_codegen_cranelift
cd "$source"
{ find src -type f; echo Cargo.toml; } | LC_ALL=C sort | while read -r file; do
    diff --unified --label "a/$file" --label "b/$file" "$file" "$here/target/source/$file" || true
done > "$here/hook.patch"
