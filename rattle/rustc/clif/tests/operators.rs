// Copyright 2026 Helix Aero
// SPDX-License-Identifier: Apache-2.0

//! Each operator at each type, on telling operands, against Cranelift's own code.

mod common;

use common::{agree, parse, target};
use rattle_clif::{Backend, Convention};

const WORDS: &[&str] = &["i8", "i16", "i32", "i64"];
const INTEGERS: &[&str] = &["i8", "i16", "i32", "i64", "i128"];
const FLOATS: &[&str] = &["f32", "f64"];
const LANES: &[&str] = &["i8x16", "i16x8", "i32x4", "i64x2"];
const FLOAT_LANES: &[&str] = &["f32x4", "f64x2"];

fn integers(ty: &str) -> Vec<u128> {
    let bits: u32 = ty[1..].parse().unwrap();
    let top = 1u128 << (bits - 1);
    let mut all = vec![0, 1, 2, 3, 7, 8, 31, 32, 63, 64, 65, 100, 127, top - 1, top, top + 1, u128::MAX, u128::MAX - 1];
    all.extend([0x0123_4567_89AB_CDEF_0FED_CBA9_8765_4321, 0x8000_0000_0000_0000, 0xFFFF_FFFF_FFFF_FFFF, 1 << 64, 0xDEAD_BEEF_0BAD_F00D]);
    all
}

fn floats(ty: &str) -> Vec<u128> {
    let all = [0.0, -0.0, 1.0, -1.0, 0.5, 1.5, 2.5, -2.5, 1e10, -1e10, 1e19, 1e30, -1e30, 255.7, 256.0, 65535.5, 2147483648.0,
        4294967296.0, 9223372036854775808.0, 18446744073709551616.0, f64::INFINITY, f64::NEG_INFINITY, f64::NAN, 0.1, 3.0];
    all.iter().map(|&x| if ty == "f32" { (x as f32).to_bits() as u128 } else { x.to_bits() as u128 }).collect()
}

fn vectors(is_float: bool, ty: &str) -> Vec<u128> {
    if !is_float {
        return vec![0, u128::MAX, 0x0123_4567_89AB_CDEF_FEDC_BA98_7654_3210, 0x8000_7FFF_0001_FFFF_8000_0000_7FFF_FFFF,
            0x8080_7F7F_0101_FEFE_0000_0000_0000_0001, 0x8000_0000_0000_0000_7FFF_FFFF_FFFF_FFFF];
    }
    let lane = &ty[..3];
    let all = floats(lane);
    let count = if lane == "f32" { 4 } else { 2 };
    all.windows(count).map(|lanes| lanes.iter().rev().fold(0, |sum, &x| sum << (128 / count) | x)).collect()
}

fn values(ty: &str) -> Vec<u128> {
    match (ty.contains('x'), ty.starts_with('f')) {
        (true, is_float) => vectors(is_float, ty),
        (false, true) => floats(ty),
        (false, false) => integers(ty),
    }
}

struct Tester {
    isa: cranelift_codegen::isa::OwnedTargetIsa,
    backend: Backend,
    missing: Vec<String>,
    done: usize,
}

impl Tester {
    fn new() -> Tester {
        Tester { isa: target(), backend: Backend::new(Convention::SystemV), missing: Vec::new(), done: 0 }
    }

    /// The code uses `v10`, `v11` and `v12`, and gives `v20`, and `v21` if there are two results.
    fn check(&mut self, operands: &[&str], results: &[&str], code: &str, is_wanted: impl Fn(&[u128]) -> bool) {
        let mut text = String::from("function %f(i64, i64) system_v {\nblock0(v0: i64, v1: i64):\n");
        for (index, ty) in operands.iter().enumerate() {
            text += &format!("    v{} = load.{ty} notrap v0+{}\n", 10 + index, 16 * index);
        }
        text += &format!("    {code}\n");
        for (index, _) in results.iter().enumerate() {
            text += &format!("    store notrap v{}, v1+{}\n", 20 + index, 16 * index);
        }
        text += "    return\n}\n";
        let mut inputs = vec![vec![]];
        for ty in operands {
            let all = values(ty);
            inputs = inputs.iter().flat_map(|start: &Vec<u128>| {
                all.iter().map(|&x| [&start[..], &[x]].concat()).collect::<Vec<_>>()
            }).collect();
        }
        inputs.retain(|it| is_wanted(it));
        let func = parse(&text).remove(0);
        match agree(&self.isa, &mut self.backend, &func, &inputs) {
            Ok(()) => self.done += 1,
            Err(why) => self.missing.push(format!("{code} {operands:?}: {why}")),
        }
    }

    fn all(&mut self, operands: &[&str], results: &[&str], code: &str) {
        self.check(operands, results, code, |_| true);
    }

    fn finish(self, missing: &[&str]) {
        println!("{} operators agree", self.done);
        assert!(self.done > 0);
        let unexpected: Vec<_> = self.missing.iter().filter(|it| !missing.iter().any(|m| it.contains(m))).collect();
        assert!(unexpected.is_empty(), "{unexpected:#?}");
    }
}

#[test]
fn integers_of_two() {
    let mut t = Tester::new();
    for &ty in INTEGERS {
        for name in ["iadd", "isub", "imul", "band", "bor", "bxor", "umin", "umax", "smin", "smax"] {
            if ty == "i128" && name.ends_with(['n', 'x']) {
                continue;
            }
            t.all(&[ty, ty], &[ty], &format!("v20 = {name} v10, v11"));
        }
        for name in ["ishl", "ushr", "sshr", "rotl", "rotr"] {
            for count in ["i8", "i32", "i64"] {
                t.all(&[ty, count], &[ty], &format!("v20 = {name} v10, v11"));
            }
            for count in [0, 1, 5, 7, 8, 15, 31, 33, 63, 64, 70, 127] {
                t.all(&[ty], &[ty], &format!("v30 = iconst.i32 {count}\nv20 = {name} v10, v30"));
            }
        }
        for cond in ["eq", "ne", "slt", "sge", "sgt", "sle", "ult", "uge", "ugt", "ule"] {
            t.all(&[ty, ty], &["i8"], &format!("v20 = icmp {cond} v10, v11"));
            t.all(&[ty, ty], &["i8"], &format!("v30 = icmp {cond} v10, v11\nbrif v30, block1, block2\nblock1:\nv31 = iconst.i8 7\njump block3(v31)\nblock2:\nv32 = iconst.i8 9\njump block3(v32)\nblock3(v20: i8):"));
        }
    }
    t.finish(&[]);
}

#[test]
fn integers_with_flags() {
    let mut t = Tester::new();
    for &ty in INTEGERS {
        for name in ["uadd_overflow", "sadd_overflow", "usub_overflow", "ssub_overflow"] {
            t.all(&[ty, ty], &[ty, "i8"], &format!("v20, v21 = {name} v10, v11"));
        }
    }
    for &ty in WORDS {
        for name in ["umul_overflow", "smul_overflow"] {
            t.all(&[ty, ty], &[ty, "i8"], &format!("v20, v21 = {name} v10, v11"));
        }
    }
    t.finish(&[]);
}

#[test]
fn division() {
    let mut t = Tester::new();
    for &ty in WORDS {
        let bits: u32 = ty[1..].parse().unwrap();
        let mask = if bits == 64 { u64::MAX as u128 } else { (1 << bits) - 1 };
        for name in ["udiv", "urem", "sdiv", "srem"] {
            t.check(&[ty, ty], &[ty], &format!("v20 = {name} v10, v11"), |it| {
                it[1] & mask != 0 && !(it[1] & mask == mask && it[0] & mask == 1 << (bits - 1))
            });
            for by in [1i64, 2, 3, 5, 7, 10, 60, 64, 100, 127, -3, -10] {
                t.all(&[ty], &[ty], &format!("v30 = iconst.{ty} {by}\nv20 = {name} v10, v30"));
            }
        }
        for name in ["umulhi", "smulhi"] {
            t.all(&[ty, ty], &[ty], &format!("v20 = {name} v10, v11"));
        }
    }
    t.finish(&[]);
}

#[test]
fn integers_of_one() {
    let mut t = Tester::new();
    for &ty in INTEGERS {
        for name in ["ineg", "bnot", "iabs", "clz", "ctz", "popcnt", "cls", "bitrev", "bswap"] {
            if name == "bswap" && ty == "i8" || name == "cls" && ty == "i128" || name == "iabs" && ty == "i128" {
                continue;
            }
            t.all(&[ty], &[ty], &format!("v20 = {name} v10"));
        }
        for &to in INTEGERS {
            let (from_bits, to_bits): (u32, u32) = (ty[1..].parse().unwrap(), to[1..].parse().unwrap());
            if from_bits < to_bits {
                t.all(&[ty], &[to], &format!("v20 = uextend.{to} v10"));
                t.all(&[ty], &[to], &format!("v20 = sextend.{to} v10"));
            } else if from_bits > to_bits {
                t.all(&[ty], &[to], &format!("v20 = ireduce.{to} v10"));
            }
            t.all(&[ty], &[to], &format!("v20 = bmask.{to} v10"));
        }
        for &test in INTEGERS {
            t.all(&[test, ty, ty], &[ty], "v20 = select v10, v11, v12");
        }
    }
    t.all(&["i64", "i64"], &["i128"], "v20 = iconcat v10, v11");
    t.all(&["i128"], &["i64", "i64"], "v20, v21 = isplit v10");
    t.finish(&[]);
}

#[test]
fn floats_of_all_kinds() {
    let mut t = Tester::new();
    for &ty in FLOATS {
        for name in ["fadd", "fsub", "fmul", "fdiv", "fcopysign", "fmin", "fmax"] {
            let is_number = move |it: &[u128]| {
                let nan = |x: u128| if ty == "f32" { f32::from_bits(x as u32).is_nan() } else { f64::from_bits(x as u64).is_nan() };
                name == "fcopysign" || !nan(it[0]) && !nan(it[1])
            };
            t.check(&[ty, ty], &[ty], &format!("v20 = {name} v10, v11"), is_number);
        }
        for by in ["0x1.0", "0x1.8", "0x1.0p2", "0x1.0p-3"] {
            t.all(&[ty], &[ty], &format!("v30 = {ty}const {by}\nv20 = fdiv v10, v30"));
        }
        for name in ["fneg", "fabs", "sqrt", "ceil", "floor", "trunc", "nearest"] {
            t.all(&[ty], &[ty], &format!("v20 = {name} v10"));
        }
        for cond in ["ord", "uno", "eq", "ne", "one", "ueq", "lt", "le", "gt", "ge", "ult", "ule", "ugt", "uge"] {
            t.all(&[ty, ty], &["i8"], &format!("v20 = fcmp {cond} v10, v11"));
            t.all(&[ty, ty], &["i8"], &format!("v30 = fcmp {cond} v10, v11\nbrif v30, block1, block2\nblock1:\nv31 = iconst.i8 7\njump block3(v31)\nblock2:\nv32 = iconst.i8 9\njump block3(v32)\nblock3(v20: i8):"));
            t.all(&[ty], &["i8"], &format!("v20 = fcmp {cond} v10, v10"));
        }
        t.all(&[ty, ty, ty], &[ty], "v20 = fma v10, v11, v12");
        t.all(&["i8", ty, ty], &[ty], "v20 = select v10, v11, v12");
        for &word in WORDS {
            t.all(&[word], &[ty], &format!("v20 = fcvt_from_sint.{ty} v10"));
            t.all(&[word], &[ty], &format!("v20 = fcvt_from_uint.{ty} v10"));
            if matches!(word, "i8" | "i16") {
                continue;
            }
            t.all(&[ty], &[word], &format!("v20 = fcvt_to_sint_sat.{word} v10"));
            t.all(&[ty], &[word], &format!("v20 = fcvt_to_uint_sat.{word} v10"));
        }
    }
    t.all(&["f32"], &["f64"], "v20 = fpromote.f64 v10");
    t.all(&["f64"], &["f32"], "v20 = fdemote.f32 v10");
    t.all(&["f64"], &["i64"], "v20 = bitcast.i64 v10");
    t.all(&["i64"], &["f64"], "v20 = bitcast.f64 v10");
    t.all(&["f32"], &["i32"], "v20 = bitcast.i32 v10");
    t.all(&["i32"], &["f32"], "v20 = bitcast.f32 v10");
    t.finish(&[]);
}

#[test]
fn lanes() {
    let mut t = Tester::new();
    for &ty in LANES {
        for name in ["iadd", "isub", "imul", "band", "bor", "bxor", "smin", "smax", "umin", "umax", "uadd_sat", "usub_sat", "sadd_sat", "ssub_sat"] {
            t.all(&[ty, ty], &[ty], &format!("v20 = {name} v10, v11"));
        }
        for cond in ["eq", "ne", "slt", "sge", "sgt", "sle", "ult", "uge", "ugt", "ule"] {
            t.all(&[ty, ty], &[ty], &format!("v20 = icmp {cond} v10, v11"));
        }
        for name in ["bnot", "ineg"] {
            t.all(&[ty], &[ty], &format!("v20 = {name} v10"));
        }
        let (lane, count) = ty.split_once('x').unwrap();
        for index in 0..count.parse().unwrap() {
            t.all(&[ty], &[lane], &format!("v20 = extractlane v10, {index}"));
            t.all(&[ty, lane], &[ty], &format!("v20 = insertlane v10, v11, {index}"));
        }
        t.all(&[lane], &[ty], &format!("v20 = splat.{ty} v10"));
        t.all(&["i8", ty, ty], &[ty], "v20 = select v10, v11, v12");
        t.all(&[ty, ty, ty], &[ty], "v20 = bitselect v10, v11, v12");
        t.all(&[ty], &["i128"], "v20 = bitcast.i128 little v10");
        t.all(&["i128"], &[ty], &format!("v20 = bitcast.{ty} little v10"));
    }
    for &ty in FLOAT_LANES {
        let nan = move |it: &[u128]| {
            it.iter().all(|&x| if ty == "f32x4" { (0..4).all(|i| !f32::from_bits((x >> (32 * i)) as u32).is_nan()) } else { (0..2).all(|i| !f64::from_bits((x >> (64 * i)) as u64).is_nan()) })
        };
        for name in ["fadd", "fsub", "fmul", "fdiv"] {
            t.check(&[ty, ty], &[ty], &format!("v20 = {name} v10, v11"), nan);
        }
        for name in ["fneg", "fabs", "sqrt"] {
            t.all(&[ty], &[ty], &format!("v20 = {name} v10"));
        }
        for cond in ["eq", "ne", "lt", "le", "gt", "ge", "ord", "uno", "ult", "ule", "ugt", "uge"] {
            t.all(&[ty, ty], &[if ty == "f32x4" { "i32x4" } else { "i64x2" }], &format!("v20 = fcmp {cond} v10, v11"));
        }
        t.all(&[ty, ty, ty], &[ty], "v20 = fma v10, v11, v12");
        for name in ["floor", "ceil", "trunc"] {
            t.check(&[ty], &[ty], &format!("v20 = {name} v10"), nan);
        }
    }
    t.all(&["f32x4"], &["i32x4"], "v20 = x86_cvtt2dq.i32x4 v10");
    for it in &t.missing {
        println!("missing: {it}");
    }
    t.finish(&["lanes of this width"]);
}

#[test]
fn types_that_are_only_moved() {
    let mut t = Tester::new();
    for (ty, word) in [("f16", "i16"), ("i8x2", "i16"), ("i8x4", "i32"), ("i16x2", "i32"), ("i8x8", "i64"), ("f32x2", "i64")] {
        let order = if ty == "f16" { "" } else { "little " };
        t.all(&[ty], &[ty], "v20 -> v10");
        t.all(&[ty], &[word], &format!("v20 = bitcast.{word} {order}v10"));
        t.all(&[word], &[ty], &format!("v20 = bitcast.{ty} {order}v10"));
    }
    t.all(&["f128"], &["i8x16"], "v20 = bitcast.i8x16 little v10");
    t.finish(&[]);
}

#[test]
fn atomics() {
    let mut t = Tester::new();
    for &ty in WORDS {
        for name in ["add", "sub", "and", "nand", "or", "xor", "xchg", "umin", "umax", "smin", "smax"] {
            t.all(&[ty, ty], &[ty, ty], &format!("store notrap v10, v1+64\nv31 = iconst.i64 64\nv30 = iadd v1, v31\nv20 = atomic_rmw.{ty} {name} v30, v11\nv21 = load.{ty} notrap v30"));
        }
        t.all(&[ty, ty, ty], &[ty, ty], &format!("store notrap v10, v1+64\nv31 = iconst.i64 64\nv30 = iadd v1, v31\nv20 = atomic_cas v30, v11, v12\nv21 = load.{ty} notrap v30"));
        t.all(&[ty], &[ty], &format!("v31 = iconst.i64 64\nv30 = iadd v1, v31\natomic_store v10, v30\nfence\nv20 = atomic_load.{ty} v30"));
    }
    t.finish(&[]);
}
