// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The parts of Go's strconv excelize reads cells and attributes with,
//! errors written as Go writes them.

use crate::text::go_quote;

/// Why a number didn't parse, as Go's `*strconv.NumError` reads.
#[derive(Clone, Debug, PartialEq)]
pub enum NumErr {
    Syntax(String),
    Range(String),
}

impl NumErr {
    pub fn message(&self) -> &str {
        match self {
            NumErr::Syntax(m) | NumErr::Range(m) => m,
        }
    }
}

fn syntax(func: &str, s: &str) -> NumErr {
    NumErr::Syntax(format!(
        "strconv.{func}: parsing {}: invalid syntax",
        go_quote(s)
    ))
}

fn range(func: &str, s: &str) -> NumErr {
    NumErr::Range(format!(
        "strconv.{func}: parsing {}: value out of range",
        go_quote(s)
    ))
}

/// Go's `ParseUint(s, 10, bits)`, with the value Go returns on a range
/// error.
fn parse_uint(s: &str, bits: u32) -> Result<u64, (bool, u64)> {
    if s.is_empty() {
        return Err((false, 0));
    }
    let max: u64 = if bits >= 64 {
        u64::MAX
    } else {
        (1u64 << bits) - 1
    };
    let cutoff = u64::MAX / 10 + 1;
    let mut n: u64 = 0;
    for c in s.bytes() {
        if !c.is_ascii_digit() {
            return Err((false, 0));
        }
        let d = u64::from(c - b'0');
        if n >= cutoff {
            return Err((true, max));
        }
        n *= 10;
        match n.checked_add(d) {
            Some(n1) if n1 <= max => n = n1,
            _ => return Err((true, max)),
        }
    }
    Ok(n)
}

/// Go's `ParseInt(s, 10, bits)`; on a range error the clamped value.
pub fn parse_int_value(s: &str, bits: u32) -> Result<i64, (NumErr, i64)> {
    let func = "ParseInt";
    if s.is_empty() {
        return Err((syntax(func, s), 0));
    }
    let (neg, body) = match s.as_bytes().first() {
        Some(b'+') => (false, s.get(1..).unwrap_or_default()),
        Some(b'-') => (true, s.get(1..).unwrap_or_default()),
        _ => (false, s),
    };
    let un = match parse_uint(body, bits) {
        Ok(u) => u,
        Err((false, _)) => return Err((syntax(func, s), 0)),
        Err((true, _)) => u64::MAX,
    };
    let cutoff: u64 = 1u64 << (bits.clamp(1, 64) - 1);
    if !neg && un >= cutoff {
        return Err((
            range(func, s),
            i64::try_from(cutoff - 1).unwrap_or(i64::MAX),
        ));
    }
    if neg && un > cutoff {
        return Err((
            range(func, s),
            i64::try_from(cutoff).map(|c| -c).unwrap_or(i64::MIN),
        ));
    }
    let v = if neg {
        0i64.wrapping_sub_unsigned(un)
    } else {
        i64::try_from(un).unwrap_or(i64::MAX)
    };
    Ok(v)
}

/// Go's `ParseInt(s, 10, bits)`.
pub fn parse_int(s: &str, bits: u32) -> Result<i64, NumErr> {
    parse_int_value(s, bits).map_err(|(e, _)| e)
}

/// Go's `ParseUint(s, 10, bits)`.
pub fn parse_uint_err(s: &str, bits: u32) -> Result<u64, NumErr> {
    match parse_uint(s, bits) {
        Ok(v) => Ok(v),
        Err((false, _)) => Err(syntax("ParseUint", s)),
        Err((true, _)) => Err(range("ParseUint", s)),
    }
}

/// Go's `strconv.Atoi`, with the value it returns beside an error: 0
/// for a syntax error, the clamped value for a range error.
pub fn atoi(s: &str) -> (i64, Option<NumErr>) {
    let n = s.len();
    if n > 0 && n < 19 {
        let (neg, body) = match s.as_bytes().first() {
            Some(b'+') => (false, s.get(1..).unwrap_or_default()),
            Some(b'-') => (true, s.get(1..).unwrap_or_default()),
            _ => (false, s),
        };
        if body.is_empty() {
            return (0, Some(syntax("Atoi", s)));
        }
        let mut v: i64 = 0;
        for c in body.bytes() {
            if !c.is_ascii_digit() {
                return (0, Some(syntax("Atoi", s)));
            }
            v = v * 10 + i64::from(c - b'0');
        }
        return (if neg { -v } else { v }, None);
    }
    match parse_int_value(s, 64) {
        Ok(v) => (v, None),
        Err((NumErr::Syntax(_), v)) => (v, Some(syntax("Atoi", s))),
        Err((_, v)) => (v, Some(range("Atoi", s))),
    }
}

/// Go's `strconv.ParseBool`.
pub fn parse_bool(s: &str) -> Result<bool, NumErr> {
    match s {
        "1" | "t" | "T" | "TRUE" | "true" | "True" => Ok(true),
        "0" | "f" | "F" | "FALSE" | "false" | "False" => Ok(false),
        _ => Err(syntax("ParseBool", s)),
    }
}

/// Go's `special`: inf, infinity and nan, whole.
fn special(s: &str) -> Option<f64> {
    let (neg, signed, body) = match s.as_bytes().first() {
        Some(b'+') => (false, true, s.get(1..).unwrap_or_default()),
        Some(b'-') => (true, true, s.get(1..).unwrap_or_default()),
        _ => (false, false, s),
    };
    let l = body.to_ascii_lowercase();
    if l == "inf" || l == "infinity" {
        return Some(if neg {
            f64::NEG_INFINITY
        } else {
            f64::INFINITY
        });
    }
    if !signed && l == "nan" {
        return Some(f64::NAN);
    }
    None
}

/// Go's `strconv.ParseFloat(s, bits)`.
pub fn parse_float(s: &str, bits: u32) -> Result<f64, NumErr> {
    let func = "ParseFloat";
    if let Some(f) = special(s) {
        return Ok(f);
    }
    let body = s.strip_prefix(['+', '-']).unwrap_or(s);
    if s.contains('_') && !underscores_ok(body) {
        return Err(syntax(func, s));
    }
    let hex = body.get(..2).is_some_and(|p| p.eq_ignore_ascii_case("0x")) && body.len() > 2;
    let v = if hex {
        let digits = body.get(2..).unwrap_or_default();
        let v = hex_float(digits, bits).ok_or_else(|| syntax(func, s))?;
        if s.starts_with('-') {
            -v
        } else {
            v
        }
    } else {
        // Rust reads what Go reads, and inf and nan with a sign besides.
        let plain: String = s.chars().filter(|c| *c != '_').collect();
        let v = match bits {
            32 => plain.parse().map(|v: f32| f64::from(v)),
            _ => plain.parse(),
        };
        v.ok()
            .filter(|_| plain.contains(|c: char| c.is_ascii_digit()))
            .ok_or_else(|| syntax(func, s))?
    };
    if v.is_infinite() {
        return Err(range(func, s));
    }
    Ok(v)
}

/// Go's `underscoreOK`: underscores stand between digits, or after 0x.
fn underscores_ok(body: &str) -> bool {
    let b = body.as_bytes();
    let prefix = |c: u8| matches!(c.to_ascii_lowercase(), b'b' | b'o' | b'x');
    let based = b.first() == Some(&b'0') && b.get(1).is_some_and(|c| prefix(*c));
    let hex = based && b.get(1).is_some_and(|c| c.eq_ignore_ascii_case(&b'x'));
    let digit = |c: u8| c.is_ascii_digit() || hex && c.is_ascii_hexdigit();
    let rest = b.get(if based { 2 } else { 0 }..).unwrap_or_default();
    let mut last = if based { b'0' } else { b'^' };
    for c in rest {
        let now = match *c {
            c if digit(c) => b'0',
            b'_' => b'_',
            _ => b'!',
        };
        if (now == b'_' && last != b'0') || (now == b'!' && last == b'_') {
            return false;
        }
        last = now;
    }
    last != b'_'
}

/// A hexadecimal float after its 0x, rounded as Go's `atofHex` rounds it;
/// infinite when it is out of range, None when it doesn't read as one.
fn hex_float(s: &str, bits: u32) -> Option<f64> {
    let (digits, power) = s.split_once(['p', 'P'])?;
    let mut mantissa = 0u64;
    // How many digits the mantissa holds, and how many bits it is moved by.
    let (mut held, mut exp) = (0, 0i64);
    let (mut lost, mut point, mut any) = (false, false, false);
    for c in digits.chars().filter(|c| *c != '_') {
        if c == '.' && !point {
            point = true;
            continue;
        }
        let d = u64::from(c.to_digit(16)?);
        any = true;
        if held < 16 {
            mantissa = mantissa << 4 | d;
            held += u32::from(mantissa != 0);
            exp -= if point { 4 } else { 0 };
        } else {
            lost |= d != 0;
            exp += if point { 0 } else { 4 };
        }
    }
    if !any {
        return None;
    }
    let power: String = power.chars().filter(|c| *c != '_').collect();
    let places = power.strip_prefix(['+', '-']).unwrap_or(&power);
    if places.is_empty() || !places.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let size = places.parse().map_or(100_000, |p: i64| p.min(100_000));
    exp += if power.starts_with('-') { -size } else { size };
    if mantissa == 0 {
        return Some(0.0);
    }
    let v = rounded(mantissa, lost, exp, bits);
    Some(v)
}

/// `mantissa` times two to the `exp`, to the nearest float, ties to even;
/// `lost` says that it had more digits.
fn rounded(mantissa: u64, lost: bool, exp: i64, bits: u32) -> f64 {
    let (places, smallest, largest) = match bits {
        32 => (24, -149, 128),
        _ => (53, -1074, 1024),
    };
    let long = i64::from(64 - mantissa.leading_zeros());
    if exp + long > largest {
        return f64::INFINITY;
    }
    // How many of the lowest bits don't fit.
    let extra = (long - places).max(smallest - exp);
    let (mut kept, exp) = match u32::try_from(extra) {
        Err(_) | Ok(0) => (mantissa, exp),
        Ok(extra) if extra > 64 => return 0.0,
        Ok(extra) => {
            let kept = mantissa.checked_shr(extra).unwrap_or(0);
            let rest = mantissa << (64 - extra);
            let half = 1u64 << 63;
            let up = rest > half || rest == half && (lost || kept & 1 == 1);
            (kept + u64::from(up), exp + i64::from(extra))
        }
    };
    let mut exp = exp;
    while kept & 1 == 0 && kept != 0 {
        kept >>= 1;
        exp += 1;
    }
    let long = i64::from(64 - kept.leading_zeros());
    if kept != 0 && exp + long > largest {
        return f64::INFINITY;
    }
    // At most 53 bits, so what is left is exact.
    mimir_data::gomath::ldexp(kept as f64, exp)
}

/// Go's `FormatFloat(x, 'f', -1, 64)`.
pub fn format_f(x: f64) -> String {
    if x.is_nan() {
        return "NaN".into();
    }
    if x.is_infinite() {
        return if x > 0.0 { "+Inf" } else { "-Inf" }.into();
    }
    format!("{x}")
}

/// Go's `FormatFloat(x, 'G', prec, 64)` for a precision of 1 to 17.
pub fn format_g(x: f64, prec: usize) -> String {
    if x.is_nan() {
        return "NaN".into();
    }
    if x.is_infinite() {
        return if x > 0.0 { "+Inf" } else { "-Inf" }.into();
    }
    let prec = prec.max(1);
    let neg = x.is_sign_negative();
    // The digits, rounded to prec, and where the point goes.
    let (digits, dp): (Vec<u8>, i64) = if x == 0.0 {
        (Vec::new(), 0)
    } else {
        let e = format!("{:.*e}", prec - 1, x.abs());
        let (m, exp) = e.split_once('e').unwrap_or((&e, "0"));
        let exp: i64 = exp.parse().unwrap_or(0);
        let mut d: Vec<u8> = m.bytes().filter(u8::is_ascii_digit).collect();
        while d.last() == Some(&b'0') {
            d.pop();
        }
        (d, exp + 1)
    };
    let nd = i64::try_from(digits.len()).unwrap_or(0);
    let mut eprec = i64::try_from(prec).unwrap_or(17);
    if eprec > nd && nd >= dp {
        eprec = nd;
    }
    let exp = dp - 1;
    let mut out = String::new();
    if neg {
        out.push('-');
    }
    let digit = |i: i64| -> char {
        usize::try_from(i)
            .ok()
            .and_then(|i| digits.get(i))
            .map_or('0', |&c| char::from(c))
    };
    if exp < -4 || exp >= eprec {
        let p = i64::try_from(prec).unwrap_or(17).min(nd);
        // fmtE with p-1 digits after the point.
        out.push(if nd == 0 { '0' } else { digit(0) });
        if p - 1 > 0 {
            out.push('.');
            for i in 1..p {
                out.push(digit(i));
            }
        }
        out.push('E');
        let e = if nd == 0 { 0 } else { dp - 1 };
        out.push(if e < 0 { '-' } else { '+' });
        let a = e.unsigned_abs();
        if a < 10 {
            out.push('0');
        }
        out.push_str(&a.to_string());
        return out;
    }
    let mut p = i64::try_from(prec).unwrap_or(17);
    if p > dp {
        p = nd;
    }
    let frac = (p - dp).max(0);
    // fmtF: the integer part, then frac digits.
    if dp > 0 {
        for i in 0..dp {
            out.push(digit(i));
        }
    } else {
        out.push('0');
    }
    if frac > 0 {
        out.push('.');
        for i in 0..frac {
            out.push(digit(dp + i));
        }
    }
    out
}

/// excelize's `isNumeric`: whether s is a number, and its precision
/// (the digits of its plain form, a minus sign counted).
pub fn is_numeric(s: &str) -> Option<(usize, f64)> {
    if s.contains('_') {
        return None;
    }
    let f = parse_float(s, 64).ok()?;
    let plain = format_f(f);
    Some((plain.len() - plain.matches('.').count(), f))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn formats_floats_as_go_does() {
        for (x, p, want) in [
            (1_234_567_890_123.0, 10, "1.23456789E+12"),
            (1_234_567_890_123.0, 15, "1234567890123"),
            (0.123_456_789_012_3, 10, "0.123456789"),
            (1e21, 10, "1E+21"),
            (123_456_789_012.5, 10, "1.23456789E+11"),
            (123_456_789_012.5, 15, "123456789012.5"),
            (1e-5, 10, "1E-05"),
            (99_999_999_995.0, 10, "1E+11"),
            (9_999_999_999.5, 10, "1E+10"),
            (9_999_999_999.5, 15, "9999999999.5"),
            (0.000_012_345_678_901, 10, "1.23456789E-05"),
            (0.000_012_345_678_901, 15, "1.2345678901E-05"),
            (0.0, 10, "0"),
            (-12_345_678_901.0, 10, "-1.23456789E+10"),
            (100.0, 15, "100"),
            (0.0001, 15, "0.0001"),
        ] {
            assert_eq!(format_g(x, p), want, "{x} {p}");
        }
        assert_eq!(format_f(1e21), "1000000000000000000000");
        assert_eq!(format_f(f64::INFINITY), "+Inf");
        assert_eq!(format_f(-0.0), "-0");
    }

    /// What Go's ParseFloat says of each, for 64 and for 32 bits.
    #[test]
    fn parses_odd_floats_as_go_parses_them() {
        let refused = |s: &str, bits| parse_float(s, bits).unwrap_err();
        for (s, v, w) in [
            ("1_000", 1e3, 1e3),
            ("1_0.5_0e1_0", 1.05e11, 105_000_001_536.0),
            ("0_1", 1.0, 1.0),
            ("0x1_0p0", 16.0, 16.0),
            ("0x_1p0", 1.0, 1.0),
            ("0x1p0_1", 2.0, 2.0),
            ("0x1p-1075", 0.0, 0.0),
            ("0x1.8p-1075", 5e-324, 0.0),
            ("0x1.00000000000008p0", 1.0, 1.0),
            ("0x1.000000000000081p0", 1.000_000_000_000_000_2, 1.0),
            ("0x1.00000000000018p0", 1.000_000_000_000_000_4, 1.0),
            (
                "0x0.0000000000001p4",
                3.552_713_678_800_501e-15,
                3.552_713_678_800_501e-15,
            ),
            (
                "0x123456789abcdef01p0",
                2.098_829_547_942_064_5e19,
                2.098_829_598_763_935_3e19,
            ),
            ("-0x1.8p1", -3.0, -3.0),
        ] {
            assert_eq!(parse_float(s, 64), Ok(v), "{s}");
            assert_eq!(parse_float(s, 32), Ok(w), "{s}");
        }
        for s in [
            "_1",
            "1_",
            "1__0",
            "1_e5",
            "1e_5",
            "0x1",
            "0x",
            "0x1p",
            "0x.p1",
            "0b1",
            "0x1.2.3p1",
            "+nan",
            "--1",
            "0x-1p1",
            ".",
            "",
        ] {
            assert!(matches!(refused(s, 64), NumErr::Syntax(_)), "{s}");
        }
        for s in ["0x1p1024", "0x1.fffffffffffff8p1023", "0x1p99999999999"] {
            assert!(matches!(refused(s, 64), NumErr::Range(_)), "{s}");
        }
    }

    #[test]
    fn parses_as_go_parses() {
        assert_eq!(parse_float("NaN", 64).map(f64::is_nan), Ok(true));
        assert_eq!(parse_float("-inf", 64), Ok(f64::NEG_INFINITY));
        assert_eq!(parse_float("Infinity", 64), Ok(f64::INFINITY));
        assert!(matches!(parse_float("+nan", 64), Err(NumErr::Syntax(_))));
        assert_eq!(parse_float("0x1p3", 64), Ok(8.0));
        assert_eq!(parse_float("+.5e1", 64), Ok(5.0));
        assert_eq!(parse_float("1e39", 64), Ok(1e39));
        assert!(matches!(parse_float("1e39", 32), Err(NumErr::Range(_))));
        assert_eq!(parse_float("5.", 64), Ok(5.0));
        assert_eq!(
            parse_float("1e400", 64).unwrap_err().message(),
            "strconv.ParseFloat: parsing \"1e400\": value out of range"
        );
        assert_eq!(parse_float("1e-400", 64), Ok(0.0));
        assert_eq!(
            parse_float(" 1", 64).unwrap_err().message(),
            "strconv.ParseFloat: parsing \" 1\": invalid syntax"
        );
        assert_eq!(atoi("12"), (12, None));
        assert_eq!(atoi("x").0, 0);
        assert_eq!(atoi("99999999999999999999").0, i64::MAX);
        assert_eq!(atoi("-99999999999999999999").0, i64::MIN);
        assert_eq!(
            atoi("x").1.unwrap().message(),
            "strconv.Atoi: parsing \"x\": invalid syntax"
        );
        assert_eq!(parse_int("-128", 8), Ok(-128));
        assert!(matches!(parse_int("128", 8), Err(NumErr::Range(_))));
        assert!(matches!(parse_int("+", 64), Err(NumErr::Syntax(_))));
        assert_eq!(parse_bool("True"), Ok(true));
        assert_eq!(
            parse_bool("yes").unwrap_err().message(),
            "strconv.ParseBool: parsing \"yes\": invalid syntax"
        );
        assert_eq!(is_numeric("1_0"), None);
        assert_eq!(is_numeric("-5"), Some((2, -5.0)));
        assert_eq!(is_numeric("inf").map(|n| n.0), Some(4));
    }
}
