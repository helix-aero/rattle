// Copyright 2026 Helix Aero
// SPDX-License-Identifier: Apache-2.0

//! The places where the host changes a file of the backend. With `overlay/`, they are all of the
//! difference from the files that Rattle's proofs are about.

pub struct Edit {
    /// Under the backend's `src`.
    pub file: &'static str,
    /// It has to occur once.
    pub old: &'static str,
    pub new: &'static str,
}

/// Constants that depend on the convention here, wherever they are used.
pub const RENAMES: &[(&str, &str)] = &[
    ("XMM14", "crate::convention::first_scratch()"),
    ("XMM15", "crate::convention::second_scratch()"),
];

pub const EDITS: &[Edit] = &[
    Edit {
        file: "allocate.rt",
        old: "    let lost = if is_float { FLOATS } else { LOST_WORDS };\n",
        new: "    let lost = crate::convention::overwritten(is_float);\n",
    },
    Edit {
        file: "sweep.rt",
        old: "            Kind::Call => {
                crossing::by_variables(self);\n",
        new: "            Kind::Call => {
                self.stack_slots = self.stack_slots.max(crate::convention::shadow_words());
                crossing::by_variables(self);\n",
    },
    // A jump in place of a last call would hide the caller from a backtrace and its pads from the
    // unwinder.
    Edit {
        file: "allocate.rt",
        old: "is_last(b, position) && b.ops.item(position).x == 0",
        new: "false",
    },
    Edit {
        file: "emit.rt",
        old: "    pub frame: Frame,\n",
        new: "    pub frame: Frame,\n    pub landing: &'a mut landing::Landing,\n",
    },
    Edit {
        file: "emit.rt",
        old: "mod floats;\n",
        new: "mod floats;\npub mod landing;\n",
    },
    Edit {
        file: "emit.rt",
        old: "        if is_silent(*op, life(self, position).end) {\n",
        new: "        if op.kind == Kind::Incoming && op.x == landing::UNWOUND && walk.is_reached {
            self.landing.meet();
            return walk;
        }
        if is_silent(*op, life(self, position).end) {\n",
    },
    Edit {
        file: "emit.rt",
        old: "        let call = self.catch_up(*op, walk.call);\n",
        new: "        let call = self.catch_up(*op, walk.call);
        if self.landing.is_pending() && op.kind != Kind::Incoming {
            let is_reached = landing::leave(self, *op, walk.call);
            if op.kind != Kind::Label {
                return walking(is_reached, 0);
            }
        }\n",
    },
    Edit {
        file: "emit.rt",
        old: "        if walk.is_reached || self.out.is_empty() {
            control::trap(self.out);
        }\n",
        new: "        if walk.is_reached || self.out.is_empty() {
            control::trap(self.out);
        }
        landing::write_pads(self);\n",
    },
    Edit {
        file: "emit/moves.rt",
        old: "fn reload<level l>(",
        new: "pub fn reload<level l>(",
    },
    // The System V convention passes whole vectors in registers, and Rattle's own only floats.
    Edit {
        file: "emit/moves.rt",
        old: "            fetch(out, to, from);\n",
        new: "            if to >= XMM0 && let Place::Slot(_) = from {
                vectors::fetch(out, to, from);
            } else {
                fetch(out, to, from);
            }\n",
    },
    Edit {
        file: "encode.rt",
        old: "    pub fn is_used(&self, label: Label) -> bool",
        new: "    /// Records where the code is now, and adds none.
    pub fn mark(&mut self, target: Symbol) {
        let start = self.here();
        self.references.push(Reference { start, field: Field::Mark, target });
    }

    /// Does nothing, in one byte.
    pub fn pass(&mut self) {
        self.byte(0x90);
    }

    pub fn length(&self) -> u32 {
        self.bytes.len() as u32
    }

    /// Lets a jump to the label come after its place.
    pub fn expect(&mut self, label: Label) {
        if !self.is_used(label) {
            aim(&mut self.labels, label, Point { bytes: 0, jumps: 0 });
        }
    }

    pub fn is_used(&self, label: Label) -> bool",
    },
];
