// Copyright 2026 Helix Aero
// SPDX-License-Identifier: Apache-2.0

//! Rattle's flat code generator, as a Rust library.

#![allow(dead_code, unused, clippy::all)]

mod rust;

pub use rust::{base, mid, object, tables, x64_backend};
include!(concat!(env!("OUT_DIR"), "/flat.rs"));
