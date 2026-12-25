// Copyright 2026 Helix Aero
// SPDX-License-Identifier: Apache-2.0

//! Calls in both directions between this program and a crate that LLVM optimized.

use optimized::{byte, checked, count, flags, inside, long, through};

fn half(value: f32) -> Option<u8> {
    if value > 1.0 && value < 9.0 { byte(value / 2.0) } else { None }
}

fn main() {
    let indirect: fn(f32) -> Option<u8> = byte;
    for value in [-300.0f32, -1.0, -0.4, 0.0, 5.0, 25.0, 199.6, 255.0, 256.0, 1e9, f32::NAN] {
        match byte(value) {
            Some(it) => println!("byte {it}"),
            None => println!("no byte"),
        }
        println!("{:?} {:?}", indirect(value), half(value));
        println!("{:?} {:?}", flags(value, 7.0), flags(7.0, value));
        println!("{:?} {:?} {}", long(value.into()), checked(value), inside(value));
        println!("{}", count(inside(value), byte(value), flags(value, 7.0)));
        let (a, b) = flags(value, 50.0);
        println!("{} {}", a as u32 + b as u32, a == b);
    }
    println!("{}", through(half, &[0.0, 2.0, 4.0, 8.0, 10.0]));
}
