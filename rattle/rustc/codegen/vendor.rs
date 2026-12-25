// Copyright 2026 Helix Aero
// SPDX-License-Identifier: Apache-2.0

//! The vendor intrinsics that Cranelift has no code for.
//!
//! Each call goes to a small function of its own, which takes the addresses of the operands and of
//! the result. LLVM compiles these functions, along with the module's assembly.

use std::collections::BTreeSet;
use std::fmt::Write as _;

use rustc_abi::{BackendRepr, Primitive};
use rustc_middle::mir::Location;
use rustc_middle::mir::visit::{NonMutatingUseContext, PlaceContext, Visitor};
use rustc_middle::ty::TypingEnv;
use rustc_middle::ty::layout::TyAndLayout;
use rustc_span::Spanned;
use rustc_target::target_features::Stability;

use crate::prelude::*;

/// The functions of one module, as Rust items.
#[derive(Default)]
pub(crate) struct Vendor {
    items: String,
    gates: BTreeSet<String>,
    count: u32,
}

/// What a crate without `core` needs, and types with the layout of any vector and of unaligned
/// values.
const PRELUDE: &str = r#"
#[lang = "pointee_sized"] trait PointeeSized {}
#[lang = "meta_sized"] trait MetaSized: PointeeSized {}
#[lang = "sized"] trait Sized: MetaSized {}
#[lang = "copy"] trait Copy {}
macro_rules! copy { ($($ty:ty)*) => { $(impl Copy for $ty {})* } }
copy!(i8 i16 i32 i64 i128 isize u8 u16 u32 u64 u128 usize f16 f32 f64 f128);
impl<T: PointeeSized> Copy for *mut T {}
impl<T: Copy, const N: usize> Copy for [T; N] {}
#[repr(simd)] struct Lanes<T, const N: usize>([T; N]);
impl<T: Copy, const N: usize> Copy for Lanes<T, N> {}
#[repr(C, packed)] struct Loose<T>(T);
impl<T: Copy> Copy for Loose<T> {}
"#;

impl Vendor {
    pub(crate) fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub(crate) fn append(&mut self, other: Vendor) {
        self.items.push_str(&other.items);
        self.gates.extend(other.gates);
    }

    /// The attributes that a crate needs for [`Vendor::items`].
    pub(crate) fn attributes(&self) -> String {
        let mut source = String::from(
            "#![feature(lang_items, repr_simd, simd_ffi, link_llvm_intrinsics, f16, f128)]\n\
             #![allow(warnings)]\n",
        );
        for gate in &self.gates {
            writeln!(source, "#![feature({gate})]").unwrap();
        }
        source
    }

    /// Items for a crate that has `no_core`.
    pub(crate) fn items(&self) -> String {
        [PRELUDE, &self.items].concat()
    }
}

/// Calls a vendor intrinsic, and says whether it could.
pub(crate) fn call<'tcx>(
    fx: &mut FunctionCx<'_, '_, 'tcx>,
    intrinsic: &str,
    args: &[Spanned<mir::Operand<'tcx>>],
    ret: CPlace<'tcx>,
) -> bool {
    let Some(result) = source_type(fx.tcx, ret.layout()) else { return false };
    let (mut types, mut values, mut operands) = (String::new(), String::new(), Vec::new());
    for (index, arg) in args.iter().enumerate() {
        let ty = fx.monomorphize(arg.node.ty(fx.mir, fx.tcx));
        let Some(source) = source_type(fx.tcx, fx.layout_of(ty)) else { return false };
        write!(types, "a{index}: {source}, ").unwrap();
        // Many operands have to be constants.
        if let Some(value) = constant(fx, &arg.node, ty) {
            write!(values, "{value}, ").unwrap();
        } else {
            write!(values, "{}, ", operand(operands.len(), &source)).unwrap();
            operands.push(&arg.node);
        }
    }
    let operands: Vec<_> = operands.into_iter().map(|it| codegen_operand(fx, it)).collect();
    let before = format!(
        "unsafe extern \"llvm-intrinsic\" {{
            #[link_name = \"{intrinsic}\"]
            fn intrinsic({types}) -> {result};
        }}"
    );
    let features = features(fx);
    call_through_llvm(
        fx,
        &format!("#[target_feature(enable = \"{features}\")]"),
        &before,
        &format!("intrinsic({values})"),
        &result,
        &operands,
        ret,
    );
    true
}

/// Calls a C function that takes any number of arguments, and says whether it could. A Cranelift
/// signature can't say what such a function wants to know about its floats.
pub(crate) fn call_variadic<'tcx>(
    fx: &mut FunctionCx<'_, '_, 'tcx>,
    function: Value,
    fixed: usize,
    args: impl Iterator<Item = CValue<'tcx>>,
    ret: CPlace<'tcx>,
) -> bool {
    let layout = fx.layout_of(Ty::new_mut_ptr(fx.tcx, fx.tcx.types.unit));
    let mut operands = vec![CValue::by_val(function, layout)];
    let (mut types, mut values) = (String::new(), String::new());
    for (index, arg) in args.enumerate() {
        let Some(source) = source_type(fx.tcx, arg.layout()) else { return false };
        if index < fixed {
            write!(types, "{source}, ").unwrap();
        }
        write!(values, "{}, ", operand(operands.len(), &source)).unwrap();
        operands.push(arg);
    }
    let Some(result) = source_type(fx.tcx, ret.layout()) else { return false };
    let function = format!("unsafe extern \"C\" fn({types} ...) -> {result}");
    let call = format!("({})({values})", operand(0, &function));
    call_through_llvm(fx, "", "", &call, &result, &operands, ret);
    true
}

/// The name of an operand in a function's source.
fn operand(index: usize, source: &str) -> String {
    format!("(*(p{index} as *mut Loose<{source}>)).0")
}

fn call_through_llvm<'tcx>(
    fx: &mut FunctionCx<'_, '_, 'tcx>,
    attributes: &str,
    before: &str,
    call: &str,
    result: &str,
    operands: &[CValue<'tcx>],
    ret: CPlace<'tcx>,
) {
    let name = format!(
        "{}__vendor_{}_n{}",
        fx.symbol_name,
        fx.cgu_name.as_str().replace('.', "__").replace('-', "_"),
        fx.vendor.count
    );
    fx.vendor.count += 1;
    let params: String = (0..operands.len()).map(|it| format!(", p{it}: *mut ()")).collect();
    writeln!(
        fx.vendor.items,
        "const _: () = {{
    {attributes}
    #[unsafe(export_name = \"{name}\")]
    unsafe extern \"C\" fn call(result: *mut (){params}) {{
        {before}
        *(result as *mut Loose<{result}>) = Loose({call});
    }}
}};",
    )
    .unwrap();

    let result = CPlace::new_stack_slot(fx, ret.layout());
    let mut addresses = vec![result.to_ptr().get_addr(fx)];
    for &operand in operands {
        let place = CPlace::new_stack_slot(fx, operand.layout());
        place.write_cvalue(fx, operand);
        addresses.push(place.to_ptr().get_addr(fx));
    }
    let signature = Signature {
        params: vec![AbiParam::new(fx.pointer_type); addresses.len()],
        returns: vec![],
        call_conv: fx.target_config.default_call_conv,
    };
    let function = fx.module.declare_function(&name, Linkage::Import, &signature).unwrap();
    let function = fx.module.declare_func_in_func(function, fx.bcx.func);
    fx.bcx.ins().call(function, &addresses);
    let result = result.to_cvalue(fx);
    ret.write_cvalue(fx, result);
}

fn source_type<'tcx>(tcx: TyCtxt<'tcx>, layout: TyAndLayout<'tcx>) -> Option<String> {
    let ty = layout.ty;
    if ty.is_simd() {
        let (count, lane) = ty.simd_size_and_type(tcx);
        let lane = tcx.layout_of(TypingEnv::fully_monomorphized().as_query_input(lane)).ok()?;
        return Some(format!("Lanes<{}, {count}>", source_type(tcx, lane)?));
    }
    if let ty::Tuple(parts) = ty.kind() {
        let mut all = String::from("(");
        for part in parts.iter() {
            let part = tcx.layout_of(TypingEnv::fully_monomorphized().as_query_input(part)).ok()?;
            all.push_str(&source_type(tcx, part)?);
            all.push(',');
        }
        return Some(if parts.is_empty() { "()".to_string() } else { all + ")" });
    }
    if ty.is_never() {
        return Some("()".to_string());
    }
    let BackendRepr::Scalar(scalar) = layout.backend_repr else { return None };
    Some(match scalar.primitive() {
        Primitive::Int(int, is_signed) => {
            format!("{}{}", if is_signed { "i" } else { "u" }, int.size().bits())
        }
        Primitive::Float(float) => format!("f{}", float.size().bits()),
        Primitive::Pointer(_) => "*mut ()".to_string(),
    })
}

/// The value of an integer operand, when every run gives the same one.
fn constant<'tcx>(
    fx: &FunctionCx<'_, '_, 'tcx>,
    operand: &mir::Operand<'tcx>,
    ty: Ty<'tcx>,
) -> Option<String> {
    let bits = constant_bits(fx, operand)?;
    match ty.kind() {
        ty::Int(_) => {
            let width = fx.layout_of(ty).size.bits();
            Some(format!("{bits}u{width} as i{width}"))
        }
        ty::Uint(_) => Some(bits.to_string()),
        _ => None,
    }
}

fn constant_bits<'tcx>(
    fx: &FunctionCx<'_, '_, 'tcx>,
    operand: &mir::Operand<'tcx>,
) -> Option<u128> {
    let local = match operand {
        mir::Operand::RuntimeChecks(_) => return None,
        mir::Operand::Constant(constant) => {
            let value = crate::constant::eval_mir_constant(fx, constant).0.try_to_scalar_int()?;
            return Some(value.to_bits_unchecked());
        }
        mir::Operand::Copy(place) | mir::Operand::Move(place) => place.as_local()?,
    };
    let mut writes = Writes { local, count: 0 };
    writes.visit_body(fx.mir);
    if writes.count != 1 || local.as_usize() <= fx.mir.arg_count {
        return None;
    }
    let value = fx.mir.basic_blocks.iter().flat_map(|block| &block.statements).find_map(|it| {
        let StatementKind::Assign(assignment) = &it.kind else { return None };
        (assignment.0.as_local() == Some(local)).then_some(&assignment.1)
    })?;
    match value {
        Rvalue::Use(operand, _) => constant_bits(fx, operand),
        Rvalue::Cast(CastKind::IntToInt, operand, to) => {
            let bits = constant_bits(fx, operand)?;
            let from = fx.monomorphize(operand.ty(fx.mir, fx.tcx));
            let from_size = fx.layout_of(from).size;
            let to = fx.monomorphize(*to);
            let bits =
                if from.is_signed() { from_size.sign_extend(bits) as u128 } else { bits };
            Some(fx.layout_of(to).size.truncate(bits))
        }
        _ => None,
    }
}

/// Counts what may write a local, borrows included.
struct Writes {
    local: Local,
    count: usize,
}

impl<'tcx> Visitor<'tcx> for Writes {
    fn visit_local(&mut self, local: Local, context: PlaceContext, _: Location) {
        let reads = matches!(
            context,
            PlaceContext::NonUse(_)
                | PlaceContext::NonMutatingUse(
                    NonMutatingUseContext::Copy
                        | NonMutatingUseContext::Move
                        | NonMutatingUseContext::Inspect
                )
        );
        if local == self.local && !reads {
            self.count += 1;
        }
    }
}

/// Those of the function around the call, and of the whole session.
fn features(fx: &mut FunctionCx<'_, '_, '_>) -> String {
    let tcx = fx.tcx;
    let attributes = tcx.codegen_instance_attrs(fx.instance.def);
    let own = attributes.target_features.iter().map(|it| it.name.to_string());
    let common = tcx.sess.internal_target_features.iter().map(|it| it.to_string());
    let wanted: BTreeSet<String> = own.chain(common).collect();
    let mut names = Vec::new();
    for &(name, stability, _) in tcx.sess.target.rust_target_features() {
        if !wanted.contains(name) {
            continue;
        }
        match stability {
            Stability::Stable => {}
            Stability::Unstable(gate) | Stability::CfgStableToggleUnstable(gate) => {
                fx.vendor.gates.insert(gate.to_string());
            }
            _ => continue,
        }
        names.push(name);
    }
    names.join(",")
}
