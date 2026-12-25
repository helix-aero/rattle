// Copyright 2026 Helix Aero
// SPDX-License-Identifier: Apache-2.0

use std::collections::*;
use std::fmt::Write;
use std::sync::{mpsc::channel, *};
#[inline(never)]
fn many(
    a: i32,
    b: f64,
    c: u8,
    d: f32,
    e: i64,
    f: f64,
    g: u16,
    h: i128,
    i: &str,
    j: bool,
) -> (i128, f64) {
    (
        a as i128 + c as i128 + e as i128 + g as i128 + h + i.len() as i128 + j as i128,
        b + d as f64 + f,
    )
}
#[inline(never)]
fn big(n: usize) -> u64 {
    let mut a = [0u64; 5000];
    for i in 0..5000 {
        a[i] = (i * n) as u64;
    }
    std::hint::black_box(&mut a);
    a.iter().sum()
}
#[inline(never)]
fn mid(n: usize) -> u64 {
    let mut a = [0u64; 700];
    a[n] = 3;
    std::hint::black_box(&mut a);
    a.iter().sum()
}
#[derive(Clone, Copy, Debug, PartialEq)]
struct Pair(f64, f64);
#[derive(Clone, Debug)]
struct Big {
    a: [u32; 9],
    s: String,
}
#[inline(never)]
fn pair(p: Pair) -> Pair {
    Pair(p.1, p.0)
}
#[inline(never)]
fn bigs(mut b: Big, k: u32) -> Big {
    b.a[3] += k;
    b.s.push('x');
    b
}
extern "C" fn cb(a: i32, b: f64, c: i32, d: f64, e: i32, f: f64) -> f64 {
    a as f64 + b * 2. + c as f64 * 3. + d * 4. + e as f64 * 5. + f * 6.
}
#[repr(C)]
#[derive(Clone, Copy)]
struct S16(u64, u64);
#[repr(C)]
#[derive(Clone, Copy)]
struct S8(u32, f32);
#[repr(C)]
#[derive(Clone, Copy)]
struct S3([u8; 3]);
extern "C" fn st(a: S16, b: S8, c: S3) -> S16 {
    S16(a.0 + b.0 as u64 + c.0[1] as u64, a.1 + b.1 as u64)
}
extern "system" fn s8(b: S8) -> S8 {
    S8(b.0 + 1, b.1 * 2.)
}
struct D<'a>(&'a RefC, u32);
type RefC = std::cell::RefCell<Vec<u32>>;
impl Drop for D<'_> {
    fn drop(&mut self) {
        self.0.borrow_mut().push(self.1)
    }
}
#[inline(never)]
fn deep(log: &RefC, n: u32) {
    let _d = D(log, n);
    if n == 0 {
        panic!("bottom")
    }
    deep(log, n - 1);
}
#[inline(never)]
fn cat(n: i32) -> Result<i32, String> {
    std::panic::catch_unwind(|| {
        let v: Vec<i32> = vec![1, 2, 3];
        v[n as usize]
    })
    .map_err(|e| e.downcast_ref::<String>().cloned().unwrap_or_default())
}
extern "C" fn cmp(a: *const i32, b: *const i32) -> i32 {
    unsafe { (*a).cmp(&*b) as i32 }
}
unsafe extern "C" {
    fn qsort(p: *mut i32, n: usize, s: usize, f: extern "C" fn(*const i32, *const i32) -> i32);
    fn snprintf(b: *mut u8, n: usize, f: *const u8, ...) -> i32;
    fn pow(a: f64, b: f64) -> f64;
}
fn main() {
    std::panic::set_hook(Box::new(|i| {
        println!("hook {}", i.location().unwrap().line())
    }));
    println!(
        "{:?}",
        many(1, 2.5, 3, 4.5, 5, 6.5, 7, 1i128 << 90, "héé", true)
    );
    println!("{} {}", big(3), mid(7));
    println!("{:?}", pair(Pair(1., 2.)));
    println!(
        "{:?}",
        bigs(
            Big {
                a: [1; 9],
                s: "s".into()
            },
            4
        )
    );
    let f: extern "C" fn(i32, f64, i32, f64, i32, f64) -> f64 = std::hint::black_box(cb);
    println!("{}", f(1, 2., 3, 4., 5, 6.));
    let r = std::hint::black_box(st as extern "C" fn(S16, S8, S3) -> S16)(
        S16(10, 20),
        S8(3, 4.),
        S3([1, 2, 3]),
    );
    println!("{} {}", r.0, r.1);
    let r = std::hint::black_box(s8 as extern "system" fn(S8) -> S8)(S8(1, 1.5));
    println!("{} {}", r.0, r.1);
    let log = RefC::default();
    println!(
        "{}",
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| deep(&log, 5))).is_err()
    );
    println!("{:?}", log.borrow());
    println!("{:?} {:?}", cat(1), cat(9));
    let mut v = [5, 3, 9, -1, 4];
    unsafe {
        qsort(v.as_mut_ptr(), 5, 4, cmp);
    }
    println!("{v:?}");
    let mut b = [0u8; 64];
    let n = unsafe {
        snprintf(
            b.as_mut_ptr(),
            64,
            c"%d %.3f %s %g".as_ptr() as _,
            42i32,
            2.5f64,
            c"txt".as_ptr(),
            1e10f64,
        )
    };
    println!("{}", std::str::from_utf8(&b[..n as usize]).unwrap());
    println!("{}", unsafe { pow(2., 0.5) });
    let mut m = BTreeMap::new();
    for i in 0..2000u64 {
        m.insert(i.wrapping_mul(2654435761) % 5003, i);
    }
    println!("{} {:?}", m.len(), m.iter().nth(77));
    let h: HashSet<String> = (0..500).map(|i| format!("{i:x}")).collect();
    println!("{}", h.len());
    let (tx, rx) = channel();
    let c = Arc::new((Mutex::new(0u64), Condvar::new()));
    let t: Vec<_> = (0..8)
        .map(|i| {
            let tx = tx.clone();
            let c = c.clone();
            std::thread::spawn(move || {
                for k in 0..1000 {
                    *c.0.lock().unwrap() += k * i;
                }
                c.1.notify_all();
                tx.send(i).unwrap();
                if i == 3 {
                    panic!("t")
                }
                i * 2
            })
        })
        .collect();
    drop(tx);
    let mut got: Vec<_> = rx.iter().collect();
    got.sort();
    println!(
        "{got:?} {:?}",
        t.into_iter().map(|t| t.join().ok()).collect::<Vec<_>>()
    );
    println!("{}", *c.0.lock().unwrap());
    let mut s = String::new();
    for i in 0..20 {
        write!(s, "{:>8.3e}|", (i as f64).exp() / 3.).unwrap();
    }
    println!("{s}");
    let mut d: Vec<f64> = (0..50).map(|i| ((i * 37 % 50) as f64).sin()).collect();
    d.sort_by(|a, b| a.total_cmp(b));
    println!("{:?}", &d[..4]);
    let p = std::env::temp_dir().join("rattle_q.txt");
    std::fs::write(&p, "abc\ndef").unwrap();
    println!(
        "{:?}",
        std::fs::read_to_string(&p)
            .unwrap()
            .lines()
            .rev()
            .collect::<Vec<_>>()
    );
    std::fs::remove_file(&p).unwrap();
    println!(
        "{:?} {:?} {}",
        "12x".parse::<i32>(),
        "3.25".parse::<f64>(),
        i128::MAX / 7
    );
    println!("{:?}", (1u128 << 100).checked_mul(1 << 27));
    println!("{}", 1e300f64 as i64 as f32);
    println!("{}", u64::MAX as f64);
    let bt = std::backtrace::Backtrace::force_capture().to_string();
    println!("frames {}", bt.lines().count() > 6);
    let _ = std::io::Write::flush(&mut std::io::stdout());
    std::process::exit(if log.borrow().len() == 6 { 7 } else { 1 });
}
