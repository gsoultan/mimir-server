// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Cells as people write them: numbers with thousands apart, money and percent
//! signs, and yes-or-no words.
//!
//! Every cell of a table goes through here on its way to a model, most of them
//! written as a program writes them. Those make nothing on the way.

use std::borrow::Cow;

use crate::schema::go_lower;

/// The money signs a number may carry, before it or after it.
const MONEY: [&str; 19] = [
    "us$", "idr", "usd", "eur", "gbp", "jpy", "sgd", "myr", "aud", "rp.", "rp", "rm", "s$", "a$",
    "$", "€", "£", "¥", "₹",
];

/// The longest cell put in lower case without making a string.
const SHORT: usize = 12;

/// A short ASCII cell in lower case, written in `room`; `None` for any other.
fn lowered<'r>(v: &str, room: &'r mut [u8; SHORT]) -> Option<&'r str> {
    let low = room.get_mut(..v.len()).filter(|_| v.is_ascii())?;
    low.copy_from_slice(v.as_bytes());
    low.make_ascii_lowercase();
    std::str::from_utf8(low).ok()
}

/// Yes/no words as true or false.
pub fn yes_no(v: &str) -> Option<bool> {
    if v.len() > 12 {
        return None;
    }
    let v = v.trim();
    let said = |v: &str| match v {
        "yes" | "y" | "true" | "t" | "1" | "ya" | "iya" | "benar" => Some(true),
        "no" | "n" | "false" | "f" | "0" | "tidak" | "tdk" | "nggak" | "salah" => Some(false),
        _ => None,
    };
    match lowered(v, &mut [0; SHORT]) {
        Some(low) => said(low),
        None => said(&v.to_lowercase()),
    }
}

/// A number cell, as programs or people write it; never NaN or infinite.
pub fn parse_number(v: &str) -> Option<f64> {
    let v = v.trim();
    if v.is_empty() {
        return None;
    }
    let f = go_parse_float(v)
        .or_else(|| go_parse_float(&v.replace([',', ' ', '_'], "")))
        .or_else(|| number(v, false).and_then(|out| go_parse_float(&out)))?;
    f.is_finite().then_some(f)
}

/// Go's `strconv.ParseFloat(v, 64)`, finite results only: decimal
/// numbers as Rust reads them, and Go's hexadecimal ones (0x1p3).
pub fn go_parse_float(v: &str) -> Option<f64> {
    let (neg, body) = match v.as_bytes().first() {
        Some(b'-') => (true, &v[1..]),
        Some(b'+') => (false, &v[1..]),
        _ => (false, v),
    };
    if body.len() > 2 && (body.starts_with("0x") || body.starts_with("0X")) {
        let f = hex_float(&body[2..])?;
        return Some(if neg { -f } else { f });
    }
    if v.contains('_') {
        return None;
    }
    // Rust reads inf and nan too; Go reads them, then they are refused.
    let f: f64 = v.parse().ok()?;
    f.is_finite().then_some(f)
}

/// The part of a Go hexadecimal float after 0x: hex digits with a point,
/// then p and a power of two, which Go asks for.
fn hex_float(s: &str) -> Option<f64> {
    let (mant, exp) = s.split_once(['p', 'P'])?;
    let ok_underscores = |t: &str, first_ok: bool| {
        let b = t.as_bytes();
        !t.contains("__")
            && !t.ends_with('_')
            && (first_ok || !t.starts_with('_'))
            && !b
                .windows(2)
                .any(|w| (w[0] == b'_' && w[1] == b'.') || (w[0] == b'.' && w[1] == b'_'))
    };
    if !ok_underscores(mant, true) || !ok_underscores(exp, false) {
        return None;
    }
    let mant = mant.replace('_', "");
    let exp = exp.replace('_', "");
    let (whole, frac) = mant.split_once('.').unwrap_or((&mant, ""));
    if whole.is_empty() && frac.is_empty() {
        return None;
    }
    let mut m = 0f64;
    for c in whole.chars().chain(frac.chars()) {
        m = m * 16.0 + f64::from(c.to_digit(16)?);
    }
    let (eneg, edigits) = match exp.as_bytes().first() {
        Some(b'-') => (true, &exp[1..]),
        Some(b'+') => (false, &exp[1..]),
        _ => (false, exp.as_str()),
    };
    if edigits.is_empty() || !edigits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let e: i32 = edigits.parse().unwrap_or(i32::MAX);
    let e = if eneg { -e } else { e };
    let shift = 4 * i32::try_from(frac.len()).ok()?;
    let f = m * 2f64.powi(e.saturating_sub(shift));
    f.is_finite().then_some(f)
}

/// A number people wrote, as a program writes it. `comma` is the style with
/// the comma before the decimals.
pub fn number(v: &str, comma: bool) -> Option<Cow<'_, str>> {
    number_mark(v, comma).map(|(out, _)| out)
}

/// What a number cell shows of how its column is written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mark {
    /// The cell reads the same in either style, like 950.
    None = 0,
    /// Only the style with dots between thousands reads it well.
    Dots = 1,
    /// Only the usual style reads it well.
    Commas = 2,
    /// One dot before three digits, like 1.250.
    EitherDot = 3,
    /// One comma before three digits, like 1,250.
    EitherComma = 4,
}

/// The mark of a number that stays as it is: digits, with a dot among them
/// and a minus before them at most. `None` for any other cell, and for one
/// whose dot is between thousands.
fn stays(v: &str, comma: bool) -> Option<Mark> {
    let body = v.strip_prefix('-').unwrap_or(v);
    let (mut digits, mut dots) = (0usize, 0usize);
    for b in body.bytes() {
        match b {
            b'0'..=b'9' => digits += 1,
            b'.' => dots += 1,
            _ => return None,
        }
    }
    match dots {
        _ if digits == 0 => None,
        0 => Some(Mark::None),
        1 if !grouped(body, '.') => Some(Mark::Commas),
        1 if !comma => Some(Mark::EitherDot),
        _ => None,
    }
}

/// Go's `plain.Number` with the mark it gives.
pub fn number_mark(v: &str, comma: bool) -> Option<(Cow<'_, str>, Mark)> {
    let v = v.trim();
    if v.is_empty() {
        return None;
    }
    if let Some(mark) = stays(v, comma) {
        return Some((Cow::Borrowed(v), mark));
    }
    let (mut body, neg, mut touched) = strip(v);
    if body.is_empty() {
        return None;
    }
    let (mut dots, mut commas, mut gaps) = (0, 0, 0);
    for c in body.bytes() {
        match c {
            b'0'..=b'9' => {}
            b'.' => dots += 1,
            b',' => commas += 1,
            b' ' | b'\'' | b'_' => gaps += 1,
            _ => {
                if !touched {
                    if let Some(f) = go_parse_float(v) {
                        if f.is_finite() && !v.contains(['x', 'X']) {
                            return Some((Cow::Borrowed(v), Mark::None));
                        }
                    }
                }
                return None;
            }
        }
    }
    if gaps > 0 {
        let (whole, rest) = match body.find(['.', ',']) {
            Some(i) => (&body[..i], &body[i..]),
            None => (body.as_str(), ""),
        };
        let mut sep = ' ';
        for c in ['\'', '_'] {
            if whole.contains(c) {
                sep = c;
            }
        }
        if whole.matches(sep).count() != gaps || !grouped(whole, sep) || dots + commas > 1 {
            return None;
        }
        let b = format!("{}{}", whole.replace(sep, ""), rest.replacen(',', ".", 1));
        return valid(&b).then(|| (write(&b, neg, true, v), Mark::None));
    }
    let mut mark = Mark::None;
    if dots > 0 && commas > 0 {
        // The last one comes before the decimals.
        if body.rfind(',') > body.rfind('.') {
            let i = body.find(',')?;
            if commas > 1 || !grouped(&body[..i], '.') {
                return None;
            }
            body = format!("{}.{}", body[..i].replace('.', ""), &body[i + 1..]);
            mark = Mark::Dots;
        } else {
            let i = body.find('.')?;
            if dots > 1 || !grouped(&body[..i], ',') {
                return None;
            }
            body = format!("{}{}", body[..i].replace(',', ""), &body[i..]);
            mark = Mark::Commas;
        }
        touched = true;
    } else if dots > 1 {
        if !grouped(&body, '.') {
            return None;
        }
        body = body.replace('.', "");
        mark = Mark::Dots;
        touched = true;
    } else if commas > 1 {
        if !grouped(&body, ',') {
            return None;
        }
        body = body.replace(',', "");
        mark = Mark::Commas;
        touched = true;
    } else if dots == 1 {
        mark = Mark::Commas;
        if grouped(&body, '.') {
            mark = Mark::EitherDot;
            if comma {
                body = body.replacen('.', "", 1);
                touched = true;
            }
        }
    } else if commas == 1 {
        mark = Mark::Dots;
        if grouped(&body, ',') {
            mark = Mark::EitherComma;
        }
        touched = true;
        body = if mark == Mark::EitherComma && !comma {
            body.replacen(',', "", 1)
        } else {
            body.replacen(',', ".", 1)
        };
    }
    if !valid(&body) {
        return None;
    }
    Some((write(&body, neg, touched, v), mark))
}

/// Whether `v` in lower case is one of some `words`, all shorter than
/// [`SHORT`].
fn one_of(v: &str, words: impl Fn(&str) -> bool) -> bool {
    match lowered(v, &mut [0; SHORT]) {
        Some(low) => words(low),
        // Too long, unless letters like the Kelvin sign shrink in lower case.
        None => !v.is_ascii() && words(&go_lower(v)),
    }
}

/// A cell that says nothing is known.
pub fn empty(v: &str) -> bool {
    let v = v.trim();
    if v.len() > 9 || v.starts_with(|c: char| c.is_ascii_digit()) {
        return false;
    }
    one_of(v, |low| {
        matches!(
            low,
            "" | "-"
                | "--"
                | "---"
                | "\u{2014}"
                | "\u{2013}"
                | "null"
                | "(null)"
                | "<null>"
                | "\\n"
                | "n/a"
                | "#n/a"
                | "<na>"
                | "nan"
                | "nat"
                | "#null!"
                | "#value!"
                | "#ref!"
                | "#div/0!"
                | "#num!"
                | "#name?"
        )
    })
}

/// A word that says nothing is known in a column of numbers, dates or yes and
/// no.
pub fn empty_word(v: &str) -> bool {
    one_of(v.trim(), |low| {
        matches!(
            low,
            "none" | "na" | "nil" | "n.a." | "kosong" | "tidak ada" | "unknown" | "?"
        )
    })
}

/// V without the spaces tables pick up at its ends.
pub fn clean(v: &str) -> &str {
    let b = v.as_bytes();
    if b.first().is_some_and(u8::is_ascii) && b.last().is_some_and(u8::is_ascii) {
        return v.trim();
    }
    v.trim_matches([
        ' ', '\t', '\r', '\n', '\u{a0}', '\u{200b}', '\u{feff}', '\u{202f}',
    ])
}

/// Whether v is digits alone.
pub fn digits(v: &str) -> bool {
    !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit())
}

/// Whether body is digits with at most one dot.
pub fn valid(body: &str) -> bool {
    let mut n = 0;
    for b in body.bytes() {
        if b.is_ascii_digit() {
            n += 1;
        } else if b != b'.' {
            return false;
        }
    }
    n > 0 && body.matches('.').count() <= 1
}

/// Digits in groups apart by sep, three in the last one and two or three in
/// those before it; the first one to three digits, not starting with 0.
/// Without a sep, any digits will do.
pub fn grouped(v: &str, sep: char) -> bool {
    if !v.contains(sep) {
        return digits(v);
    }
    let mut parts = v.split(sep).enumerate().peekable();
    while let Some((i, p)) = parts.next() {
        let fits = match (i, parts.peek().is_none()) {
            (0, _) => p.len() <= 3 && !p.starts_with('0'),
            (_, true) => p.len() == 3,
            (_, false) => p.len() == 3 || p.len() == 2,
        };
        if !fits || !digits(p) {
            return false;
        }
    }
    true
}

/// Body with its sign. An untouched cell stays as written.
pub fn write<'a>(body: &str, neg: bool, touched: bool, was: &'a str) -> Cow<'a, str> {
    if !touched {
        return Cow::Borrowed(was);
    }
    let mut b = if body.starts_with('.') {
        format!("0{body}")
    } else {
        body.to_owned()
    };
    if b.ends_with('.') {
        b.pop();
    }
    // Three decimals after one to three digits could be thousands.
    if b.find('.').is_some_and(|i| i > 0) && grouped(&b, '.') {
        b.push('0');
    }
    if neg {
        b.insert(0, '-');
    }
    Cow::Owned(b)
}

/// The sign, the money and the percent sign taken off a number. touched is
/// whether what is left must be written anew.
pub fn strip(v: &str) -> (String, bool, bool) {
    let bytes = v.as_bytes();
    let starts = bytes.first().is_some_and(u8::is_ascii_digit);
    let ends = bytes.last().is_some_and(u8::is_ascii_digit);
    if starts && ends && !v.contains('\u{a0}') {
        return (v.to_owned(), false, false);
    }
    let mut b = v
        .replace(['\u{a0}', '\u{202f}'], " ")
        .replace('\u{2212}', "-")
        .replace('\u{2019}', "'")
        .trim()
        .to_owned();
    let mut touched = b != v;
    let mut neg = false;
    if b.len() > 2 && b.starts_with('(') && b.ends_with(')') {
        b = b[1..b.len() - 1].trim().to_owned();
        neg = true;
        touched = true;
    }
    let sign = |b: &mut String, neg: &mut bool, touched: &mut bool| {
        if b.is_empty() || *neg {
            return;
        }
        let by = b.as_bytes();
        if by[0] == b'-' {
            *b = b[1..].trim().to_owned();
            *neg = true;
        } else if by[0] == b'+' && by.len() > 1 && by[1] != b'0' && by.len() < 9 {
            // A longer one is a phone number.
            *b = b[1..].to_owned();
            *touched = true;
        }
    };
    sign(&mut b, &mut neg, &mut touched);
    let low = b.to_lowercase();
    for m in MONEY {
        if let Some(rest) = low.strip_prefix(m).filter(|r| !r.is_empty()) {
            if let Some(after) = b.get(b.len().saturating_sub(rest.len())..) {
                let t = after.trim();
                // Rp 15.000,- has no cents.
                let t = t.strip_suffix(",-").unwrap_or(t);
                let t = t.strip_suffix(".-").unwrap_or(t);
                b = t.to_owned();
                touched = true;
            }
            break;
        }
        if let Some(rest) = low.strip_suffix(m).filter(|r| !r.is_empty()) {
            if let Some(before) = b.get(..rest.len()) {
                b = before.trim().to_owned();
                touched = true;
            }
            break;
        }
    }
    sign(&mut b, &mut neg, &mut touched);
    if let Some(rest) = b.strip_suffix('%') {
        b = rest.trim().to_owned();
        touched = true;
    }
    if b.len() > 1 && b.ends_with('-') && !neg {
        // 500-, as SAP writes it.
        b.pop();
        neg = true;
        touched = true;
    }
    (b, neg, touched)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn numbers_read() {
        let all: serde_json::Value =
            serde_json::from_str(include_str!("../testdata/datasets.json")).unwrap();
        for n in all["numbers"].as_array().unwrap() {
            let v = n["V"].as_str().unwrap();
            let want = n["Ok"].as_bool().unwrap().then(|| n["F"].as_f64().unwrap());
            assert_eq!(parse_number(v), want, "{v:?}");
        }
    }
}
