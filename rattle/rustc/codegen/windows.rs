// Copyright 2026 Helix Aero
// SPDX-License-Identifier: Apache-2.0

//! Unwinding on x64 Windows, with the tables of its PE format.

use cranelift_codegen::cursor::{Cursor, FuncCursor};
use cranelift_codegen::ir::{BlockArg, InstructionData};
use cranelift_codegen::isa::CallConv;
use cranelift_object::ObjectProduct;
use cranelift_module::{DataDescription, DataId};
use object::write::Relocation;
use object::{RelocationEncoding, RelocationFlags, RelocationKind, SectionKind};
use rustc_structures::CrateType;

use crate::msvc;
use crate::prelude::*;

const HAS_HANDLERS: u8 = 0b11 << 3;

struct Entry {
    func_id: FuncId,
    size: u32,
    info: Vec<u8>,
    calls: Option<Vec<u8>>,
}

#[derive(Default)]
pub(crate) struct Tables {
    entries: Vec<Entry>,
    personality: Option<FuncId>,
}

impl Tables {
    /// Adds a function with its `UNWIND_INFO`, and what the personality function reads about its
    /// calls.
    pub(crate) fn add(
        &mut self,
        module: &mut dyn Module,
        func_id: FuncId,
        size: u32,
        mut info: Vec<u8>,
        calls: Option<Vec<u8>>,
    ) {
        if calls.is_some() {
            info[0] |= HAS_HANDLERS;
            self.personality.get_or_insert_with(|| {
                if msvc::is_msvc(module) {
                    return msvc::declare_handler(module);
                }
                let signature = module.make_signature();
                module.declare_function("rust_eh_personality", Linkage::Import, &signature).unwrap()
            });
        }
        self.entries.push(Entry { func_id, size, info, calls });
    }

    pub(crate) fn emit(self, product: &mut ObjectProduct) {
        if self.entries.is_empty() {
            return;
        }
        let personality = self.personality.map(|it| product.function_symbol(it));
        let mut add_section =
            |name: &[u8]| product.object.add_section(Vec::new(), name.to_vec(), SectionKind::ReadOnlyData);
        let (functions, infos) = (add_section(b".pdata"), add_section(b".xdata"));
        let infos_symbol = product.object.section_symbol(infos);
        let relocate = |product: &mut ObjectProduct, section, offset, symbol, addend| {
            let flags = RelocationFlags::Generic {
                kind: RelocationKind::ImageOffset,
                encoding: RelocationEncoding::Generic,
                size: 32,
            };
            product.object.add_relocation(section, Relocation { offset, symbol, addend, flags }).unwrap();
        };
        for entry in self.entries {
            let info = product.object.append_section_data(infos, &entry.info, 4);
            if let Some(calls) = entry.calls {
                let handler = product.object.append_section_data(infos, &[0; 4], 4);
                relocate(product, infos, handler, personality.unwrap(), 0);
                product.object.append_section_data(infos, &calls, 4);
            }
            let row = product.object.append_section_data(functions, &[0; 12], 4);
            let function = product.function_symbol(entry.func_id);
            relocate(product, functions, row, function, 0);
            relocate(product, functions, row + 4, function, i64::from(entry.size));
            relocate(product, functions, row + 8, infos_symbol, info as i64);
        }
    }
}

/// LLVM reads another crate's static through the pointer that a DLL would have for it, and leaves
/// it to the crate that has the static to define this pointer for static linking.
pub(crate) fn define_import(tcx: TyCtxt<'_>, module: &mut dyn Module, data_id: DataId) {
    if !tcx.sess.target.is_like_windows || !tcx.crate_types().contains(&CrateType::Rlib) {
        return;
    }
    let declaration = module.declarations().get_data_decl(data_id);
    if declaration.linkage != Linkage::Export {
        return;
    }
    let name = format!("__imp_{}", declaration.linkage_name(data_id));
    let import = module.declare_data(&name, Linkage::Export, false, false).unwrap();
    let mut data = DataDescription::new();
    data.define(vec![0; 8].into_boxed_slice());
    let target = module.declare_data_in_data(data_id, &mut data);
    data.write_data_addr(0, target, 0);
    data.set_align(8);
    module.define_data(import, &data).unwrap();
}

/// Makes a function one that Cranelift compiles. It has no calls with handlers in this convention,
/// so an exception passes over the function's cleanup.
pub(crate) fn fit_cranelift(func: &mut Function) {
    let signatures = func.dfg.signatures.values().chain([&func.signature]);
    for signature in signatures.filter(|it| it.call_conv == CallConv::WindowsFastcall) {
        let floats = signature.returns.iter().filter(|it| !it.value_type.is_int()).count();
        assert!(floats < 2, "Cranelift doesn't return two floats as LLVM does");
    }
    let blocks: Vec<Block> = func.layout.blocks().collect();
    for block in blocks {
        let Some(last) = func.layout.last_inst(block) else { continue };
        let data = func.dfg.insts[last];
        let (InstructionData::TryCall { exception, .. } | InstructionData::TryCallIndirect { exception, .. }) =
            data
        else {
            continue;
        };
        let args = func.dfg.inst_args(last).to_vec();
        let table = &func.dfg.exception_tables[exception];
        let (signature, next) = (table.signature(), *table.normal_return());
        let mut cursor = FuncCursor::new(func).at_inst(last);
        let call = match data {
            InstructionData::TryCall { func_ref, .. } => cursor.ins().call(func_ref, &args),
            _ => cursor.ins().call_indirect(signature, args[0], &args[1..]),
        };
        let results = cursor.func.dfg.inst_results(call).to_vec();
        let lists = &cursor.func.dfg.value_lists;
        let next_args: Vec<BlockArg> = next
            .args(lists)
            .map(|arg| match arg {
                BlockArg::TryCallRet(index) => BlockArg::Value(results[index as usize]),
                other => other,
            })
            .collect();
        let next_block = next.block(lists);
        cursor.ins().jump(next_block, &next_args);
        cursor.goto_inst(last);
        cursor.remove_inst();
    }
}
