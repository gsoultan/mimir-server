// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The few parts of Go's math and strconv the visit planner leans on,
//! worked out as Go works them out, so a plan's distances, and so which
//! stop goes where, come out to the last bit as the Go server's do. Go's
//! `math.Sin`, `math.Cos` and `math.Asin` are its own Cephes-based code
//! on amd64, not the C library's, and differ from it in the last place
//! now and then.

use std::f64::consts::{FRAC_2_PI, FRAC_PI_2, FRAC_PI_4};

// Go's sin.go coefficients, by their bits.
const SIN: [f64; 6] = [
    f64::from_bits(0x3de5_d8fd_1fd1_9ccd),
    f64::from_bits(0xbe5a_e5e5_a929_1f5d),
    f64::from_bits(0x3ec7_1de3_567d_48a1),
    f64::from_bits(0xbf2a_01a0_19bf_df03),
    f64::from_bits(0x3f81_1111_1110_f7d0),
    f64::from_bits(0xbfc5_5555_5555_5548),
];

const COS: [f64; 6] = [
    f64::from_bits(0xbda8_fa49_a086_1a9b),
    f64::from_bits(0x3e21_ee9d_7b4e_3f05),
    f64::from_bits(0xbe92_7e4f_7eac_4bc6),
    f64::from_bits(0x3efa_01a0_19c8_44f5),
    f64::from_bits(0xbf56_c16c_16c1_4f91),
    f64::from_bits(0x3fa5_5555_5555_554b),
];

// Pi/4 split into three parts, as Go's sin.go has it.
const PI4A: f64 = f64::from_bits(0x3fe9_21fb_4000_0000);
const PI4B: f64 = f64::from_bits(0x3e64_442d_0000_0000);
const PI4C: f64 = f64::from_bits(0x3ce8_4698_98cc_5170);

/// Go's `4 / Pi`, a constant rounded once: twice 2/Pi is exact.
const FOUR_PI: f64 = 2.0 * FRAC_2_PI;

/// The octant and the reduced argument of a non-negative x below Go's
/// `reduceThreshold` (2^29), which is all the planner asks: angles of at
/// most a half turn.
fn reduce(x: f64) -> (u64, f64) {
    // Go's uint64(x * (4 / Pi)): the integer part.
    let mut j = (x * FOUR_PI) as u64;
    let mut y = j as f64;
    if j & 1 == 1 {
        j += 1;
        y += 1.0;
    }
    j &= 7;
    (j, ((x - y * PI4A) - y * PI4B) - y * PI4C)
}

fn sin_series(z: f64, zz: f64) -> f64 {
    z + z
        * zz
        * (((((SIN[0] * zz + SIN[1]) * zz + SIN[2]) * zz + SIN[3]) * zz + SIN[4]) * zz + SIN[5])
}

fn cos_series(zz: f64) -> f64 {
    1.0 - 0.5 * zz
        + zz * zz
            * (((((COS[0] * zz + COS[1]) * zz + COS[2]) * zz + COS[3]) * zz + COS[4]) * zz + COS[5])
}

/// Go's `math.Sin`.
pub fn sin(x: f64) -> f64 {
    if x == 0.0 || x.is_nan() {
        return x;
    }
    if x.is_infinite() || x.abs() >= (1u64 << 29) as f64 {
        // Go reduces such an angle another way; no plan asks for one.
        return x.sin();
    }
    let (mut sign, x) = if x < 0.0 { (true, -x) } else { (false, x) };
    let (mut j, z) = reduce(x);
    if j > 3 {
        sign = !sign;
        j -= 4;
    }
    let zz = z * z;
    let y = if j == 1 || j == 2 {
        cos_series(zz)
    } else {
        sin_series(z, zz)
    };
    if sign {
        -y
    } else {
        y
    }
}

/// Go's `math.Cos`.
pub fn cos(x: f64) -> f64 {
    if x.is_nan() || x.is_infinite() {
        return f64::NAN;
    }
    let x = x.abs();
    if x >= (1u64 << 29) as f64 {
        return x.cos();
    }
    let mut sign = false;
    let (mut j, z) = reduce(x);
    if j > 3 {
        j -= 4;
        sign = !sign;
    }
    if j > 1 {
        sign = !sign;
    }
    let zz = z * z;
    let y = if j == 1 || j == 2 {
        sin_series(z, zz)
    } else {
        cos_series(zz)
    };
    if sign {
        -y
    } else {
        y
    }
}

/// Go's `xatan`: a series for [0, 0.66].
fn xatan(x: f64) -> f64 {
    const P0: f64 = f64::from_bits(0xbfec_007f_a1f7_2594);
    const P1: f64 = f64::from_bits(0xc030_2854_5b6b_807a);
    const P2: f64 = f64::from_bits(0xc052_c08c_3688_0273);
    const P3: f64 = f64::from_bits(0xc05e_b8bf_2d05_ba25);
    const P4: f64 = f64::from_bits(0xc050_3669_fd28_ec8e);
    const Q0: f64 = f64::from_bits(0x4038_dbc4_5b14_603c);
    const Q1: f64 = f64::from_bits(0x4064_a0dd_43b8_fa25);
    const Q2: f64 = f64::from_bits(0x407b_0e18_d2e2_be3b);
    const Q3: f64 = f64::from_bits(0x407e_563f_13b0_49ea);
    const Q4: f64 = f64::from_bits(0x4068_519e_fbbd_62ec);
    let z = x * x;
    let z = z * ((((P0 * z + P1) * z + P2) * z + P3) * z + P4)
        / (((((z + Q0) * z + Q1) * z + Q2) * z + Q3) * z + Q4);
    x * z + x
}

/// Go's `satan`, for a positive x.
fn satan(x: f64) -> f64 {
    const MOREBITS: f64 = f64::from_bits(0x3c91_a626_3314_5c07);
    const TAN3PIO8: f64 = f64::from_bits(0x4003_504f_333f_9de6);
    if x <= 0.66 {
        return xatan(x);
    }
    if x > TAN3PIO8 {
        return FRAC_PI_2 - xatan(1.0 / x) + MOREBITS;
    }
    FRAC_PI_4 + xatan((x - 1.0) / (x + 1.0)) + 0.5 * MOREBITS
}

/// Go's `math.Asin`.
pub fn asin(x: f64) -> f64 {
    if x == 0.0 {
        return x;
    }
    let (sign, x) = if x < 0.0 { (true, -x) } else { (false, x) };
    if x > 1.0 {
        return f64::NAN;
    }
    let mut temp = (1.0 - x * x).sqrt();
    temp = if x > 0.7 {
        FRAC_PI_2 - satan(temp / x)
    } else {
        satan(x / temp)
    };
    if sign {
        -temp
    } else {
        temp
    }
}

/// Go's `%g` (and `%v`) for a float64: the shortest digits that read back
/// as v, written with an exponent below 1e-4 and from 1e6 on, as Go's
/// strconv does for the shortest form.
pub fn g(v: f64) -> String {
    if v.is_nan() {
        return "NaN".to_owned();
    }
    if v.is_infinite() {
        return if v > 0.0 { "+Inf" } else { "-Inf" }.to_owned();
    }
    if v == 0.0 {
        return if v.is_sign_negative() { "-0" } else { "0" }.to_owned();
    }
    // Rust's `{:e}` gives the shortest digits too: d.ddddde±x.
    let e = format!("{:e}", v.abs());
    let (mant, exp) = e.split_once('e').unwrap_or((&e, "0"));
    let exp: i32 = exp.parse().unwrap_or(0);
    let digits: String = mant.chars().filter(|c| *c != '.').collect();
    let neg = if v < 0.0 { "-" } else { "" };
    if !(-4..6).contains(&exp) {
        // Go: %e with the shortest digits, the exponent at least two long.
        let (first, rest) = digits.split_at(1);
        let frac = if rest.is_empty() {
            String::new()
        } else {
            format!(".{rest}")
        };
        let sign = if exp < 0 { '-' } else { '+' };
        return format!("{neg}{first}{frac}e{sign}{:02}", exp.abs());
    }
    // Go: %f with as many decimals as the digits need.
    let point = exp + 1; // digits before the point
    let s = if point <= 0 {
        format!(
            "0.{}{digits}",
            "0".repeat(usize::try_from(-point).unwrap_or(0))
        )
    } else {
        let p = usize::try_from(point).unwrap_or(0);
        if digits.len() <= p {
            format!("{digits}{}", "0".repeat(p - digits.len()))
        } else {
            let (a, b) = digits.split_at(p);
            format!("{a}.{b}")
        }
    };
    format!("{neg}{s}")
}

/// Go's `math.Log` as amd64 runs it (log_amd64.s): the FreeBSD
/// algorithm, in the assembly's order, `f1 <= sqrt(2)/2` taken as the
/// assembly takes it. For normal numbers, as math/rand/v2 gives it.
pub fn log(x: f64) -> f64 {
    const HSQRT2: f64 = f64::from_bits(0x3fe6_a09e_667f_3bcd); // 7.07106781186547524401e-01
    const LN2_HI: f64 = f64::from_bits(0x3fe6_2e42_fee0_0000); // 6.93147180369123816490e-01
    const LN2_LO: f64 = f64::from_bits(0x3dea_39ef_3579_3c76); // 1.90821492927058770002e-10
    const L1: f64 = f64::from_bits(0x3fe5_5555_5555_5593); // 6.666666666666735130e-01
    const L2: f64 = f64::from_bits(0x3fd9_9999_9997_fa04); // 3.999999999940941908e-01
    const L3: f64 = f64::from_bits(0x3fd2_4924_9422_9359); // 2.857142874366239149e-01
    const L4: f64 = f64::from_bits(0x3fcc_71c5_1d8e_78af); // 2.222219843214978396e-01
    const L5: f64 = f64::from_bits(0x3fc7_4664_96cb_03de); // 1.818357216161805012e-01
    const L6: f64 = f64::from_bits(0x3fc3_9a09_d078_c69f); // 1.531383769920937332e-01
    const L7: f64 = f64::from_bits(0x3fc2_f112_df3e_5244); // 1.479819860511658591e-01
    let bits = x.to_bits();
    if bits & !(1 << 63) == 0 {
        return f64::NEG_INFINITY;
    }
    if (bits as i64) < 0 {
        return f64::NAN;
    }
    if bits >= 0x7FF0_0000_0000_0000 {
        return x; // +Inf or NaN
    }
    let mut f1 = f64::from_bits((bits & 0x000F_FFFF_FFFF_FFFF) | 0x3FE0_0000_0000_0000);
    let mut k = f64::from(((bits >> 52) & 0x7FF) as i32 - 0x3FE);
    if f1 <= HSQRT2 {
        k -= 1.0;
        f1 *= 2.0;
    }
    let f = f1 - 1.0;
    let s = f / (2.0 + f);
    let s2 = s * s;
    let s4 = s2 * s2;
    let t1 = s2 * (L1 + s4 * (L3 + s4 * (L5 + s4 * L7)));
    let t2 = s4 * (L2 + s4 * (L4 + s4 * L6));
    let r = t1 + t2;
    let hfsq = 0.5 * f * f;
    k * LN2_HI - ((hfsq - (s * (hfsq + r) + k * LN2_LO)) - f)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn formats_as_go_g() {
        for (v, want) in [
            (250.0, "250"),
            (200.5, "200.5"),
            (-3.0, "-3"),
            (0.5, "0.5"),
            (3.25, "3.25"),
            (95.5, "95.5"),
            (-181.25, "-181.25"),
            (1e6, "1e+06"),
            (123456.0, "123456"),
            (1234567.0, "1.234567e+06"),
            (0.0001, "0.0001"),
            (0.00001, "1e-05"),
            (-0.5, "-0.5"),
            (f64::NAN, "NaN"),
            (f64::INFINITY, "+Inf"),
            (0.1 + 0.2, "0.30000000000000004"),
            (1e21, "1e+21"),
            (-6.2, "-6.2"),
        ] {
            assert_eq!(g(v), want, "{v}");
        }
    }

    #[test]
    fn trig_is_close_to_the_c_library() {
        for i in 0..2000 {
            let x = f64::from(i) * 0.0017 - 1.6;
            assert!((sin(x) - x.sin()).abs() < 1e-15, "sin {x}");
            assert!((cos(x) - x.cos()).abs() < 1e-15, "cos {x}");
            let a = x / 2.0;
            assert!((asin(a) - a.asin()).abs() < 1e-15, "asin {a}");
        }
    }
}
