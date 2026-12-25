// Copyright 2026 Helix Aero
// SPDX-License-Identifier: Apache-2.0

//! Panics through cleanup, in a module that declares the functions of the Windows heap too.

#[cfg(windows)]
#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetProcessHeap() -> isize;
    fn HeapAlloc(heap: isize, flags: u32, bytes: usize) -> *mut u8;
    fn HeapFree(heap: isize, flags: u32, block: *mut u8) -> i32;
}

struct Block(*mut u8);

impl Block {
    #[cfg(windows)]
    fn new() -> Block {
        Block(unsafe { HeapAlloc(GetProcessHeap(), 0, 64) })
    }

    #[cfg(not(windows))]
    fn new() -> Block {
        Block(Box::into_raw(Box::new([0u8; 64])).cast())
    }
}

impl Drop for Block {
    fn drop(&mut self) {
        println!("free {}", !self.0.is_null());
        #[cfg(windows)]
        unsafe {
            HeapFree(GetProcessHeap(), 0, self.0);
        }
        #[cfg(not(windows))]
        drop(unsafe { Box::from_raw(self.0.cast::<[u8; 64]>()) });
    }
}

fn deep(depth: usize) -> usize {
    let block = Block::new();
    if depth == 0 {
        std::panic::panic_any(format!("deep {}", !block.0.is_null()));
    }
    deep(depth - 1) + 1
}

fn main() {
    std::panic::set_hook(Box::new(|_| {}));
    for depth in 0..5 {
        let payload = std::panic::catch_unwind(|| deep(depth)).unwrap_err();
        println!("{depth} {}", payload.downcast_ref::<String>().unwrap());
    }
    let mut caught = 0;
    for _ in 0..2000 {
        caught += usize::from(
            std::panic::catch_unwind(|| std::panic::resume_unwind(Box::new(1))).is_err(),
        );
    }
    println!("{caught}");
}
