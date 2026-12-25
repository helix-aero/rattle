// Copyright 2026 Helix Aero
// SPDX-License-Identifier: Apache-2.0

//! Functions that LLVM optimizes and that a program compiled without optimization calls.

#[inline(never)]
pub fn byte(value: f32) -> Option<u8> {
    let value = value.round();
    if value > -1.0 && value < 256.0 { Some(unsafe { value.to_int_unchecked() }) } else { None }
}

#[inline(never)]
pub fn flags(a: f32, b: f32) -> (bool, bool) {
    (a < b && b < 100.0, a > -1.0 && b > -1.0)
}

#[inline(never)]
pub fn long(value: f64) -> Option<i64> {
    if value > -100.0 && value < 100.0 { Some(value as i64) } else { None }
}

#[inline(never)]
pub fn checked(value: f32) -> Result<u8, bool> {
    if value > 0.0 && value < 10.0 { Ok(value as u8) } else { Err(value > 20.0 && value < 30.0) }
}

#[inline(never)]
pub fn inside(value: f32) -> bool {
    value > 0.0 && value < 10.0
}

#[inline(never)]
pub fn count(first: bool, second: Option<u8>, third: (bool, bool)) -> u32 {
    first as u32 + second.map_or(100, u32::from) + ((third.0 as u32) << 10) + ((third.1 as u32) << 11)
}

#[inline(never)]
pub fn through(f: fn(f32) -> Option<u8>, values: &[f32]) -> u32 {
    values.iter().filter_map(|&value| f(value)).map(u32::from).sum()
}
