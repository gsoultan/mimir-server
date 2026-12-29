// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The standard normal's shares, to the bit as Go works them out.

use mimir_data::gomath::{exp, log};
use std::f64::consts::{PI, SQRT_2};

/// erf(1), cut short, and the coefficients of math/erf.go, by range.
const ERX: f64 = f64::from_bits(0x3feb_0ac1_6000_0000);
const PP: [f64; 5] = [
    f64::from_bits(0x3fc0_6eba_8214_db68),
    f64::from_bits(0xbfd4_cd7d_691c_b913),
    f64::from_bits(0xbf9d_2a51_dbd7_194f),
    f64::from_bits(0xbf77_a291_2366_68e4),
    f64::from_bits(0xbef8_ead6_1200_16ac),
];
const QQ: [f64; 6] = [
    1.0,
    f64::from_bits(0x3fd9_7779_cdda_dc09),
    f64::from_bits(0x3fb0_a54c_5536_ceba),
    f64::from_bits(0x3f74_d022_c4d3_6b0f),
    f64::from_bits(0x3f21_5dc9_221c_1a10),
    f64::from_bits(0xbed0_9c43_42a2_6120),
];
const PA: [f64; 7] = [
    f64::from_bits(0xbf63_59b8_bef7_7538),
    f64::from_bits(0x3fda_8d00_ad92_b34d),
    f64::from_bits(0xbfd7_d240_fbb8_c3f1),
    f64::from_bits(0x3fd4_5fca_8051_20e4),
    f64::from_bits(0xbfbc_6398_3d3e_28ec),
    f64::from_bits(0x3fa2_2a36_5997_95eb),
    f64::from_bits(0xbf61_bf38_0a96_073f),
];
const QA: [f64; 7] = [
    1.0,
    f64::from_bits(0x3fbb_3e66_18ee_e323),
    f64::from_bits(0x3fe1_4af0_92eb_6f33),
    f64::from_bits(0x3fb2_635c_d99f_e9a7),
    f64::from_bits(0x3fc0_2660_e763_351f),
    f64::from_bits(0x3f8b_edc2_6b51_dd1c),
    f64::from_bits(0x3f88_8b54_5735_151d),
];
const RA: [f64; 8] = [
    f64::from_bits(0xbf84_3412_600d_6435),
    f64::from_bits(0xbfe6_3416_e4ba_7360),
    f64::from_bits(0xc025_1e04_41b0_e726),
    f64::from_bits(0xc04f_300a_e4cb_a38d),
    f64::from_bits(0xc064_4cb1_8428_2266),
    f64::from_bits(0xc067_135c_ebcc_abb2),
    f64::from_bits(0xc054_5265_57e4_d2f2),
    f64::from_bits(0xc023_a0ef_c69a_c25c),
];
const SA: [f64; 9] = [
    1.0,
    f64::from_bits(0x4033_a6b9_bd70_7687),
    f64::from_bits(0x4061_350c_526a_e721),
    f64::from_bits(0x407b_290d_d58a_1a71),
    f64::from_bits(0x4084_2b19_21ec_2868),
    f64::from_bits(0x407a_d021_5770_0314),
    f64::from_bits(0x405b_28a3_ee48_ae2c),
    f64::from_bits(0x401a_47ef_8e48_4a93),
    f64::from_bits(0xbfae_eff2_ee74_9a62),
];
const RB: [f64; 7] = [
    f64::from_bits(0xbf84_3412_39e8_6f4a),
    f64::from_bits(0xbfe9_93ba_70c2_85de),
    f64::from_bits(0xc031_c209_555f_995a),
    f64::from_bits(0xc064_145d_43c5_ed98),
    f64::from_bits(0xc083_ec88_1375_f228),
    f64::from_bits(0xc090_0461_6a2e_5992),
    f64::from_bits(0xc07e_384e_9bdc_383f),
];
const SB: [f64; 8] = [
    1.0,
    f64::from_bits(0x403e_568b_261d_5190),
    f64::from_bits(0x4074_5cae_221b_9f0a),
    f64::from_bits(0x4098_02eb_189d_5118),
    f64::from_bits(0x40a8_ffb7_688c_246a),
    f64::from_bits(0x40a3_f219_cedf_3be6),
    f64::from_bits(0x407d_a874_e79f_e763),
    f64::from_bits(0xc036_70e2_4271_2d62),
];

/// c[0] + x*(c[1] + x*(c[2] + ...)).
fn poly(c: &[f64], x: f64) -> f64 {
    let sum = c.iter().rev().copied().reduce(|sum, c| c + x * sum);
    sum.unwrap_or(0.0)
}

/// Go's `math.Erfc` (from FreeBSD), on Go's `Exp`.
fn erfc(x: f64) -> f64 {
    if x.is_nan() {
        return x;
    }
    let below = x < 0.0;
    let x = x.abs();
    if x < 0.84375 {
        let part = if x < 1.0 / (1_u64 << 56) as f64 {
            x
        } else {
            let z = x * x;
            let y = poly(&PP, z) / poly(&QQ, z);
            if x < 0.25 {
                x + x * y
            } else {
                0.5 + (x * y + (x - 0.5))
            }
        };
        return if below { 1.0 + part } else { 1.0 - part };
    }
    if x < 1.25 {
        let s = x - 1.0;
        let y = poly(&PA, s) / poly(&QA, s);
        return if below { 1.0 + ERX + y } else { 1.0 - ERX - y };
    }
    if x >= 28.0 || below && x > 6.0 {
        return if below { 2.0 } else { 0.0 };
    }
    let s = 1.0 / (x * x);
    let y = if x < 1.0 / 0.35 {
        poly(&RA, s) / poly(&SA, s)
    } else {
        poly(&RB, s) / poly(&SB, s)
    };
    // x to 20 bits, as Go cuts it.
    let z = f64::from_bits(x.to_bits() & 0xffff_ffff_0000_0000);
    let r = exp(-z * z - 0.5625) * exp((z - x) * (z + x) + y);
    if below {
        2.0 - r / x
    } else {
        r / x
    }
}

/// Go's `phi`: the share of the standard normal below z.
pub(super) fn phi(z: f64) -> f64 {
    0.5 * erfc(-z / SQRT_2)
}

/// Go's `phiInv`: the z that share p lies below, by Acklam's
/// approximation refined with one Halley step. A share of 0 or 1 is taken
/// a hair within, where the answer is still finite.
pub(super) fn phi_inv(p: f64) -> f64 {
    const A: [f64; 6] = [
        2.506628277459239,
        -30.66479806614716,
        138.357751867269,
        -275.9285104469687,
        220.9460984245205,
        -39.69683028665376,
    ];
    const B: [f64; 6] = [
        1.0,
        -13.28068155288572,
        66.80131188771972,
        -155.6989798598866,
        161.5858368580409,
        -54.47609879822406,
    ];
    const C: [f64; 6] = [
        2.938163982698783,
        4.374664141464968,
        -2.549732539343734,
        -2.400758277161838,
        -0.3223964580411365,
        -0.007784894002430293,
    ];
    const D: [f64; 5] = [
        1.0,
        3.754408661907416,
        2.445134137142996,
        0.3224671290700398,
        0.007784695709041462,
    ];
    const LOW: f64 = 0.02425;
    let p = p.clamp(1e-9, 1.0 - 1e-9);
    let x = if p < LOW {
        let q = (-2.0 * log(p)).sqrt();
        poly(&C, q) / poly(&D, q)
    } else if p <= 1.0 - LOW {
        let q = p - 0.5;
        let r = q * q;
        poly(&A, r) * q / poly(&B, r)
    } else {
        let q = (-2.0 * log(1.0 - p)).sqrt();
        -poly(&C, q) / poly(&D, q)
    };
    let e = phi(x) - p;
    let u = e * (2.0 * PI).sqrt() * exp(x * x / 2.0);
    x - u / (1.0 + x * u / 2.0)
}
