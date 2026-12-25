// Copyright 2026 Helix Aero
// SPDX-License-Identifier: Apache-2.0

//! Says which of the given files of Cranelift's IR Rattle compiles, and writes one's code if it is
//! alone.

use rattle_clif::{Backend, Convention, compile};

fn main() {
    let files: Vec<String> = std::env::args().skip(1).collect();
    let mut backend = Backend::new(Convention::SystemV);
    for file in &files {
        let text = std::fs::read_to_string(file).unwrap();
        for func in cranelift_reader::parse_functions(&text).unwrap() {
            match compile(&mut backend, &func) {
                Ok(done) => {
                    println!("{} bytes  {file}", done.bytes.len());
                    if files.len() == 1 {
                        std::fs::write("code.bin", &done.bytes).unwrap();
                        println!("{:?}\n{:?}", done.sites, done.relocations);
                    }
                }
                Err(why) => println!("{why}  {file}"),
            }
        }
    }
}
