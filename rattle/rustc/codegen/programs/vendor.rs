// Copyright 2026 Helix Aero
// SPDX-License-Identifier: Apache-2.0

use std::arch::x86_64::*;

fn show<T: Copy>(name: &str, value: T) {
    let bytes =
        unsafe { std::slice::from_raw_parts(&value as *const T as *const u8, size_of::<T>()) };
    print!("{name} ");
    for b in bytes {
        print!("{b:02x}");
    }
    println!();
}
#[target_feature(enable = "avx2,bmi1,bmi2,fma,f16c,sse4.2,pclmulqdq")]
unsafe fn avx2(k: i64) {
    let a = _mm256_set_epi64x(
        k * 0x1234567,
        -k,
        k << 40 | 77,
        0x8000_1234_7fff_ff01u64 as i64,
    );
    let b = _mm256_set_epi32(1, 40, 3, 31, 7, 0, 32, 5);
    let c = _mm256_set_epi64x(1, 64, 63, 17);
    let x = _mm_set_epi32(0, 0, 0, 5);
    show("srlv32", _mm256_srlv_epi32(a, b));
    show("sllv32", _mm256_sllv_epi32(a, b));
    show("srav32", _mm256_srav_epi32(a, b));
    show("srlv64", _mm256_srlv_epi64(a, c));
    show("sllv64", _mm256_sllv_epi64(a, c));
    show("sll16", _mm256_sll_epi16(a, x));
    show("sra16", _mm256_sra_epi16(a, x));
    show("srl64", _mm256_srl_epi64(a, x));
    show("sign8", _mm256_sign_epi8(a, b));
    show("mulhrs", _mm256_mulhrs_epi16(a, a));
    show("mpsad", _mm256_mpsadbw_epu8::<5>(a, b));
    let f = _mm256_cvtepi32_ps(a);
    let g = _mm256_set_ps(1.5, -2.5, f32::NAN, 0.0, -0.0, 1e30, 3.49, 0.5);
    let d = _mm256_set_pd(1.5, -2.5, f64::NAN, -0.0);
    let e = _mm256_set_pd(1.0, f64::NAN, 2.0, 0.0);
    show("cmpps", _mm256_cmp_ps::<_CMP_NLT_UQ>(f, g));
    show("cmppd", _mm256_cmp_pd::<_CMP_LE_OQ>(d, e));
    show("cmpeq", _mm256_cmp_ps::<_CMP_EQ_UQ>(g, g));
    show("maxps", _mm256_max_ps(f, g));
    show("minpd", _mm256_min_pd(d, e));
    show(
        "roundps",
        _mm256_round_ps::<{ _MM_FROUND_TO_NEAREST_INT | _MM_FROUND_NO_EXC }>(g),
    );
    show("floor", _mm256_floor_pd(d));
    show("cvtps", _mm256_cvtps_epi32(g));
    show("cvttps", _mm256_cvttps_epi32(g));
    show("cvtpd", _mm256_cvtpd_epi32(d));
    show("dp", _mm256_dp_ps::<0xf1>(f, f));
    show("permilvar", _mm256_permutevar_ps(f, b));
    show("permps", _mm256_permutevar8x32_ps(f, b));
    show("testz", _mm256_testz_ps(f, g));
    show("testnzc", _mm256_testnzc_si256(a, b));
    show(
        "pext",
        _pext_u64((k as u64).wrapping_mul(0x9E3779B97F4A7C15), 0xff00ff00f0f0),
    );
    show("pdep", _pdep_u32(k as u32, 0xff0ff0f0));
    show("bzhi", _bzhi_u64(!0, k as u32));
    show("bextr", _bextr_u32(0x12345678, 4, 8));
    show("fma", _mm256_fmadd_ps(f, g, f));
    show("ph", _mm256_cvtps_ph::<0>(g));
    let s = _mm256_castsi256_si128(a);
    show(
        "insertps",
        _mm_insert_ps::<0x1a>(_mm256_castps256_ps128(f), _mm256_castps256_ps128(g)),
    );
    show(
        "dppd",
        _mm_dp_pd::<0x31>(_mm256_castpd256_pd128(e), _mm256_castpd256_pd128(e)),
    );
    show("minpos", _mm_minpos_epu16(s));
    show("cmpistri", _mm_cmpistri::<{ _SIDD_CMP_EQUAL_ANY }>(s, s));
    show("cmpestrm", _mm_cmpestrm::<{ _SIDD_CMP_RANGES }>(s, 4, s, 9));
    show(
        "comi",
        _mm_comilt_ss(_mm256_castps256_ps128(f), _mm256_castps256_ps128(g)),
    );
    show("cvtss", _mm_cvtss_si64(_mm_set_ss(k as f32 + 0.5)));
    show("cvttsd", _mm_cvttsd_si32(_mm_set_sd(1e20)));
    show("maxss", _mm_max_ss(_mm_set_ss(f32::NAN), _mm_set_ss(1.0)));
    show(
        "cmpsd",
        _mm_cmpunord_sd(_mm_set_sd(f64::NAN), _mm_set_sd(1.0)),
    );
    let mut out = [0u8; 16];
    _mm_maskmoveu_si128(
        s,
        _mm256_extracti128_si256::<1>(a),
        out.as_mut_ptr() as *mut i8,
    );
    show("maskmove", out);
    _mm_mfence();
    _mm_sfence();
    _mm_lfence();
    _mm_clflush(out.as_ptr());
    show("clmul", _mm_clmulepi64_si128::<0x10>(s, s));
    show(
        "gather",
        _mm256_i32gather_epi32::<4>(
            b"0123456789abcdefghijklmnopqrstuvwxyz0123456789".as_ptr() as *const i32,
            _mm256_and_si256(b, _mm256_set1_epi32(7)),
        ),
    );
}
#[target_feature(enable = "avx512f,avx512bw,avx512dq,avx512vl")]
unsafe fn avx512(k: i64) {
    let a = _mm512_set1_epi64(k * 0x1234567);
    let b = _mm512_set_epi32(1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16);
    let f = _mm512_cvtepi32_ps(a);
    let g = _mm512_cvtepi32_ps(b);
    show("z.srlv", _mm512_srlv_epi32(a, b));
    show("z.cmp", _mm512_cmp_ps_mask::<_CMP_LT_OS>(g, f));
    show("z.mask", _mm512_mask_add_epi32(a, 0x5555, a, b));
    show("z.fma", _mm512_fmadd_ps(f, g, f));
    show(
        "z.fmar",
        _mm512_fmadd_round_ps::<{ _MM_FROUND_TO_ZERO | _MM_FROUND_NO_EXC }>(f, g, f),
    );
    show("z.perm", _mm512_permutexvar_epi32(b, a));
    show("z.scalef", _mm512_scalef_ps(f, g));
    show("z.getexp", _mm512_getexp_ps(f));
    show("z.reduce", _mm512_reduce_add_ps(g));
    show("z.shuf8", _mm512_shuffle_epi8(a, b));
    show("z.compress", _mm512_maskz_compress_epi32(0x0ff0, b));
    show("z.sat", _mm512_packs_epi32(a, b));
    show("z.range", _mm512_range_ps::<5>(f, g));
    show("z.fix", _mm512_fixupimm_ps::<0>(f, g, b));
    show("z.tern", _mm512_ternarylogic_epi32::<0x96>(a, b, a));
    show(
        "z.vl",
        _mm256_ternarylogic_epi64::<0xe8>(
            _mm512_castsi512_si256(a),
            _mm512_castsi512_si256(b),
            _mm512_castsi512_si256(a),
        ),
    );
}
fn main() {
    let k = std::env::args().count() as i64 + 11;
    if is_x86_feature_detected!("avx2") {
        unsafe { avx2(k) }
    }
    if is_x86_feature_detected!("avx512dq") && is_x86_feature_detected!("avx512vl") {
        unsafe { avx512(k) }
    }
    if is_x86_feature_detected!("rdrand") {
        let mut v = 0;
        let mut n = 0;
        unsafe {
            #[target_feature(enable = "rdrand")]
            unsafe fn r(v: &mut u64) -> i32 {
                _rdrand64_step(v)
            }
            while r(&mut v) == 0 && n < 100 {
                n += 1;
            }
        }
        println!("rdrand {}", v != 0);
    }
    let mut aux = 0;
    println!("rdtscp {}", unsafe { __rdtscp(&mut aux) } != 0);
}
