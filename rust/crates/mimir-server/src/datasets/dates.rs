// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Dates as tables write them: Go's `plain.Date` (31 Desember 2026,
//! 12/31/2026, spreadsheet day numbers, Unix seconds) and
//! `schema.ParseDate`, read with Go's own layouts.

use super::gotime::{self, parse, GoTime, Tok, Tok::*};
use crate::plain::digits;

/// Go's `plain.Style`, for dates.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Style {
    #[default]
    Usual,
    Comma,
    MonthFirst,
    Serial,
    Unix,
}

impl Style {
    pub fn of(s: &str) -> Style {
        match s {
            "comma" => Style::Comma,
            "month_first" => Style::MonthFirst,
            "serial" => Style::Serial,
            "unix" => Style::Unix,
            _ => Style::Usual,
        }
    }
}

/// Go's `plain.Order`: what a date cell shows of which comes first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Order {
    Any = 0,
    DayFirst = 1,
    MonthSecond = 2,
    Either = 3,
}

/// `schema.DateLayouts`, in Go's order.
const LAYOUTS: [&[Tok]; 13] = [
    gotime::RFC3339,
    &[
        LongYear,
        Lit("-"),
        ZeroMonth,
        Lit("-"),
        ZeroDay,
        Lit("T"),
        Hour,
        Lit(":"),
        ZeroMinute,
        Lit(":"),
        ZeroSecond,
    ],
    &[
        LongYear,
        Lit("-"),
        ZeroMonth,
        Lit("-"),
        ZeroDay,
        Lit("T"),
        Hour,
        Lit(":"),
        ZeroMinute,
    ],
    &[
        LongYear,
        Lit("-"),
        ZeroMonth,
        Lit("-"),
        ZeroDay,
        Lit(" "),
        Hour,
        Lit(":"),
        ZeroMinute,
        Lit(":"),
        ZeroSecond,
    ],
    &[
        LongYear,
        Lit("-"),
        ZeroMonth,
        Lit("-"),
        ZeroDay,
        Lit(" "),
        Hour,
        Lit(":"),
        ZeroMinute,
    ],
    &[LongYear, Lit("-"), ZeroMonth, Lit("-"), ZeroDay],
    &[LongYear, Lit("/"), ZeroMonth, Lit("/"), ZeroDay],
    &[LongYear, Lit("-"), ZeroMonth],
    &[LongYear, Lit("/"), ZeroMonth],
    &[ZeroDay, Lit("."), ZeroMonth, Lit("."), LongYear],
    &[Month, Lit(" "), LongYear],
    &[LongMonth, Lit(" "), LongYear],
    &[Day, Lit(" "), Month, Lit(" "), LongYear],
];

/// plain's `clockLayouts`.
const CLOCKS: [&[Tok]; 7] = [
    &[Hour, Lit(":"), ZeroMinute, Lit(":"), ZeroSecond],
    &[Hour, Lit(":"), ZeroMinute],
    &[
        Hour12,
        Lit(":"),
        ZeroMinute,
        Lit(":"),
        ZeroSecond,
        Lit(" "),
        Pm,
    ],
    &[Hour12, Lit(":"), ZeroMinute, Lit(" "), Pm],
    &[Hour12, Lit(":"), ZeroMinute, Lit(":"), ZeroSecond, Pm],
    &[Hour12, Lit(":"), ZeroMinute, Pm],
    &[Hour, Lit("."), ZeroMinute, Lit("."), ZeroSecond],
];

/// Go's `parseLayouts`: v read with the first layout that reads it.
fn parse_layouts(v: &str) -> Option<GoTime> {
    let v = v.trim();
    let b = v.as_bytes();
    if b.len() < 6 {
        return None;
    }
    let c = b[0] | 0x20;
    if !(b[0].is_ascii_digit() || c.is_ascii_lowercase()) {
        return None;
    }
    LAYOUTS.iter().find_map(|l| parse(l, v))
}

/// Go's `schema.ParseDate`: a date or time cell in any way a table may
/// write one, the day first in 05/12/2026.
pub fn parse_date(v: &str) -> Option<GoTime> {
    if let Some(t) = parse_layouts(v) {
        return Some(t);
    }
    if !v.contains(['/', '-', '.', ' ']) {
        return None;
    }
    let (out, _) = date(v, Style::Usual)?;
    parse_layouts(&out)
}

/// Go's `schema.IsPlainDate`: a date written year first.
pub fn is_plain_date(v: &str) -> bool {
    let b = v.as_bytes();
    if b.len() < 7 || b[4] != b'-' {
        return false;
    }
    parse_layouts(v).is_some()
}

fn num(v: &str) -> i64 {
    if v.is_empty() {
        return -1;
    }
    v.parse().unwrap_or(-1)
}

/// Go's `plain.Date`: a date cell written in style s, with a time or
/// without, as 2026-12-31 or 2026-12-31T08:30:00 (with the zone when it
/// has one); a month alone is 2026-12.
pub fn date(v: &str, s: Style) -> Option<(String, Order)> {
    let v = v.trim();
    if v.len() < 5 || v.len() > 48 {
        return None;
    }
    match s {
        Style::Serial => {
            if let Some(t) = serial_date(v) {
                return Some((t, Order::Any));
            }
        }
        Style::Unix => {
            if let Some(t) = unix_date(v) {
                return Some((t, Order::Any));
            }
        }
        _ => {}
    }
    if v.len() == 8 && digits(v) {
        let t = day_string(num(&v[..4]), num(&v[4..6]), num(&v[6..]))?;
        return Some((t, Order::Any));
    }
    let (day, clock) = split_time(v);
    let (out, order) = day_of(day, s)?;
    if clock.is_empty() || out.len() < 10 {
        return clock.is_empty().then_some((out, order));
    }
    let c = clock_of(clock)?;
    Some((format!("{out}T{c}"), order))
}

/// Go's `splitTime`: where a date cell's time starts.
fn split_time(v: &str) -> (&str, &str) {
    let b = v.as_bytes();
    if b.len() > 11 && (b[10] == b'T' || b[10] == b't') && b[4] == b'-' {
        if let (Some(d), Some(c)) = (v.get(..10), v.get(11..)) {
            return (d, c);
        }
    }
    let Some(i) = v.find(':') else {
        return (v, "");
    };
    let Some(j) = v[..i].rfind(' ') else {
        return (v, "");
    };
    (v[..j].trim_end_matches([' ', ',']), &v[j + 1..])
}

/// Go's `clockOf`: a time of day, with its zone when it has one.
fn clock_of(v: &str) -> Option<String> {
    let mut v = v.trim().to_owned();
    let mut zone = String::new();
    let up = v.to_ascii_uppercase();
    for (z, as_) in [
        ("UTC", "Z"),
        ("GMT", "Z"),
        ("WIB", "+07:00"),
        ("WITA", "+08:00"),
        ("WIT", "+09:00"),
        ("Z", "Z"),
    ] {
        if let Some(rest) = up.strip_suffix(z) {
            v = v.get(..rest.len())?.trim().to_owned();
            zone = as_.to_owned();
            break;
        }
    }
    if zone.is_empty() {
        if let Some(i) = v.rfind(['+', '-']).filter(|&i| i > 0) {
            let z = v[i + 1..].replace(':', "");
            if !digits(&z) || z.len() != 2 && z.len() != 4 {
                return None;
            }
            let z4 = format!("{z}00");
            zone = format!("{}{}:{}", &v[i..=i], &z[..2], &z4[2..4]);
            v = v[..i].trim().to_owned();
        }
    }
    if let Some(i) = v.rfind('.').filter(|&i| i > 0) {
        if v.matches(':').count() == 2 {
            if !digits(&v[i + 1..]) {
                return None;
            }
            v.truncate(i);
        }
    }
    let v = v.to_ascii_uppercase();
    CLOCKS
        .iter()
        .find_map(|l| parse(l, &v))
        .map(|t| format!("{}{zone}", t.clock()))
}

/// plain's `months`.
fn month_named(p: &str) -> i64 {
    match crate::datasets::schema::go_lower(p).as_str() {
        "jan" | "january" | "januari" => 1,
        "feb" | "february" | "februari" | "pebruari" | "peb" => 2,
        "mar" | "march" | "maret" => 3,
        "apr" | "april" => 4,
        "may" | "mei" => 5,
        "jun" | "june" | "juni" => 6,
        "jul" | "july" | "juli" => 7,
        "aug" | "august" | "agustus" | "agu" | "ags" | "agt" | "agust" => 8,
        "sep" | "sept" | "september" => 9,
        "oct" | "october" | "okt" | "oktober" => 10,
        "nov" | "november" | "nop" | "nopember" => 11,
        "dec" | "december" | "des" | "desember" => 12,
        _ => 0,
    }
}

/// plain's `days`: weekdays, which may come before a date.
fn is_day_name(p: &str) -> bool {
    matches!(
        crate::datasets::schema::go_lower(p).as_str(),
        "mon"
            | "tue"
            | "wed"
            | "thu"
            | "fri"
            | "sat"
            | "sun"
            | "monday"
            | "tuesday"
            | "wednesday"
            | "thursday"
            | "friday"
            | "saturday"
            | "sunday"
            | "senin"
            | "selasa"
            | "rabu"
            | "kamis"
            | "jumat"
            | "jum'at"
            | "sabtu"
            | "minggu"
            | "sen"
            | "sel"
            | "rab"
            | "kam"
            | "jum"
            | "sab"
            | "min"
            | "ahad"
    )
}

/// Go's `dayOf`: the date part of a cell.
fn day_of(v: &str, s: Style) -> Option<(String, Order)> {
    let mut parts: Vec<&str> = v
        .split(['/', '-', '.', ' ', ','])
        .filter(|p| !p.is_empty())
        .collect();
    if parts.len() == 4 && is_day_name(parts[0]) {
        parts.remove(0);
    }
    let n = parts.len();
    if !(2..=3).contains(&n) || !same_marks(v) {
        return None;
    }
    let month = |p: &str| -> i64 {
        if p.as_bytes().first().is_some_and(u8::is_ascii_digit) || p.len() > 12 {
            return 0;
        }
        month_named(p)
    };
    if n == 2 {
        // A month: 12/2026, 2026-12, Des 2026.
        let (mut m, mut y) = (parts[0], parts[1]);
        if m.len() == 4 && digits(m) {
            std::mem::swap(&mut m, &mut y);
        }
        let mut mm = month(m);
        if mm == 0 && digits(m) && m.len() <= 2 {
            mm = num(m);
        }
        if !(1..=12).contains(&mm)
            || y.len() != 4
            || !digits(y)
            || !in_years(num(y))
            || v.contains(['.', ','])
        {
            return None;
        }
        return Some((format!("{y}-{}", two(mm)), Order::Any));
    }
    let (a, b, c) = (parts[0], parts[1], parts[2]);
    let m = month(b);
    if m > 0 {
        // 31 Desember 2026, 31-Dec-26.
        return day_string(year(c), m, short(a)).map(|t| (t, Order::Any));
    }
    let m = month(a);
    if m > 0 {
        // December 31, 2026.
        return day_string(
            year(c),
            m,
            short(b.trim_end_matches(['s', 't', 'n', 'd', 'r', 'h'])),
        )
        .map(|t| (t, Order::Any));
    }
    if !digits(a) || !digits(b) || !digits(c) || v.contains([' ', ',']) {
        return None;
    }
    if a.len() == 4 {
        // 2026-12-31.
        return day_string(num(a), short(b), short(c)).map(|t| (t, Order::Any));
    }
    let (mut x, mut y, z) = (short(a), short(b), year(c));
    let mut order = Order::Either;
    if x > 12 && y > 12 || x < 1 || y < 1 {
        return None;
    } else if x > 12 {
        order = Order::DayFirst;
    } else if y > 12 {
        order = Order::MonthSecond;
    } else if x == y {
        order = Order::Any;
    }
    if order == Order::MonthSecond || order == Order::Either && s == Style::MonthFirst {
        std::mem::swap(&mut x, &mut y);
    }
    day_string(z, y, x).map(|t| (t, order))
}

/// Go's `sameMarks`: the marks between a date's parts are ones a date
/// has.
fn same_marks(v: &str) -> bool {
    let (slash, dash, dot) = (
        v.matches('/').count(),
        v.matches('-').count(),
        v.matches('.').count(),
    );
    (slash == 0 || dash == 0 && dot == 0) && (dash == 0 || dot == 0)
}

/// Go's `short`: a day or month of one or two digits, else -1.
fn short(v: &str) -> i64 {
    if v.len() > 2 || !digits(v) {
        return -1;
    }
    num(v)
}

/// Go's `year`: four digits, or two (26 is 2026, 85 is 1985).
fn year(v: &str) -> i64 {
    if !digits(v) {
        return -1;
    }
    let n = num(v);
    match v.len() {
        4 => n,
        2 if n < 70 => 2000 + n,
        2 => 1900 + n,
        _ => -1,
    }
}

fn in_years(y: i64) -> bool {
    (1800..2200).contains(&y) || y == 9999 || y == 1
}

fn two(n: i64) -> String {
    format!("{n:02}")
}

/// Go's `date`: a day that exists, as 2026-12-31.
fn day_string(y: i64, m: i64, d: i64) -> Option<String> {
    if !in_years(y) || !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    let m = u32::try_from(m).ok()?;
    let d = u32::try_from(d).ok()?;
    if d > gotime::days_in(m, y) {
        return None;
    }
    Some(format!("{y:04}-{m:02}-{d:02}"))
}

/// Go's `plain.SerialDate`: a spreadsheet's day number, 1954 to 2119.
pub fn serial_date(v: &str) -> Option<String> {
    let b = v.as_bytes();
    if b.len() < 5 || !(b'1'..=b'9').contains(&b[0]) {
        return None;
    }
    let f = crate::datasets::schema::go_float(v)?;
    if !(20000.0..80000.0).contains(&f) {
        return None;
    }
    let day = f.trunc();
    let part = f - day;
    let base = gotime::days_from_civil(1899, 12, 30);
    let t = gotime::from_unix((base + day as i64) * 86400, 0);
    if part < 1.0 / 86400.0 {
        return Some(t.date_only());
    }
    let secs = (part * 86400.0).round() as i64;
    Some(gotime::from_unix(t.unix() + secs, 0).date_time())
}

/// Go's `plain.UnixDate`: seconds or milliseconds since 1970, from 2001.
pub fn unix_date(v: &str) -> Option<String> {
    let b = v.as_bytes();
    if b.len() < 10 || !(b'1'..=b'9').contains(&b[0]) {
        return None;
    }
    let mut f = crate::datasets::schema::go_float(v)?;
    const FROM: f64 = 978_307_200.0;
    const TO: f64 = 4_102_444_800.0;
    if (FROM..TO).contains(&f) {
    } else if (FROM * 1000.0..TO * 1000.0).contains(&f) {
        f /= 1000.0;
    } else {
        return None;
    }
    Some(gotime::from_unix(f as i64, 0).date_time())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;

    /// testdata/tables.json holds the Go code's own answers.
    #[test]
    fn dates_read_as_go_reads_them() {
        let all: serde_json::Value =
            serde_json::from_str(include_str!("../../testdata/tables.json")).unwrap();
        let styles = [
            ("usual", Style::Usual),
            ("comma", Style::Comma),
            ("month_first", Style::MonthFirst),
            ("serial", Style::Serial),
            ("unix", Style::Unix),
        ];
        let mut bad = Vec::new();
        for c in all["dates"].as_array().unwrap() {
            let v = c["V"].as_str().unwrap();
            for (name, s) in styles {
                let got = match date(v, s) {
                    Some((o, ord)) => format!("{o}|{}|true", ord as i32),
                    None => "|0|false".to_owned(),
                };
                let want = c["Out"][name].as_str().unwrap();
                let same = if want.ends_with("|false") {
                    got == "|0|false"
                } else {
                    got == want
                };
                if !same {
                    bad.push(format!("{v:?} {name}: {got} want {want}"));
                }
            }
            let t = parse_date(v);
            if t.is_some() != c["OK"].as_bool().unwrap() {
                bad.push(format!("{v:?}: parse {t:?}"));
            }
            if let Some(t) = t {
                let want = (
                    c["Unix"].as_i64().unwrap_or(0),
                    c["Nanos"].as_i64().unwrap_or(0),
                    c["Offset"].as_i64().unwrap_or(0),
                    c["Year"].as_f64().unwrap(),
                );
                let got = (t.unix(), i64::from(t.nsec), t.offset, t.year_of());
                if got != want {
                    bad.push(format!("{v:?}: {got:?} want {want:?}"));
                }
            }
            if is_plain_date(v) != c["Plain"].as_bool().unwrap() {
                bad.push(format!("{v:?}: plain"));
            }
        }
        assert!(bad.is_empty(), "{} differ:\n{}", bad.len(), bad.join("\n"));
    }
}
