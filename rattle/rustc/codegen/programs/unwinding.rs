// Copyright 2026 Helix Aero
// SPDX-License-Identifier: Apache-2.0

use std::panic::{self, catch_unwind, resume_unwind, AssertUnwindSafe};
struct Loud(&'static str);
impl Drop for Loud {
    fn drop(&mut self) {
        println!("drop {} {}", self.0, std::thread::panicking());
    }
}
struct Nested(u32);
impl Drop for Nested {
    fn drop(&mut self) {
        let n = self.0;
        let inner = catch_unwind(|| {
            let _a = Loud("inner");
            if n > 0 {
                let _deeper = Nested(n - 1);
                panic!("inner {n}")
            }
        });
        println!("nested {n} {}", inner.is_err());
    }
}
struct Bad;
impl Drop for Bad {
    fn drop(&mut self) {
        println!("bad");
        panic!("from drop")
    }
}
#[repr(align(64))]
struct Wide([u8; 200]);
extern "C-unwind" fn allowed(n: i32) {
    let _l = Loud("allowed");
    if n == 1 {
        panic!("in C-unwind")
    }
}
fn many() -> Result<(), Box<dyn std::any::Any + Send>> {
    let _a = Loud("a");
    let w = Wide([7; 200]);
    let _b = Loud("b");
    let r = catch_unwind(AssertUnwindSafe(|| {
        let _c = Loud("c");
        let s: u32 = w.0.iter().map(|&x| x as u32).sum();
        assert_eq!(s, 1);
    }));
    println!("aligned {}", (&w as *const Wide as usize) % 64);
    if let Err(e) = r {
        let _d = Loud("d");
        resume_unwind(e)
    }
    Ok(())
}
fn main() {
    panic::set_hook(Box::new(|i| println!("hook {}", i.location().is_some())));
    let r = catch_unwind(many);
    println!("{:?}", r.unwrap_err().downcast_ref::<String>());
    let r = catch_unwind(|| {
        let _n = Nested(3);
        let _x = Loud("x");
        panic!("outer")
    });
    println!("{:?}", r.unwrap_err().downcast_ref::<&str>());
    println!("{}", catch_unwind(|| allowed(1)).is_err());
    let r = catch_unwind(|| {
        let v: Vec<Loud> = vec![Loud("1"), Loud("2")];
        let mut it = v.into_iter();
        let _f = it.next();
        let o: Option<u8> = None;
        o.expect("none")
    });
    println!("{}", r.is_err());
    let r = catch_unwind(|| {
        let _b = Bad;
        let _l = Loud("after bad");
    });
    println!("{:?}", r.unwrap_err().downcast_ref::<&str>());
    let t: Vec<_> = (0..8)
        .map(|i| {
            std::thread::spawn(move || {
                for k in 0..200 {
                    let _ = catch_unwind(|| {
                        let b = Box::new([k; 40]);
                        if b[3] == k {
                            resume_unwind(Box::new(b))
                        }
                    });
                }
                if i % 2 == 0 {
                    resume_unwind(Box::new(i))
                }
                i
            })
        })
        .collect();
    for h in t {
        println!("{:?}", h.join().map_err(|e| *e.downcast::<i32>().unwrap()));
    }
    let m = std::sync::Mutex::new(1);
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let _g = m.lock().unwrap();
        panic!("poison")
    }));
    println!("{}", m.is_poisoned());
}
