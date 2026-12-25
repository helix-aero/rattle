// Copyright 2026 Helix Aero
// SPDX-License-Identifier: Apache-2.0

//! Random programs, with loops of every shape and calls between the two compilers' functions.

mod common;

use common::{link, parse, part_by_cranelift, part_by_rattle, target};
use rattle_clif::{Backend, Convention};
use std::fmt::Write;

const TYPES: &[&str] = &["i8", "i16", "i32", "i64", "i64", "i128", "f32", "f64", "i32x4"];

struct Dice(u64);

impl Dice {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn below(&mut self, limit: usize) -> usize {
        (self.next() % limit as u64) as usize
    }

    fn pick<'a, T: ?Sized>(&mut self, all: &[&'a T]) -> &'a T {
        all[self.below(all.len())]
    }
}

#[derive(Clone, Default)]
struct Signature {
    params: Vec<&'static str>,
    returns: Vec<&'static str>,
}

struct Writer<'a> {
    dice: &'a mut Dice,
    text: String,
    count: usize,
    /// What the block may use.
    known: Vec<(String, &'static str)>,
    slots: Vec<usize>,
    callees: &'a [Signature],
}

fn is_integer(ty: &str) -> bool {
    ty.starts_with('i') && !ty.contains('x')
}

impl Writer<'_> {
    fn name(&mut self) -> String {
        self.count += 1;
        format!("v{}", self.count + 100)
    }

    fn line(&mut self, ty: &'static str, code: String) -> String {
        let name = self.name();
        writeln!(self.text, "    {name} = {code}").unwrap();
        self.known.push((name.clone(), ty));
        name
    }

    /// An address, which differs between the two.
    fn hidden(&mut self, code: String) -> String {
        let name = self.name();
        writeln!(self.text, "    {name} = {code}").unwrap();
        name
    }

    fn any(&mut self, ty: &'static str) -> String {
        let matching: Vec<&String> = self.known.iter().filter(|it| it.1 == ty).map(|it| &it.0).collect();
        if !matching.is_empty() && self.dice.below(8) > 0 {
            let recent = matching.len().min(6);
            let from = if self.dice.below(3) > 0 { matching.len() - recent } else { 0 };
            return matching[from + self.dice.below(matching.len() - from)].clone();
        }
        let number = match self.dice.below(3) {
            0 => self.dice.next() as i64,
            1 => self.dice.below(70) as i64,
            _ => -(self.dice.below(70) as i64),
        };
        match ty {
            "i128" => {
                let low = self.any("i64");
                let high = self.any("i64");
                self.line(ty, format!("iconcat {low}, {high}"))
            }
            "f32" | "f64" => {
                let word = self.any("i32");
                self.line(ty, format!("fcvt_from_sint.{ty} {word}"))
            }
            "i32x4" => {
                let word = self.any("i32");
                self.line(ty, format!("splat.i32x4 {word}"))
            }
            _ => {
                let bits: u32 = ty[1..].parse().unwrap();
                let number = if bits == 64 { number } else { number << (64 - bits) >> (64 - bits) };
                self.line(ty, format!("iconst.{ty} {number}"))
            }
        }
    }

    fn step(&mut self) {
        let ty = TYPES[self.dice.below(TYPES.len())];
        match self.dice.below(16) {
            0..=5 => {
                let (a, b) = (self.any(ty), self.any(ty));
                let name = if is_integer(ty) {
                    self.dice.pick(&["iadd", "isub", "imul", "band", "bor", "bxor", "ishl", "ushr", "sshr", "rotl", "rotr", "udiv", "srem", "iadd", "isub"])
                } else if ty.contains('x') {
                    self.dice.pick(&["iadd", "isub", "imul", "band", "bxor", "umax"])
                } else {
                    self.dice.pick(&["fadd", "fsub", "fmul", "fdiv"])
                };
                if name == "udiv" || name == "srem" {
                    if ty == "i128" {
                        return;
                    }
                    let mask = self.line(ty, format!("iconst.{ty} 63"));
                    let one = self.line(ty, format!("iconst.{ty} 1"));
                    let small = self.line(ty, format!("band {b}, {mask}"));
                    let by = self.line(ty, format!("bor {small}, {one}"));
                    self.line(ty, format!("{name} {a}, {by}"));
                } else {
                    self.line(ty, format!("{name} {a}, {b}"));
                }
            }
            6 if is_integer(ty) => {
                let to = self.dice.pick(&["i8", "i16", "i32", "i64", "i128"]);
                let (from_bits, to_bits): (u32, u32) = (ty[1..].parse().unwrap(), to[1..].parse().unwrap());
                let a = self.any(ty);
                if from_bits < to_bits {
                    let name = self.dice.pick(&["uextend", "sextend"]);
                    self.line(to, format!("{name}.{to} {a}"));
                } else if from_bits > to_bits {
                    self.line(to, format!("ireduce.{to} {a}"));
                }
            }
            7 | 8 if !ty.contains('x') => {
                let (a, b) = (self.any(ty), self.any(ty));
                let flag = if is_integer(ty) {
                    let cond = self.dice.pick(&["eq", "ne", "slt", "sge", "ult", "ugt"]);
                    self.line("i8", format!("icmp {cond} {a}, {b}"))
                } else {
                    let cond = self.dice.pick(&["eq", "ne", "lt", "ge", "uno", "ord"]);
                    self.line("i8", format!("fcmp {cond} {a}, {b}"))
                };
                let other = TYPES[self.dice.below(TYPES.len())];
                if !other.contains('x') && self.dice.below(2) == 0 {
                    let (a, b) = (self.any(other), self.any(other));
                    self.line(other, format!("select {flag}, {a}, {b}"));
                }
            }
            9..=11 if !self.slots.is_empty() => {
                let slot = self.dice.below(self.slots.len());
                let size = match ty {
                    "i8" => 1,
                    "i16" => 2,
                    "i32" | "f32" => 4,
                    "i128" | "i32x4" => 16,
                    _ => 8,
                };
                let room = self.slots[slot];
                if room < size {
                    return;
                }
                let offset = self.dice.below(room - size + 1);
                let place = self.hidden(format!("stack_addr.i64 ss{slot}"));
                let place = if self.dice.below(3) == 0 && room > size + 8 {
                    let index = self.any("i64");
                    let mask = self.line("i64", "iconst.i64 7".into());
                    let index = self.line("i64", format!("band {index}, {mask}"));
                    let sum = self.hidden(format!("iadd {place}, {index}"));
                    (sum, offset.min(room - size - 8))
                } else {
                    (place.clone(), offset)
                };
                if self.dice.below(2) == 0 {
                    let value = self.any(ty);
                    if ty.starts_with('f') {
                        let zero = self.line(ty, format!("{ty}const 0.0"));
                        let flag = self.line("i8", format!("fcmp eq {value}, {value}"));
                        let value = self.line(ty, format!("select {flag}, {value}, {zero}"));
                        writeln!(self.text, "    store notrap {value}, {}+{}", place.0, place.1).unwrap();
                        return;
                    }
                    writeln!(self.text, "    store notrap {value}, {}+{}", place.0, place.1).unwrap();
                } else if !ty.starts_with('f') {
                    self.line(ty, format!("load.{ty} notrap {}+{}", place.0, place.1));
                }
            }
            12 | 13 if !self.callees.is_empty() => {
                let which = self.dice.below(self.callees.len());
                self.call(which);
            }
            14 if is_integer(ty) && ty != "i128" => {
                let (a, b) = (self.any(ty), self.any(ty));
                let (sum, flag) = (self.name(), self.name());
                let name = self.dice.pick(&["uadd_overflow", "ssub_overflow", "umul_overflow", "smul_overflow"]);
                writeln!(self.text, "    {sum}, {flag} = {name} {a}, {b}").unwrap();
                self.known.push((sum, ty));
                self.known.push((flag, "i8"));
            }
            15 if is_integer(ty) => {
                let a = self.any(ty);
                let name = self.dice.pick(&["clz", "ctz", "popcnt", "bnot", "ineg"]);
                self.line(ty, format!("{name} {a}"));
            }
            _ => {}
        }
    }

    fn call(&mut self, which: usize) {
        let callee = self.callees[which].clone();
        let args: Vec<String> = callee.params.iter().map(|&ty| self.any(ty)).collect();
        let results: Vec<(String, &'static str)> = callee.returns.iter().map(|&ty| (self.name(), ty)).collect();
        let names: Vec<&str> = results.iter().map(|it| &it.0[..]).collect();
        let left = if names.is_empty() { String::new() } else { format!("{} = ", names.join(", ")) };
        let args = args.join(", ");
        if self.dice.below(4) == 0 {
            let pointer = self.name();
            writeln!(self.text, "    {pointer} = func_addr.i64 fn{which}").unwrap();
            writeln!(self.text, "    {left}call_indirect sig{which}, {pointer}({args})").unwrap();
        } else {
            writeln!(self.text, "    {left}call fn{which}({args})").unwrap();
        }
        self.known.extend(results);
    }

    fn arguments(&mut self, params: &[&'static str], fuel: &str) -> String {
        let mut all = vec![fuel.to_string()];
        all.extend(params.iter().map(|&ty| self.any(ty)));
        all.join(", ")
    }
}

fn header(signature: &Signature) -> String {
    let mut text = format!("({})", signature.params.join(", "));
    if !signature.returns.is_empty() {
        write!(text, " -> {}", signature.returns.join(", ")).unwrap();
    }
    text + " system_v"
}

fn function(dice: &mut Dice, number: usize, signature: &Signature, callees: &[Signature], first_callee: usize) -> String {
    let blocks = 2 + dice.below(9);
    let params: Vec<Vec<&'static str>> = (0..blocks)
        .map(|_| (0..dice.below(5)).map(|_| TYPES[dice.below(TYPES.len())]).collect())
        .collect();
    let slots: Vec<usize> = (0..dice.below(4)).map(|_| [4, 8, 16, 24, 40, 200][dice.below(6)]).collect();
    let mut w = Writer { dice, text: String::new(), count: 0, known: Vec::new(), slots, callees };
    writeln!(w.text, "function %f{number}{} {{", header(signature)).unwrap();
    for index in 0..w.slots.len() {
        let align = [1, 8, 16, 64][w.dice.below(4)];
        writeln!(w.text, "    ss{index} = explicit_slot {}, align = {align}", w.slots[index]).unwrap();
    }
    for (index, callee) in callees.iter().enumerate() {
        writeln!(w.text, "    sig{index} = {}", header(callee)).unwrap();
        writeln!(w.text, "    fn{index} = colocated %f{} sig{index}", first_callee + index).unwrap();
    }

    let mut entry = Vec::new();
    for &ty in &signature.params {
        let name = w.name();
        entry.push(format!("{name}: {ty}"));
        w.known.push((name, ty));
    }
    writeln!(w.text, "block0({}):", entry.join(", ")).unwrap();
    for index in 0..w.slots.len() {
        let zero = w.name();
        writeln!(w.text, "    {zero} = iconst.i32 {}", index + 5).unwrap();
        let place = w.name();
        writeln!(w.text, "    {place} = stack_addr.i64 ss{index}").unwrap();
        for at in (0..w.slots[index]).step_by(4) {
            writeln!(w.text, "    store notrap {zero}, {place}+{at}").unwrap();
        }
    }
    for _ in 0..w.dice.below(6) {
        w.step();
    }
    let fuel = w.name();
    let amount = 1 + w.dice.below(40);
    writeln!(w.text, "    {fuel} = iconst.i64 {amount}").unwrap();
    let args = w.arguments(&params[0], &fuel);
    writeln!(w.text, "    jump block1({args})").unwrap();

    let everywhere = w.known.clone();
    for (index, types) in params.iter().enumerate() {
        w.known = everywhere.clone();
        let fuel = w.name();
        let mut list = vec![format!("{fuel}: i64")];
        for &ty in types {
            let name = w.name();
            list.push(format!("{name}: {ty}"));
            w.known.push((name, ty));
        }
        let cold = if w.dice.below(8) == 0 { " cold" } else { "" };
        writeln!(w.text, "block{}({}){cold}:", index + 1, list.join(", ")).unwrap();
        for _ in 0..w.dice.below(9) {
            w.step();
        }
        let (one, rest, body) = (w.name(), w.name(), 100 + index);
        writeln!(w.text, "    {one} = iconst.i64 1\n    {rest} = isub {fuel}, {one}").unwrap();
        writeln!(w.text, "    brif {rest}, block{body}, block{}", 200 + index).unwrap();
        writeln!(w.text, "block{}:", 200 + index).unwrap();
        let known = w.known.clone();
        finish(&mut w, signature);
        w.known = known;
        writeln!(w.text, "block{body}:").unwrap();
        let count = [1, 2, 2, 2, 3, 5][w.dice.below(6)];
        let targets: Vec<String> = (0..count)
            .map(|_| {
                let to = w.dice.below(blocks);
                let args = w.arguments(&params[to].clone(), &rest);
                format!("block{}({args})", to + 1)
            })
            .collect();
        match count {
            1 => writeln!(w.text, "    jump {}", targets[0]),
            2 => {
                let ty = w.dice.pick(&["i8", "i16", "i32", "i64", "i128"]);
                let test = w.any(ty);
                writeln!(w.text, "    brif {test}, {}, {}", targets[0], targets[1])
            }
            _ => {
                let test = w.any("i32");
                let mask = w.name();
                let index = w.name();
                writeln!(w.text, "    {mask} = iconst.i32 7\n    {index} = band {test}, {mask}").unwrap();
                writeln!(w.text, "    br_table {index}, {}, [{}]", targets[0], targets[1..].join(", "))
            }
        }
        .unwrap();
    }
    w.text += "}\n";
    w.text
}

fn finish(w: &mut Writer, signature: &Signature) {
    let results: Vec<String> = signature.returns.iter().map(|&ty| w.any(ty)).collect();
    writeln!(w.text, "    return {}", results.join(", ")).unwrap();
}

fn signature(dice: &mut Dice) -> Signature {
    let params = (0..dice.below(12)).map(|_| TYPES[dice.below(TYPES.len())]).collect();
    const RETURNS: &[&[&str]] = &[&[], &["i8"], &["i32"], &["i64"], &["f64"], &["f32"], &["i64", "i64"], &["i64", "f64"], &["i128"], &["i32x4"], &["i16", "f32"]];
    Signature { params, returns: dice.pick(RETURNS).to_vec() }
}

/// Takes arguments from the first array, and leaves the results in the second one.
fn main_function(signature: &Signature) -> String {
    let mut text = format!("function %f0(i64, i64) system_v {{\n    sig0 = {}\n    fn0 = colocated %f1 sig0\nblock0(v0: i64, v1: i64):\n", header(signature));
    let mut args = Vec::new();
    for (index, ty) in signature.params.iter().enumerate() {
        writeln!(text, "    v{} = load.{ty} notrap v0+{}", 10 + index, 16 * index).unwrap();
        args.push(format!("v{}", 10 + index));
    }
    let results: Vec<String> = (0..signature.returns.len()).map(|it| format!("v{}", 50 + it)).collect();
    let left = if results.is_empty() { String::new() } else { results.join(", ") + " = " };
    writeln!(text, "    {left}call fn0({})", args.join(", ")).unwrap();
    for (index, (name, ty)) in results.iter().zip(&signature.returns).enumerate() {
        let mut value = name.clone();
        if ty.starts_with('f') {
            writeln!(text, "    v{} = {ty}const 0.0\n    v{} = fcmp eq {name}, {name}", 60 + index, 70 + index).unwrap();
            writeln!(text, "    v{} = select v{}, {name}, v{}", 80 + index, 70 + index, 60 + index).unwrap();
            value = format!("v{}", 80 + index);
        }
        writeln!(text, "    store notrap {value}, v1+{}", 16 * index).unwrap();
    }
    text + "    return\n}\n"
}

fn program(seed: u64) -> (String, Signature) {
    let mut dice = Dice(seed);
    let count = 1 + dice.below(4);
    let signatures: Vec<Signature> = (0..count).map(|_| signature(&mut dice)).collect();
    let mut text = main_function(&signatures[0]);
    for index in 0..count {
        text += &function(&mut dice, index + 1, &signatures[index], &signatures[index + 1..], index + 2);
    }
    (text, signatures[0].clone())
}

fn check(isa: &cranelift_codegen::isa::OwnedTargetIsa, backend: &mut Backend, seed: u64) -> Option<String> {
    let (text, signature) = program(seed);
    let functions = parse(&text);
    for func in &functions {
        cranelift_codegen::verify_function(func, &**isa).unwrap_or_else(|e| panic!("{e}\n{func}"));
    }
    let theirs: Vec<_> = functions.iter().map(|it| part_by_cranelift(isa, it)).collect();
    let mut ours = Vec::new();
    for func in &functions {
        match part_by_rattle(backend, func) {
            Ok(it) => ours.push(it),
            Err(why) => panic!("seed {seed}: {why}\n{func}"),
        }
    }
    if let Ok(folder) = std::env::var("RATTLE_DUMP") {
        for (index, part) in ours.iter().enumerate() {
            std::fs::write(format!("{folder}/f{index}.bin"), &part.0).unwrap();
        }
    }
    let mut dice = Dice(!seed);
    let inputs: Vec<Vec<u128>> = (0..4)
        .map(|round| {
            signature.params.iter().map(|ty| {
                let small = dice.below(100) as u128;
                match *ty {
                    "f32" => (small as f32 / 4.0).to_bits() as u128,
                    "f64" => (small as f64 / 4.0).to_bits() as u128,
                    _ if round == 0 => small,
                    _ => (dice.next() as u128) << 64 | dice.next() as u128,
                }
            }).collect()
        })
        .collect();
    let model = link(theirs.clone());
    let mixes = [u32::MAX, 0x5555_5555, 0xAAAA_AAAA];
    for mix in mixes {
        let parts = (0..functions.len()).map(|it| if mix >> it & 1 == 1 { ours[it].clone() } else { theirs[it].clone() });
        let page = link(parts.collect());
        for input in &inputs {
            let (mut expected, mut mine) = ([0u128; 16], [0u128; 16]);
            model.run(input, &mut expected);
            page.run(input, &mut mine);
            if mine != expected {
                return Some(format!("seed {seed} mix {mix:x}\n{text}\ninput {input:x?}\nexpected {expected:x?}\ngot      {mine:x?}"));
            }
        }
    }
    None
}

#[test]
fn random_programs_agree() {
    let isa = target();
    let mut backend = Backend::new(Convention::SystemV);
    let read = |name: &str, or: u64| std::env::var(name).ok().map_or(or, |it| it.parse().unwrap());
    let (start, count) = (read("RATTLE_SEED", 0), read("RATTLE_CASES", 2000));
    let mut wrong = Vec::new();
    for seed in start..start + count {
        if std::env::var("RATTLE_TRACE").is_ok() {
            eprintln!("{seed}");
        }
        if let Some(what) = check(&isa, &mut backend, seed) {
            wrong.push((what.len(), what));
        }
    }
    let failures = wrong.len();
    if let Some((_, what)) = wrong.into_iter().min() {
        panic!("{failures} of {count} differ. The shortest:\n{what}");
    }
    println!("{count} programs agree");
}
