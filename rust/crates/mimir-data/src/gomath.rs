// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The parts of Go's math and strconv the Rust server leans on where its
//! answers must come out to the last bit as the Go server's do: the visit
//! planner's distances, and the made-up template examples. Go's
//! `math.Sin`, `math.Cos` and `math.Asin` are its own Cephes-based code
//! on amd64, not the C library's, and differ from it in the last place
//! now and then; `math.Exp` and `math.Log` are amd64 assembly (exp_amd64.s
//! and log_amd64.s), and `math.Pow`, `math.Erf` and `math.Tanh` are Go
//! code built on them. Go's other ports (arm64 and the rest) work some of
//! these out another way, so these match the Go server on amd64 only.

use std::f64::consts::{FRAC_2_PI, FRAC_PI_2, FRAC_PI_4};
use std::sync::OnceLock;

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

/// Whether Go's amd64 `math.Exp` takes its fused multiply-add path: Go's
/// `useFMA`, set when the processor has both AVX and FMA. The two paths
/// differ in the last place now and then.
fn use_fma() -> bool {
    #[cfg(feature = "force-fma")]
    if let Some(fma) = FORCE_FMA.with(std::cell::Cell::get) {
        return fma;
    }
    static FMA: OnceLock<bool> = OnceLock::new();
    *FMA.get_or_init(|| {
        #[cfg(target_arch = "x86_64")]
        {
            std::arch::is_x86_feature_detected!("avx") && std::arch::is_x86_feature_detected!("fma")
        }
        #[cfg(not(target_arch = "x86_64"))]
        {
            false
        }
    })
}

/// `CVTSD2SL`: to the nearest int32, ties to even, and `0x80000000` when
/// it does not fit.
fn cvtsd2sl(v: f64) -> i64 {
    let r = v.round_ties_even();
    if (-2_147_483_648.0..2_147_483_648.0).contains(&r) {
        r as i64
    } else {
        i64::from(i32::MIN)
    }
}

/// Go's `math.Exp` as amd64 runs it (exp_amd64.s): Shibata's method, a
/// Taylor series on x/16 squared up four times, step by step as the
/// assembly takes it, on the path the processor picks.
pub fn exp(x: f64) -> f64 {
    exp_on(x, use_fma())
}

fn exp_on(x: f64, fma: bool) -> f64 {
    const LOG2E: f64 = f64::from_bits(0x3ff7_1547_652b_82fe); // 1.4426950408889634073599246810018920
    const LN2U: f64 = f64::from_bits(0x3fe6_2e42_fefa_3000); // 0.69314718055966295651160180568695068359375
    const LN2L: f64 = f64::from_bits(0x3d53_de6a_f278_ece6); // 0.28235290563031577122588448175013436025525412068e-12
    const OVERFLOW: f64 = f64::from_bits(0x4086_2e42_fefa_39ef); // 7.09782712893384e+02
                                                                 // exprodata, in its order.
    const C: [f64; 9] = [
        f64::from_bits(0x3fe0_0000_0000_0000),
        f64::from_bits(0x3ff0_0000_0000_0000),
        f64::from_bits(0x4000_0000_0000_0000),
        f64::from_bits(0x3fc5_5555_5555_5555),
        f64::from_bits(0x3fa5_5555_5555_5555),
        f64::from_bits(0x3f81_1111_1111_1111),
        f64::from_bits(0x3f56_c16c_16c1_6c17),
        f64::from_bits(0x3f2a_01a0_1a01_a01a),
        f64::from_bits(0x3efa_01a0_1a01_a01a),
    ];
    let bits = x.to_bits();
    if bits & !(1 << 63) >= 0x7FF0_0000_0000_0000 {
        // -Inf gives 0; NaN and +Inf come back as they are.
        return if bits == 0xFFF0_0000_0000_0000 {
            0.0
        } else {
            x
        };
    }
    if x > OVERFLOW {
        return f64::INFINITY;
    }
    let k = cvtsd2sl(LOG2E * x);
    let kf = k as f64;
    let mut x0 = x;
    if fma {
        x0 = (-kf).mul_add(LN2U, x0);
        x0 = (-kf).mul_add(LN2L, x0);
        x0 *= 0.0625;
        let mut p = C[8];
        for c in [C[7], C[6], C[5], C[4], C[3], C[0], C[1]] {
            p = x0.mul_add(p, c);
        }
        x0 *= p;
        for _ in 0..3 {
            x0 *= x0 + C[2];
        }
        x0 = (x0 + C[2]).mul_add(x0, C[1]);
    } else {
        x0 -= LN2U * kf;
        x0 -= LN2L * kf;
        x0 *= 0.0625;
        let mut p = C[8] * x0;
        for c in [C[7], C[6], C[5], C[4], C[3], C[0]] {
            p += c;
            p *= x0;
        }
        p += C[1];
        x0 *= p;
        for _ in 0..4 {
            x0 *= C[2] + x0;
        }
        x0 += C[1];
    }
    // x0 * 2**k, through the denormals as the assembly goes.
    let mut e = k + 0x3FF;
    if e <= 0 {
        if e < -52 {
            return 0.0;
        }
        x0 *= f64::from_bits(((e + 0x3FE) as u64) << 52);
        e = 1;
    } else if e >= 0x7FF {
        return f64::INFINITY;
    }
    x0 * f64::from_bits((e as u64) << 52)
}

const SHIFT: u32 = 52;
const MASK: u64 = 0x7FF;
const BIAS: i64 = 1023;

/// Go's `normalize`: a subnormal x scaled up into the normal range.
fn normalize(x: f64) -> (f64, i64) {
    const SMALLEST_NORMAL: f64 = f64::from_bits(0x0010_0000_0000_0000); // 2.2250738585072014e-308
    if x.abs() < SMALLEST_NORMAL {
        return (x * (1_u64 << 52) as f64, -52);
    }
    (x, 0)
}

/// Go's `math.Frexp`.
pub fn frexp(f: f64) -> (f64, i64) {
    if f == 0.0 || !f.is_finite() {
        return (f, 0);
    }
    let (f, mut exp) = normalize(f);
    let mut x = f.to_bits();
    exp += ((x >> SHIFT) & MASK) as i64 - BIAS + 1;
    x &= !(MASK << SHIFT);
    x |= ((BIAS - 1) as u64) << SHIFT;
    (f64::from_bits(x), exp)
}

/// Go's `math.Ldexp`.
pub fn ldexp(frac: f64, exp: i64) -> f64 {
    if frac == 0.0 || !frac.is_finite() {
        return frac;
    }
    let (frac, e) = normalize(frac);
    let mut exp = exp + e;
    let mut x = frac.to_bits();
    exp += ((x >> SHIFT) & MASK) as i64 - BIAS;
    if exp < -1075 {
        return 0.0_f64.copysign(frac);
    }
    if exp > 1023 {
        return if frac < 0.0 {
            f64::NEG_INFINITY
        } else {
            f64::INFINITY
        };
    }
    let mut m = 1.0;
    if exp < -1022 {
        exp += 53;
        m = 1.0 / (1_u64 << 53) as f64;
    }
    x &= !(MASK << SHIFT);
    x |= ((exp + BIAS) as u64) << SHIFT;
    m * f64::from_bits(x)
}

/// Go's `math.Modf`: the whole part and the rest, both exact.
fn modf(f: f64) -> (f64, f64) {
    if f == 0.0 {
        return (f, f);
    }
    let int = f.trunc();
    (int, f - int)
}

fn is_odd_int(x: f64) -> bool {
    if x.abs() >= (1_u64 << 53) as f64 {
        return false;
    }
    let (xi, xf) = modf(x);
    xf == 0.0 && (xi as i64) & 1 == 1
}

/// Go's `math.Pow` (pow.go), on Go's `Exp` and `Log`.
pub fn pow(x: f64, y: f64) -> f64 {
    if y == 0.0 || x == 1.0 {
        return 1.0;
    }
    if y == 1.0 {
        return x;
    }
    if x.is_nan() || y.is_nan() {
        return f64::NAN;
    }
    if x == 0.0 {
        if y < 0.0 {
            return if x.is_sign_negative() && is_odd_int(y) {
                f64::NEG_INFINITY
            } else {
                f64::INFINITY
            };
        }
        if y > 0.0 {
            return if x.is_sign_negative() && is_odd_int(y) {
                x
            } else {
                0.0
            };
        }
    } else if y.is_infinite() {
        return if x == -1.0 {
            1.0
        } else if (x.abs() < 1.0) == (y > 0.0) {
            0.0
        } else {
            f64::INFINITY
        };
    } else if x.is_infinite() {
        if x < 0.0 {
            return pow(1.0 / x, -y);
        }
        if y < 0.0 {
            return 0.0;
        }
        if y > 0.0 {
            return f64::INFINITY;
        }
    } else if y == 0.5 {
        return x.sqrt();
    } else if y == -0.5 {
        return 1.0 / x.sqrt();
    }
    let (mut yi, mut yf) = modf(y.abs());
    if yf != 0.0 && x < 0.0 {
        return f64::NAN;
    }
    if yi >= (1_u64 << 63) as f64 {
        return if x == -1.0 {
            1.0
        } else if (x.abs() < 1.0) == (y > 0.0) {
            0.0
        } else {
            f64::INFINITY
        };
    }
    let mut a1 = 1.0;
    let mut ae: i64 = 0;
    if yf != 0.0 {
        if yf > 0.5 {
            yf -= 1.0;
            yi += 1.0;
        }
        a1 = exp(yf * log(x));
    }
    let (mut x1, mut xe) = frexp(x);
    let mut i = yi as i64;
    while i != 0 {
        if !(-(1 << 12)..=(1 << 12)).contains(&xe) {
            ae += xe;
            break;
        }
        if i & 1 == 1 {
            a1 *= x1;
            ae += xe;
        }
        x1 *= x1;
        xe <<= 1;
        if x1 < 0.5 {
            x1 += x1;
            xe -= 1;
        }
        i >>= 1;
    }
    if y < 0.0 {
        a1 = 1.0 / a1;
        ae = -ae;
    }
    ldexp(a1, ae)
}

/// Go's `math.Tanh` (tanh.go), on Go's `Exp`.
pub fn tanh(x: f64) -> f64 {
    const MAXLOG: f64 = f64::from_bits(0x4056_01e6_78fc_457b); // 8.8029691931113054295988e+01
    const P: [f64; 3] = [
        f64::from_bits(0xbfee_dc5b_aafd_6f4b),
        f64::from_bits(0xc058_d26a_0e26_682d),
        f64::from_bits(0xc099_3ac0_3058_0563),
    ];
    const Q: [f64; 3] = [
        f64::from_bits(0x405c_33f2_8a58_1b86),
        f64::from_bits(0x40a1_76fa_0e55_35fa),
        f64::from_bits(0x40b2_ec10_2442_040c),
    ];
    let z = x.abs();
    if z > 0.5 * MAXLOG {
        return if x < 0.0 { -1.0 } else { 1.0 };
    }
    if z >= 0.625 {
        let s = exp(2.0 * z);
        let z = 1.0 - 2.0 / (s + 1.0);
        return if x < 0.0 { -z } else { z };
    }
    if x == 0.0 {
        return x;
    }
    let s = x * x;
    x + x * s * ((P[0] * s + P[1]) * s + P[2]) / (((s + Q[0]) * s + Q[1]) * s + Q[2])
}

/// Go's `math.Erf` (erf.go, from FreeBSD), on Go's `Exp`.
pub fn erf(x: f64) -> f64 {
    const ERX: f64 = f64::from_bits(0x3feb_0ac1_6000_0000);
    const EFX: f64 = f64::from_bits(0x3fc0_6eba_8214_db69);
    const EFX8: f64 = f64::from_bits(0x3ff0_6eba_8214_db69);
    const PP: [f64; 5] = [
        f64::from_bits(0x3fc0_6eba_8214_db68),
        f64::from_bits(0xbfd4_cd7d_691c_b913),
        f64::from_bits(0xbf9d_2a51_dbd7_194f),
        f64::from_bits(0xbf77_a291_2366_68e4),
        f64::from_bits(0xbef8_ead6_1200_16ac),
    ];
    const QQ: [f64; 6] = [
        0.0,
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
        0.0,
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
        0.0,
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
        0.0,
        f64::from_bits(0x403e_568b_261d_5190),
        f64::from_bits(0x4074_5cae_221b_9f0a),
        f64::from_bits(0x4098_02eb_189d_5118),
        f64::from_bits(0x40a8_ffb7_688c_246a),
        f64::from_bits(0x40a3_f219_cedf_3be6),
        f64::from_bits(0x407d_a874_e79f_e763),
        f64::from_bits(0xc036_70e2_4271_2d62),
    ];
    const VERY_TINY: f64 = f64::from_bits(0x0080_0000_0000_0000); // 2.848094538889218e-306
    const SMALL: f64 = 1.0 / (1_u64 << 28) as f64;
    if x.is_nan() {
        return f64::NAN;
    }
    if x == f64::INFINITY {
        return 1.0;
    }
    if x == f64::NEG_INFINITY {
        return -1.0;
    }
    let sign = x < 0.0;
    let x = x.abs();
    if x < 0.84375 {
        let temp = if x < SMALL {
            if x < VERY_TINY {
                0.125 * (8.0 * x + EFX8 * x)
            } else {
                x + EFX * x
            }
        } else {
            let z = x * x;
            let r = PP[0] + z * (PP[1] + z * (PP[2] + z * (PP[3] + z * PP[4])));
            let s = 1.0 + z * (QQ[1] + z * (QQ[2] + z * (QQ[3] + z * (QQ[4] + z * QQ[5]))));
            let y = r / s;
            x + x * y
        };
        return if sign { -temp } else { temp };
    }
    if x < 1.25 {
        let s = x - 1.0;
        let p =
            PA[0] + s * (PA[1] + s * (PA[2] + s * (PA[3] + s * (PA[4] + s * (PA[5] + s * PA[6])))));
        let q =
            1.0 + s * (QA[1] + s * (QA[2] + s * (QA[3] + s * (QA[4] + s * (QA[5] + s * QA[6])))));
        return if sign { -ERX - p / q } else { ERX + p / q };
    }
    if x >= 6.0 {
        return if sign { -1.0 } else { 1.0 };
    }
    let s = 1.0 / (x * x);
    let (r, ss) = if x < 1.0 / 0.35 {
        (
            RA[0]
                + s * (RA[1]
                    + s * (RA[2]
                        + s * (RA[3] + s * (RA[4] + s * (RA[5] + s * (RA[6] + s * RA[7])))))),
            1.0 + s
                * (SA[1]
                    + s * (SA[2]
                        + s * (SA[3]
                            + s * (SA[4] + s * (SA[5] + s * (SA[6] + s * (SA[7] + s * SA[8]))))))),
        )
    } else {
        (
            RB[0] + s * (RB[1] + s * (RB[2] + s * (RB[3] + s * (RB[4] + s * (RB[5] + s * RB[6]))))),
            1.0 + s
                * (SB[1]
                    + s * (SB[2]
                        + s * (SB[3] + s * (SB[4] + s * (SB[5] + s * (SB[6] + s * SB[7])))))),
        )
    };
    // x to 20 bits, as Go cuts it.
    let z = f64::from_bits(x.to_bits() & 0xffff_ffff_0000_0000);
    let r = exp(-z * z - 0.5625) * exp((z - x) * (z + x) + r / ss);
    if sign {
        r / x - 1.0
    } else {
        1.0 - r / x
    }
}

#[cfg(feature = "force-fma")]
thread_local! {
    /// Which `math.Exp` path this thread's tests take, when set.
    static FORCE_FMA: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// Runs `f` with `math.Exp` on the given path, as Go runs it with or
/// without `GODEBUG=cpu.fma=off`. For tests.
#[cfg(feature = "force-fma")]
pub fn with_fma<T>(fma: bool, f: impl FnOnce() -> T) -> T {
    FORCE_FMA.with(|c| c.set(Some(fma)));
    let out = f();
    FORCE_FMA.with(|c| c.set(None));
    out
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

    fn bits_hex(x: f64) -> String {
        format!("{:016x}", x.to_bits())
    }

    /// The SHA-256 of n draws' bits, as the temporary Go test hashed them.
    fn draws(seed: u64, n: usize, mut f: impl FnMut(&mut Rand) -> f64) -> String {
        use sha2::{Digest, Sha256};
        let mut r = Rand::new(Pcg::new(seed, 99));
        let mut h = Sha256::new();
        for _ in 0..n {
            h.update(f(&mut r).to_bits().to_le_bytes());
        }
        h.finalize().iter().map(|b| format!("{b:02x}")).collect()
    }

    use crate::gorand::{Pcg, Rand};

    /// testdata/template_examples.json holds Go 1.27's own math on amd64,
    /// on both paths of `math.Exp`: 200,000 values each of Exp, Erf, Tanh,
    /// Pow and Log, and a million normal and exponential draws.
    #[test]
    #[cfg(target_arch = "x86_64")]
    fn math_as_go_works_it_out() {
        let d: serde_json::Value =
            serde_json::from_str(include_str!("../testdata/template_examples.json")).unwrap();
        for (mode, fma) in [("fma", true), ("nofma", false)] {
            let want = &d[mode];
            with_fma(fma, || {
                let n = 200_000;
                let check = |name: &str, got: String| {
                    assert_eq!(got, want[name].as_str().unwrap(), "{name} ({mode})");
                };
                check(
                    "exp",
                    draws(1, n, |r| exp((r.float64() * 2.0 - 1.0) * 750.0)),
                );
                check("exp_small", draws(2, n, |r| exp(r.norm_float64() * 3.0)));
                check("erf", draws(3, n, |r| erf(r.norm_float64() * 3.0)));
                check("tanh", draws(4, n, |r| tanh(r.norm_float64() * 3.0)));
                check("pow", draws(5, n, |r| pow(r.float64(), 1.3)));
                check("log", draws(6, n, |r| log(r.float64())));
                check("norm", draws(7, 1_000_000, Rand::norm_float64));
                check("expfloat", draws(8, 1_000_000, Rand::exp_float64));
                check(
                    "perm",
                    draws(9, 20_000, |r| {
                        let n = 1 + r.int_n(70);
                        r.perm(n)
                            .iter()
                            .enumerate()
                            .fold(0.0, |s, (i, v)| s + (i * v) as f64)
                    }),
                );
                let samples = &want["samples"];
                for (name, f) in [("exp", exp as fn(f64) -> f64), ("erf", erf), ("tanh", tanh)] {
                    let pairs: Vec<&str> = samples[name]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|v| v.as_str().unwrap())
                        .collect();
                    for p in pairs.chunks(2) {
                        let x = f64::from_bits(u64::from_str_radix(p[0], 16).unwrap());
                        assert_eq!(bits_hex(f(x)), p[1], "{name}({x}) ({mode})");
                    }
                }
            });
        }
    }

    #[test]
    fn pow_frexp_and_ldexp_at_the_edges() {
        assert_eq!(pow(0.0, 1.3), 0.0);
        assert_eq!(pow(2.0, 0.5), 2.0_f64.sqrt());
        assert!(pow(-8.0, 1.0 / 3.0).is_nan());
        assert_eq!(pow(2.0, 10.0), 1024.0);
        assert_eq!(pow(2.0, -2.0), 0.25);
        assert_eq!(frexp(8.0), (0.5, 4));
        assert_eq!(frexp(5e-324), (0.5, -1073));
        assert_eq!(ldexp(0.5, -1073), 5e-324);
        assert_eq!(ldexp(1.0, 2000), f64::INFINITY);
        assert_eq!(exp(f64::NEG_INFINITY), 0.0);
        assert_eq!(exp(1000.0), f64::INFINITY);
        assert!(exp(f64::NAN).is_nan());
        assert_eq!(exp(-1e10), 0.0);
        assert_eq!(erf(0.0), 0.0);
        assert_eq!(erf(7.0), 1.0);
        assert_eq!(tanh(50.0), 1.0);
    }
}
