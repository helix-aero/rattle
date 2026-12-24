// Copyright 2026 Helix Aero
// SPDX-License-Identifier: Apache-2.0

//! The host's own versions of the few items that the backend takes from crates about MIR and linking.

pub mod base {
    pub mod checked {
        #[inline]
        pub fn to_u32(count: usize) -> u32 {
            assert!(count <= crate::limits::MAX_IDS as usize, "a table is full");
            count as u32
        }
    }
}

pub mod object {
    /// The host numbers its symbols itself, so that names stay out of the backend.
    #[derive(Clone, Copy, PartialEq, Eq, Debug)]
    pub enum Symbol {
        Function(u32),
        Runtime(Runtime),
        /// A place in the code: where the call with this number returns to.
        Site(u32),
        /// A place in the code: where the unwinder enters this pad.
        Pad(u32),
    }

    /// The host has no runtime. A program never names these, but the backend's matches do.
    #[derive(Clone, Copy, PartialEq, Eq, Debug)]
    pub enum Runtime {
        Overflow,
        Panic,
        Copy,
        Fill,
    }

    #[derive(Clone, Copy, PartialEq, Eq, Debug)]
    pub enum Field {
        /// The last four bytes of a call or a jump.
        Near,
        /// A whole `lea` into this register, whose last four bytes are the distance.
        Address(u8),
        /// No bytes at all.
        Mark,
    }

    impl Field {
        #[inline]
        pub fn width(self) -> u32 {
            match self {
                Field::Address(_) => 7,
                Field::Near => 4,
                Field::Mark => 0,
            }
        }
    }

    #[derive(Clone, Copy, Debug)]
    pub struct Relocation<T> {
        pub offset: u32,
        pub field: Field,
        pub target: T,
    }

    impl<T> Relocation<T> {
        pub fn new(offset: u32, field: Field, target: T) -> Self {
            Relocation { offset, field, target }
        }
    }

    #[derive(Clone, Debug)]
    pub struct Code {
        pub bytes: Vec<u8>,
        pub relocations: Vec<Relocation<Symbol>>,
    }

    impl Code {
        pub fn new(bytes: Vec<u8>, relocations: Vec<Relocation<Symbol>>) -> Code {
            Code { bytes, relocations }
        }
    }
}

pub mod mid {
    #[derive(Clone, Copy, PartialEq, Eq)]
    pub enum BinOp {
        Add,
        Sub,
        Mul,
        /// The upper half of the unsigned product.
        MulHigh,
        And,
        Or,
        Xor,
        Shl,
        Shr,
        Sar,
        /// The upper half of the signed product.
        MulHighSigned,
    }
}

pub mod tables {
    /// Where a descriptor holds its code. The host makes no descriptors.
    pub const CODE: i32 = 0;
}

pub mod x64_backend {
    /// Sorts by key, and keeps the first of each.
    pub fn rising<T: Copy>(mut cases: Vec<(u128, T)>) -> Vec<(u128, T)> {
        cases.sort_by_key(|case| case.0);
        cases.dedup_by_key(|case| case.0);
        cases
    }
}

pub trait ResizeWithCopies<T> {
    fn resize_with_copies(&mut self, len: usize, value: T);
}

impl<T: Copy> ResizeWithCopies<T> for Vec<T> {
    #[inline]
    fn resize_with_copies(&mut self, len: usize, value: T) {
        self.resize(len, value);
    }
}
