#!/usr/bin/env bash
# Copyright 2026 Helix Aero
# SPDX-License-Identifier: Apache-2.0
#
# compare.sh [<target> [<runner>...]]: builds each of the programs with Rattle and with LLVM, and
# compares what they print and their exit codes. They can use the crate `optimized`, which LLVM
# compiles in both cases.
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
target=${1:-x86_64-unknown-linux-gnu}
runner=("${@:2}")
folder=$(mktemp -d)
trap 'rm -rf "$folder"' EXIT
build=(rustc "+${RATTLE_TOOLCHAIN:-$(<"$here/toolchain")}" --edition 2021 --target "$target")
"${build[@]}" -O --crate-type rlib "$here/programs/optimized/lib.rs" --crate-name optimized --out-dir "$folder"
build+=(--extern "optimized=$folder/liboptimized.rlib")
failed=0
for program in "$here"/programs/*.rs; do
    name=$(basename "$program" .rs)
    "${build[@]}" "$program" -o "$folder/llvm.exe"
    "$here/target/rustc-rattle" "${build[@]}" --emit=link "$program" -o "$folder/rattle.exe"
    for backend in llvm rattle; do
        status=0
        "${runner[@]}" "$folder/$backend.exe" >"$folder/$backend.txt" 2>/dev/null || status=$?
        echo "exit $status" >>"$folder/$backend.txt"
    done
    if diff "$folder/llvm.txt" "$folder/rattle.txt"; then
        echo "$name: $(wc -l <"$folder/llvm.txt") equal lines"
    else
        failed=1
    fi
done
exit $failed
