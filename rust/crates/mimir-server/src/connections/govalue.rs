// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Values as Go's `time` and `fmt` packages write them, which is how a
//! database's times and arrays have always stood in the CSV a model learns
//! from: a time as RFC 3339, a PostgreSQL array as `[a b <nil>]`. What
//! models learned stays what later rows look like.

use std::sync::LazyLock;
use std::time::Duration;

use super::json::{self, Json};
use crate::visits::zone::Zone;

const DAY: i64 = 86400;
/// 1 January 2000, where PostgreSQL counts from.
const PG_EPOCH: i64 = 946_684_800;
const MICROS: i64 = 1_000_000;

/// The server's own zone, read once: Go's `time.Local`.
pub(super) fn here() -> &'static Zone {
    static HERE: LazyLock<Zone> = LazyLock::new(Zone::here);
    &HERE
}

/// A day in years, months and days, any number of years from now.
pub(super) fn civil(days: i64) -> (i64, i64, i64) {
    // Counted from 1 March of year 0, in eras of 400 years.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let of_era = z.rem_euclid(146_097);
    let year = (of_era - of_era / 1460 + of_era / 36_524 - of_era / 146_096) / 365;
    let of_year = of_era - (365 * year + year / 4 - year / 100);
    let shifted = (5 * of_year + 2) / 153;
    let day = of_year - (153 * shifted + 2) / 5 + 1;
    let month = if shifted < 10 {
        shifted + 3
    } else {
        shifted - 9
    };
    (year + era * 400 + i64::from(month <= 2), month, day)
}

/// The day a date is, in days since 1 January 1970. A month or day outside
/// its range counts on from the ones before, as in Go's `time.Date`.
pub(super) fn day_number(year: i64, month: i64, day: i64) -> i64 {
    let months = year * 12 + month - 1;
    let (year, month) = (months.div_euclid(12), months.rem_euclid(12) + 1);
    let year = year - i64::from(month <= 2);
    let era = year.div_euclid(400);
    let of_era = year.rem_euclid(400);
    let shifted = (month + 9) % 12;
    let of_year = (153 * shifted + 2) / 5 + day - 1;
    era * 146_097 + of_era * 365 + of_era / 4 - of_era / 100 + of_year - 719_468
}

/// The date and the time of day `off` seconds east of UTC, with `between`
/// them.
fn date_and_time(unix: i64, off: i64, between: char) -> String {
    let local = unix + off;
    let (year, month, day) = civil(local.div_euclid(DAY));
    let s = local.rem_euclid(DAY);
    let sign = if year < 0 { "-" } else { "" };
    format!(
        "{sign}{:04}-{month:02}-{day:02}{between}{:02}:{:02}:{:02}",
        year.abs(),
        s / 3600,
        s / 60 % 60,
        s % 60
    )
}

/// An offset's sign, hours and minutes.
fn offset(off: i64) -> (char, i64, i64) {
    let minutes = off / 60;
    let sign = if minutes < 0 { '-' } else { '+' };
    (sign, minutes.abs() / 60, minutes.abs() % 60)
}

/// Go's `time.RFC3339`: whole seconds, Z for UTC.
pub(super) fn rfc3339(unix: i64, off: i64) -> String {
    let clock = date_and_time(unix, off, 'T');
    if off == 0 {
        return clock + "Z";
    }
    let (sign, hours, minutes) = offset(off);
    format!("{clock}{sign}{hours:02}:{minutes:02}")
}

/// Go's `Time.String`.
fn time_string(unix: i64, micros: i64, off: i64, name: &str) -> String {
    let clock = date_and_time(unix, off, ' ');
    let part = fraction(micros);
    let (sign, hours, minutes) = offset(off);
    format!("{clock}{part} {sign}{hours:02}{minutes:02} {name}")
}

/// A second's millionths, without zeros at the end; nothing for none.
fn fraction(micros: i64) -> String {
    if micros == 0 {
        return String::new();
    }
    format!(".{micros:06}").trim_end_matches('0').to_owned()
}

fn wrong_size() -> String {
    "the database sent a value of the wrong size".to_owned()
}

fn be32(raw: &[u8]) -> Result<i32, String> {
    let b = raw.try_into().map_err(|_| wrong_size())?;
    Ok(i32::from_be_bytes(b))
}

fn be64(raw: &[u8]) -> Result<i64, String> {
    let b = raw.try_into().map_err(|_| wrong_size())?;
    Ok(i64::from_be_bytes(b))
}

/// A PostgreSQL date or time.
enum Moment {
    /// Infinity, as PostgreSQL writes it.
    Endless(&'static str),
    /// Seconds since 1970 began and the millionths after them.
    At(i64, i64),
}

/// A date's four bytes.
fn date(raw: &[u8]) -> Result<Moment, String> {
    Ok(match be32(raw)? {
        i32::MAX => Moment::Endless("infinity"),
        i32::MIN => Moment::Endless("-infinity"),
        days => Moment::At(i64::from(days) * DAY + PG_EPOCH, 0),
    })
}

/// A timestamp's eight bytes.
fn timestamp(raw: &[u8]) -> Result<Moment, String> {
    Ok(match be64(raw)? {
        i64::MAX => Moment::Endless("infinity"),
        i64::MIN => Moment::Endless("-infinity"),
        m => Moment::At(m.div_euclid(MICROS) + PG_EPOCH, m.rem_euclid(MICROS)),
    })
}

/// A PostgreSQL date or timestamp column's value, shown in `zone`.
pub(super) fn pg_time(raw: &[u8], zone: &Zone) -> Result<String, String> {
    let moment = if raw.len() == 4 {
        date(raw)?
    } else {
        timestamp(raw)?
    };
    Ok(match moment {
        Moment::Endless(s) => s.to_owned(),
        Moment::At(unix, _) => rfc3339(unix, zone.offset(unix).0),
    })
}

/// A date or timestamp inside an array.
fn time_element(moment: Moment, zone: &Zone) -> String {
    match moment {
        Moment::Endless(s) => s.to_owned(),
        Moment::At(unix, micros) => {
            let (off, name) = zone.offset(unix);
            time_string(unix, micros, off, name)
        }
    }
}

/// A time of day, as PostgreSQL writes it.
fn time_of_day(raw: &[u8]) -> Result<String, String> {
    let micros = be64(raw)?;
    let (s, part) = (micros / MICROS, micros % MICROS);
    let clock = format!("{:02}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60);
    Ok(clock + &fraction(part))
}

/// An interval inside an array: Go's duration (`26h0m0s`), or PostgreSQL's
/// own words when it has months or is longer than a duration can be.
fn interval(raw: &[u8]) -> Result<String, String> {
    let (micros, rest) = raw.split_at_checked(8).ok_or_else(wrong_size)?;
    let (days, months) = rest.split_at_checked(4).ok_or_else(wrong_size)?;
    let (micros, days, months) = (be64(micros)?, be32(days)?, be32(months)?);
    let nanos = i128::from(micros) * 1000 + i128::from(days) * i128::from(DAY) * 1_000_000_000;
    match i64::try_from(nanos) {
        Ok(nanos) if months == 0 => Ok(duration(nanos)),
        _ => Ok(interval_words(micros, days, months)),
    }
}

/// Go's `Duration.String`.
fn duration(nanos: i64) -> String {
    let sign = if nanos < 0 { "-" } else { "" };
    let size = mimir_data::gofmt::duration(Duration::from_nanos(nanos.unsigned_abs()));
    format!("{sign}{size}")
}

/// An interval as PostgreSQL writes it: `1 year 2 mons -3 days +04:05:06`.
fn interval_words(micros: i64, days: i32, months: i32) -> String {
    let mut parts = Vec::new();
    let mut after_negative = false;
    for (n, unit) in [(months / 12, "year"), (months % 12, "mon"), (days, "day")] {
        if n == 0 {
            continue;
        }
        let plus = if after_negative && n > 0 { "+" } else { "" };
        let many = if n == 1 { "" } else { "s" };
        parts.push(format!("{plus}{n} {unit}{many}"));
        after_negative = n < 0;
    }
    if micros != 0 || parts.is_empty() {
        let sign = match micros {
            i64::MIN..0 => "-",
            _ if after_negative => "+",
            _ => "",
        };
        let size = micros.unsigned_abs();
        let (s, part) = (size / 1_000_000, size % 1_000_000);
        let part = fraction(i64::try_from(part).unwrap_or(0));
        parts.push(format!(
            "{sign}{:02}:{:02}:{:02}{part}",
            s / 3600,
            s / 60 % 60,
            s % 60
        ));
    }
    parts.join(" ")
}

/// The shortest digits with an exponent, as Go writes them: 1e+21, 1.5e-07.
pub(super) fn with_exponent(x: f64, bits: u32) -> (String, i32) {
    let e = if bits == 32 {
        format!("{:e}", x as f32)
    } else {
        format!("{x:e}")
    };
    let (digits, exponent) = e.split_once('e').unwrap_or((&e, "0"));
    let exponent: i32 = exponent.parse().unwrap_or(0);
    let sign = if exponent < 0 { '-' } else { '+' };
    let text = format!("{digits}e{sign}{:02}", exponent.unsigned_abs());
    (text, exponent)
}

/// A number as Go's `%v` writes it: an exponent from a million up.
fn plain_float(x: f64, bits: u32) -> String {
    if x.is_nan() {
        return "NaN".to_owned();
    }
    if x.is_infinite() {
        return if x > 0.0 { "+Inf" } else { "-Inf" }.to_owned();
    }
    let (text, exponent) = with_exponent(x, bits);
    if x != 0.0 && !(-4..6).contains(&exponent) {
        return text;
    }
    if bits == 32 {
        format!("{}", x as f32)
    } else {
        format!("{x}")
    }
}

/// A list of bytes: `[104 105]`.
fn bytes(raw: &[u8]) -> String {
    let all: Vec<String> = raw.iter().map(u8::to_string).collect();
    format!("[{}]", all.join(" "))
}

/// The deepest JSON written: each level takes some of the stack.
const DEEPEST_JSON: usize = 1000;

/// A JSON value as `%v` writes what Go's encoding/json makes of it. None
/// when lists hold lists too deep.
fn json_value(v: &Json, deep: usize, out: &mut String) -> Option<()> {
    let deep = deep.checked_sub(1)?;
    match v {
        Json::Null => out.push_str("<nil>"),
        Json::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Json::Number(s) | Json::Text(s) => out.push_str(s),
        Json::List(items) => {
            out.push('[');
            for (i, v) in items.iter().enumerate() {
                if i > 0 {
                    out.push(' ');
                }
                json_value(v, deep, out)?;
            }
            out.push(']');
        }
        Json::Object(fields) => {
            out.push_str("map[");
            for (i, (name, v)) in fields.iter().enumerate() {
                if i > 0 {
                    out.push(' ');
                }
                out.push_str(name);
                out.push(':');
                json_value(v, deep, out)?;
            }
            out.push(']');
        }
    }
    Some(())
}

/// A JSON element of an array.
fn json_element(raw: &[u8]) -> Result<String, String> {
    let mut out = String::new();
    json_value(&json::decode(raw)?, DEEPEST_JSON, &mut out)
        .ok_or_else(|| "a JSON value has too many lists inside lists".to_owned())?;
    Ok(out)
}

/// The element type of an array type Go's driver takes apart. The others
/// stand in the CSV as PostgreSQL writes them, `{a,b}`.
fn element_type(array: u32) -> Option<u32> {
    Some(match array {
        1000 => 16,        // bool
        1001 => 17,        // bytea
        1016 => 20,        // int8
        1005 => 21,        // int2
        1007 => 23,        // int4
        1028 => 26,        // oid
        1021 => 700,       // float4
        1022 => 701,       // float8
        1182 => 1082,      // date
        1183 => 1083,      // time
        1115 => 1114,      // timestamp
        1185 => 1184,      // timestamptz
        1187 => 1186,      // interval
        2951 => 2950,      // uuid
        199 => 114,        // json
        3807 => 3802,      // jsonb
        1003 | 1009 => 25, // name, text
        1014 | 1015 => 25, // char, varchar
        _ => return None,
    })
}

/// One element of an array; `here` is the server's own zone.
fn element(oid: u32, raw: &[u8], here: &Zone) -> Result<String, String> {
    Ok(match oid {
        16 => match raw {
            [b] => (*b != 0).to_string(),
            _ => return Err(wrong_size()),
        },
        17 | 2950 => bytes(raw),
        20 => be64(raw)?.to_string(),
        21 => match raw {
            [a, b] => i16::from_be_bytes([*a, *b]).to_string(),
            _ => return Err(wrong_size()),
        },
        23 => be32(raw)?.to_string(),
        26 => be32(raw)?.cast_unsigned().to_string(),
        700 => plain_float(f32::from_bits(be32(raw)?.cast_unsigned()).into(), 32),
        701 => plain_float(f64::from_bits(be64(raw)?.cast_unsigned()), 64),
        1082 => time_element(date(raw)?, &Zone::utc()),
        1083 => time_of_day(raw)?,
        1114 => time_element(timestamp(raw)?, &Zone::utc()),
        1184 => time_element(timestamp(raw)?, here),
        1186 => interval(raw)?,
        114 => json_element(raw)?,
        // A version byte comes first.
        3802 => json_element(raw.get(1..).unwrap_or(&[]))?,
        _ => String::from_utf8_lossy(raw).into_owned(),
    })
}

/// PostgreSQL's own limit.
const MAX_DIMS: usize = 6;

/// Takes a number off the front of `rest`.
fn take(rest: &mut &[u8]) -> Option<i32> {
    let (n, after) = rest.split_first_chunk::<4>()?;
    *rest = after;
    Some(i32::from_be_bytes(*n))
}

/// An element's bytes, none for NULL.
type Element<'a> = Option<&'a [u8]>;

/// An array's shape and its elements: Go's `parseArray`.
/// The sizes are what the server says, so nothing is made of them before
/// its bytes are seen to be there: an element takes four at least.
fn parts(raw: &[u8]) -> Option<(Vec<usize>, Vec<Element<'_>>)> {
    let mut rest = raw;
    let dims = usize::try_from(take(&mut rest)?).ok()?;
    let (_nulls, _type) = (take(&mut rest)?, take(&mut rest)?);
    if dims > MAX_DIMS {
        return None;
    }
    let mut sizes = Vec::with_capacity(dims);
    let mut total = usize::from(dims > 0);
    for _ in 0..dims {
        let size = usize::try_from(take(&mut rest)?).ok()?;
        let _first = take(&mut rest)?;
        total = total.checked_mul(size)?;
        if size == 0 || total > raw.len() {
            return None;
        }
        sizes.push(size);
    }
    if total > rest.len() / 4 {
        return None;
    }
    let mut elements = Vec::with_capacity(total);
    for _ in 0..total {
        let Ok(length) = usize::try_from(take(&mut rest)?) else {
            elements.push(None);
            continue;
        };
        let (one, after) = rest.split_at_checked(length)?;
        rest = after;
        elements.push(Some(one));
    }
    Some((sizes, elements))
}

/// Writes lists inside lists by the array's shape.
fn nest(out: &mut String, elements: &[String], sizes: &[usize]) {
    let Some((&size, inner)) = sizes.split_first().filter(|(_, inner)| !inner.is_empty()) else {
        out.push('[');
        for (i, e) in elements.iter().enumerate() {
            if i > 0 {
                out.push(' ');
            }
            out.push_str(e);
        }
        return out.push(']');
    };
    out.push('[');
    let stride = (elements.len() / size.max(1)).max(1);
    for (i, part) in elements.chunks(stride).enumerate() {
        if i > 0 {
            out.push(' ');
        }
        nest(out, part, inner);
    }
    out.push(']');
}

/// A PostgreSQL array of type `oid` as Go writes the list its driver makes
/// of it: `[1 2 <nil>]`, `[[a b] [c d]]`, times with a zone shown in `here`.
/// None for a type it doesn't take apart.
pub(super) fn array(oid: u32, raw: &[u8], here: &Zone) -> Option<Result<String, String>> {
    let of = element_type(oid)?;
    let Some((sizes, elements)) = parts(raw) else {
        return Some(Err("the database sent an array that can't be read".into()));
    };
    let texts: Result<Vec<String>, String> = elements
        .into_iter()
        .map(|e| e.map_or_else(|| Ok("<nil>".to_owned()), |raw| element(of, raw, here)))
        .collect();
    Some(texts.map(|texts| {
        let mut out = String::new();
        nest(&mut out, &texts, &sizes);
        out
    }))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::visits::zone::{find, Found};

    /// testdata/pg_values.json holds values as PostgreSQL sent them and
    /// what Go's driver and `fmt` made of each on a server in Jakarta.
    #[test]
    fn values_as_go_wrote_them() {
        let Found::Zone(jakarta) = find("Asia/Jakarta") else {
            panic!("no Jakarta");
        };
        let all: Vec<serde_json::Value> =
            serde_json::from_str(include_str!("../../testdata/pg_values.json")).unwrap();
        for v in &all {
            let (sql, want) = (v["sql"].as_str().unwrap(), v["want"].as_str().unwrap());
            let raw = unhex(v["raw"].as_str().unwrap());
            let oid = u32::try_from(v["oid"].as_u64().unwrap()).unwrap();
            let got = match oid {
                1184 => pg_time(&raw, &jakarta).unwrap(),
                1082 | 1114 => pg_time(&raw, &Zone::utc()).unwrap(),
                _ => match array(oid, &raw, &jakarta) {
                    Some(written) => written.unwrap(),
                    // Sent as text, and left as it came.
                    None => String::from_utf8(raw).unwrap(),
                },
            };
            assert_eq!(got, want, "{sql}");
        }
    }

    fn unhex(s: &str) -> Vec<u8> {
        s.as_bytes()
            .chunks(2)
            .map(|b| u8::from_str_radix(std::str::from_utf8(b).unwrap(), 16).unwrap())
            .collect()
    }

    /// Any byte changed or cut off gives a value or a refusal.
    #[test]
    fn broken_arrays_are_refused() {
        let all: Vec<serde_json::Value> =
            serde_json::from_str(include_str!("../../testdata/pg_values.json")).unwrap();
        for v in &all {
            let raw = unhex(v["raw"].as_str().unwrap());
            let oid = u32::try_from(v["oid"].as_u64().unwrap()).unwrap();
            for at in 0..raw.len() {
                let _ = array(oid, &raw[..at], &Zone::utc());
                let _ = pg_time(&raw[..at], &Zone::utc());
                for b in [0, 1, 0x7f, 0xff] {
                    let mut broken = raw.clone();
                    broken[at] = b;
                    let _ = array(oid, &broken, &Zone::utc());
                }
            }
        }
        // A billion elements said to be in 20 bytes.
        let raw = [
            0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 23, 0x3f, 0, 0, 0, 0, 0, 0, 1,
        ];
        assert!(array(1007, &raw, &Zone::utc()).unwrap().is_err());
        let deep = format!("{}1{}", "[".repeat(5000), "]".repeat(5000));
        assert!(json_element(deep.as_bytes()).is_err());
    }

    #[test]
    fn days_and_dates_agree() {
        assert_eq!(civil(0), (1970, 1, 1));
        assert_eq!(civil(-719_528), (0, 1, 1));
        for day in (-2_000_000..3_000_000).step_by(317) {
            let (y, m, d) = civil(day);
            assert_eq!(day_number(y, m, d), day);
        }
        // Months and days outside a year count on.
        assert_eq!(civil(day_number(2024, 0, 0)), (2023, 11, 30));
        assert_eq!(civil(day_number(2024, 13, 32)), (2025, 2, 1));
    }
}
