// Copyright 2026 Helix Aero
// SPDX-License-Identifier: Apache-2.0

use std::arch::asm;
#[inline(never)]
fn six(x: f64) -> f64 {
    let mut y = x;
    unsafe {
        asm!("movsd xmm7, {0}", "addsd xmm7, xmm7", "movsd {0}, xmm7", "mov rsi, 5", "mov rdi, 6", inout(xmm_reg) y, out("xmm7") _, out("rsi") _, out("rdi") _)
    }
    y
}
struct D;
impl Drop for D {
    fn drop(&mut self) {
        println!("dropped")
    }
}
#[inline(never)]
fn with(n: u64) -> u64 {
    let _d = D;
    let r: u64;
    unsafe { asm!("lea {0}, [{1} + {1} * 4]", out(reg) r, in(reg) n) }
    if r > 20 {
        panic!("big")
    }
    r
}
fn main() {
    let k = [1.5, 2.5, 3.5, 4.5, 5.5];
    let mut s = 0.;
    for i in 0..5 {
        s += k[i] * six(k[i]) + i as f64;
    }
    println!("{s}");
    println!("{}", with(3));
    println!("{}", std::panic::catch_unwind(|| with(9)).is_err());
    println!("{:?}", is_x86_feature_detected!("avx2"));
}
