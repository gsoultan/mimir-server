// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! A table as people bring it, put in plain form as internal/tidy's `Read`
//! does: commas between cells, numbers and dates written one way, nothing
//! for a missing value. The company's days off are read with no earlier
//! columns known (`tidy.Options{}`); a benchmark's uploaded rows with the
//! columns of the dataset they test (`training.Tidy`). With it the parts
//! of internal/plain, internal/schema, encoding/csv and time.Parse it
//! stands on, each as the Go code does it.

use std::collections::HashMap;
use std::sync::OnceLock;

use chrono::{Datelike, Duration, NaiveDate, TimeZone, Utc};
use regex::Regex;

use crate::plain::{go_parse_float, yes_no};

// ---------------------------------------------------------------------
// encoding/csv

/// Go's `csv.ParseError`, as its `Error` writes it.
#[derive(Clone, Debug, PartialEq)]
pub struct ParseError {
    start_line: usize,
    line: usize,
    column: usize,
    quote: bool,
}

impl std::fmt::Display for ParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let why = if self.quote {
            "extraneous or missing \" in quoted-field"
        } else {
            "bare \" in non-quoted-field"
        };
        if self.start_line != self.line {
            write!(
                f,
                "record on line {}; parse error on line {}, column {}: {why}",
                self.start_line, self.line, self.column
            )
        } else {
            write!(
                f,
                "parse error on line {}, column {}: {why}",
                self.line, self.column
            )
        }
    }
}

/// Go's `csv.Reader` with `FieldsPerRecord` -1 and no `LazyQuotes`.
pub struct Reader<'a> {
    rest: &'a [u8],
    comma: char,
    trim_leading_space: bool,
    num_line: usize,
}

fn length_nl(b: &[u8]) -> usize {
    usize::from(b.last() == Some(&b'\n'))
}

/// The first rune of `b`, as Go's `nextRune`.
fn next_rune(b: &[u8]) -> Option<char> {
    let n = b.len().min(4);
    (1..=n).find_map(|i| {
        std::str::from_utf8(&b[..i])
            .ok()
            .and_then(|s| s.chars().next())
    })
}

/// Go's `unicode.IsSpace`.
fn is_space(c: char) -> bool {
    c.is_whitespace()
}

impl<'a> Reader<'a> {
    pub fn new(b: &'a [u8], comma: char, trim_leading_space: bool) -> Reader<'a> {
        Reader {
            rest: b,
            comma,
            trim_leading_space,
            num_line: 0,
        }
    }

    /// Go's `readLine`: the next line with \r\n as \n, a \r at the very end
    /// dropped; `None` at the end.
    fn read_line(&mut self) -> Option<Vec<u8>> {
        if self.rest.is_empty() {
            self.num_line += 1;
            return None;
        }
        let (line, rest) = match self.rest.iter().position(|&c| c == b'\n') {
            Some(i) => self.rest.split_at(i + 1),
            None => (self.rest, &[][..]),
        };
        self.rest = rest;
        let mut line = line.to_vec();
        if line.last() != Some(&b'\n') && line.last() == Some(&b'\r') {
            line.pop();
        }
        self.num_line += 1;
        let n = line.len();
        if n >= 2 && line[n - 2] == b'\r' && line[n - 1] == b'\n' {
            line.truncate(n - 1);
            line[n - 2] = b'\n';
        }
        Some(line)
    }

    fn leading_space(line: &[u8]) -> Option<usize> {
        let s = String::from_utf8_lossy(line);
        if s.len() != line.len() {
            // Not UTF-8: count bytes as Go decodes them, one bad byte at a time.
            let mut i = 0;
            while i < line.len() {
                match next_rune(&line[i..]) {
                    Some(c) if is_space(c) => i += c.len_utf8(),
                    _ => return Some(i),
                }
            }
            return None;
        }
        s.char_indices()
            .find(|(_, c)| !is_space(*c))
            .map(|(i, _)| i)
    }

    /// Go's `Read`: a record, `Ok(None)` at the end, or the first error.
    pub fn read(&mut self) -> Result<Option<Vec<String>>, ParseError> {
        let mut line = loop {
            match self.read_line() {
                None => return Ok(None),
                Some(l) if l.len() == length_nl(&l) => continue,
                Some(l) => break l,
            }
        };
        let comma_len = self.comma.len_utf8();
        let rec_line = self.num_line;
        let mut fields: Vec<Vec<u8>> = Vec::new();
        let mut pos_line = self.num_line;
        let mut col = 1usize;
        let mut off = 0usize;
        'field: loop {
            if self.trim_leading_space {
                let cur = &line[off..];
                let i = match Self::leading_space(cur) {
                    Some(i) => i,
                    None => {
                        col -= length_nl(cur);
                        cur.len()
                    }
                };
                off += i;
                col += i;
            }
            let cur = &line[off..];
            if cur.first() != Some(&b'"') {
                let mut buf = [0u8; 4];
                let comma = self.comma.encode_utf8(&mut buf).as_bytes();
                let i = cur.windows(comma.len()).position(|w| w == comma);
                let field = match i {
                    Some(i) => &cur[..i],
                    None => &cur[..cur.len() - length_nl(cur)],
                };
                if let Some(j) = field.iter().position(|&c| c == b'"') {
                    return Err(ParseError {
                        start_line: rec_line,
                        line: self.num_line,
                        column: col + j,
                        quote: false,
                    });
                }
                fields.push(field.to_vec());
                match i {
                    Some(i) => {
                        off += i + comma_len;
                        col += i + comma_len;
                        continue 'field;
                    }
                    None => break 'field,
                }
            }
            // A quoted field.
            let mut buf = Vec::new();
            off += 1;
            col += 1;
            loop {
                let cur = &line[off..];
                if let Some(i) = cur.iter().position(|&c| c == b'"') {
                    buf.extend_from_slice(&cur[..i]);
                    off += i + 1;
                    col += i + 1;
                    let after = &line[off..];
                    let rn = next_rune(after);
                    if rn == Some('"') {
                        buf.push(b'"');
                        off += 1;
                        col += 1;
                    } else if rn == Some(self.comma) {
                        off += comma_len;
                        col += comma_len;
                        fields.push(buf);
                        continue 'field;
                    } else if length_nl(after) == after.len() {
                        fields.push(buf);
                        break 'field;
                    } else {
                        return Err(ParseError {
                            start_line: rec_line,
                            line: self.num_line,
                            column: col - 1,
                            quote: true,
                        });
                    }
                } else if !cur.is_empty() {
                    buf.extend_from_slice(cur);
                    col += cur.len();
                    match self.read_line() {
                        Some(l) => {
                            line = l;
                            off = 0;
                            if !line.is_empty() {
                                pos_line += 1;
                                col = 1;
                            }
                        }
                        None => {
                            line = Vec::new();
                            off = 0;
                        }
                    }
                } else {
                    return Err(ParseError {
                        start_line: rec_line,
                        line: pos_line,
                        column: col,
                        quote: true,
                    });
                }
            }
        }
        Ok(Some(
            fields
                .into_iter()
                .map(|f| String::from_utf8_lossy(&f).into_owned())
                .collect(),
        ))
    }
}

/// Go's `csv.Writer` with a comma between fields and \n after each record.
pub fn write_record(out: &mut String, record: &[String]) {
    for (n, field) in record.iter().enumerate() {
        if n > 0 {
            out.push(',');
        }
        if !needs_quotes(field) {
            out.push_str(field);
            continue;
        }
        out.push('"');
        for c in field.chars() {
            if c == '"' {
                out.push_str("\"\"");
            } else {
                out.push(c);
            }
        }
        out.push('"');
    }
    out.push('\n');
}

fn needs_quotes(field: &str) -> bool {
    if field.is_empty() {
        return false;
    }
    if field == "\\." {
        return true;
    }
    if field
        .bytes()
        .any(|c| matches!(c, b'\n' | b'\r' | b'"' | b','))
    {
        return true;
    }
    field.chars().next().is_some_and(is_space)
}

/// A header and rows as Go's `csv.Writer` writes them (`dbsource.Result.CSV`).
pub fn write_csv(columns: &[String], rows: &[Vec<String>]) -> Vec<u8> {
    let mut out = String::new();
    write_record(&mut out, columns);
    for r in rows {
        write_record(&mut out, r);
    }
    out.into_bytes()
}

// ---------------------------------------------------------------------
// time.Parse, for the layouts the days off are read with

#[derive(Clone, Copy, PartialEq)]
pub enum Tok {
    Lit(&'static str),
    /// 2006
    Year,
    /// 01
    ZeroMonth,
    /// 1
    NumMonth,
    /// 02
    ZeroDay,
    /// 2
    Day,
    /// 15
    Hour,
    /// 3
    Hour12,
    /// 04
    Minute,
    /// 05
    Second,
    /// PM
    Pm,
    /// Z07:00
    ColonZone,
    /// .999999
    Frac9,
}

/// What a layout read: the date and the time as written.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Parsed {
    pub year: i32,
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub min: u32,
    pub sec: u32,
}

fn digit(s: &[u8], i: usize) -> bool {
    s.get(i).is_some_and(u8::is_ascii_digit)
}

fn getnum(s: &[u8], fixed: bool) -> Option<(u32, &[u8])> {
    if !digit(s, 0) {
        return None;
    }
    if !digit(s, 1) {
        if fixed {
            return None;
        }
        return Some((u32::from(s[0] - b'0'), &s[1..]));
    }
    Some((
        u32::from(s[0] - b'0') * 10 + u32::from(s[1] - b'0'),
        &s[2..],
    ))
}

fn cutspace(mut s: &[u8]) -> &[u8] {
    while s.first() == Some(&b' ') {
        s = &s[1..];
    }
    s
}

/// Go's `skip`: a space in the layout takes any run of spaces.
fn skip<'v>(mut value: &'v [u8], prefix: &str) -> Option<&'v [u8]> {
    let mut prefix = prefix.as_bytes();
    while let Some(&p) = prefix.first() {
        if p == b' ' {
            if value.first().is_some_and(|&c| c != b' ') {
                return None;
            }
            prefix = cutspace(prefix);
            value = cutspace(value);
            continue;
        }
        if value.first() != Some(&p) {
            return None;
        }
        prefix = &prefix[1..];
        value = &value[1..];
    }
    Some(value)
}

fn days_in(month: u32, year: i32) -> u32 {
    match month {
        2 if year % 4 == 0 && (year % 100 != 0 || year % 400 == 0) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// `time.Parse(layout, value)`, when it reads without an error.
pub fn parse(layout: &[Tok], value: &str) -> Option<Parsed> {
    let mut v = value.as_bytes();
    let (mut year, mut month, mut day) = (0i32, 0u32, 0u32);
    let (mut hour, mut min, mut sec) = (0u32, 0u32, 0u32);
    let (mut has_month, mut has_day) = (false, false);
    let (mut pm, mut am) = (false, false);
    for (i, tok) in layout.iter().enumerate() {
        match *tok {
            Tok::Lit(s) => v = skip(v, s)?,
            Tok::Year => {
                if v.len() < 4 || !digit(v, 0) || !v[..4].iter().all(u8::is_ascii_digit) {
                    return None;
                }
                year = std::str::from_utf8(&v[..4]).ok()?.parse().ok()?;
                v = &v[4..];
            }
            Tok::ZeroMonth | Tok::NumMonth => {
                let (m, rest) = getnum(v, *tok == Tok::ZeroMonth)?;
                if !(1..=12).contains(&m) {
                    return None;
                }
                (month, has_month, v) = (m, true, rest);
            }
            Tok::ZeroDay | Tok::Day => {
                let (d, rest) = getnum(v, *tok == Tok::ZeroDay)?;
                (day, has_day, v) = (d, true, rest);
            }
            Tok::Hour => {
                let (h, rest) = getnum(v, false)?;
                if h >= 24 {
                    return None;
                }
                (hour, v) = (h, rest);
            }
            Tok::Hour12 => {
                let (h, rest) = getnum(v, false)?;
                if h > 12 {
                    return None;
                }
                (hour, v) = (h, rest);
            }
            Tok::Minute => {
                let (m, rest) = getnum(v, true)?;
                if m >= 60 {
                    return None;
                }
                (min, v) = (m, rest);
            }
            Tok::Second => {
                let (s, rest) = getnum(v, true)?;
                if s >= 60 {
                    return None;
                }
                (sec, v) = (s, rest);
                // Parts of a second the layout doesn't name are read too.
                if v.len() >= 2
                    && (v[0] == b'.' || v[0] == b',')
                    && digit(v, 1)
                    && layout.get(i + 1) != Some(&Tok::Frac9)
                {
                    let mut n = 2;
                    while digit(v, n) {
                        n += 1;
                    }
                    v = &v[n..];
                }
            }
            Tok::Frac9 => {
                if v.len() >= 2 && (v[0] == b'.' || v[0] == b',') && digit(v, 1) {
                    let mut n = 1;
                    while digit(v, n) {
                        n += 1;
                    }
                    v = &v[n..];
                }
            }
            Tok::Pm => {
                if v.len() < 2 {
                    return None;
                }
                match &v[..2] {
                    b"PM" => pm = true,
                    b"AM" => am = true,
                    _ => return None,
                }
                v = &v[2..];
            }
            Tok::ColonZone => {
                if v.first() == Some(&b'Z') {
                    v = &v[1..];
                    continue;
                }
                if v.len() < 6 || v[3] != b':' {
                    return None;
                }
                let (hr, _) = getnum(&v[1..3], true)?;
                let (mm, _) = getnum(&v[4..6], true)?;
                if hr > 24 || mm > 60 || (v[0] != b'+' && v[0] != b'-') {
                    return None;
                }
                v = &v[6..];
            }
        }
    }
    if !v.is_empty() {
        return None;
    }
    if pm && hour < 12 {
        hour += 12;
    } else if am && hour == 12 {
        hour = 0;
    }
    if !has_month {
        month = 1;
    }
    if !has_day {
        day = 1;
    }
    if day < 1 || day > days_in(month, year) {
        return None;
    }
    Some(Parsed {
        year,
        month,
        day,
        hour,
        min,
        sec,
    })
}

/// Go's layouts, as tokens.
pub mod layouts {
    use super::Tok::{self, *};

    pub const DATE_ONLY: &[Tok] = &[Year, Lit("-"), ZeroMonth, Lit("-"), ZeroDay];
    pub const RFC3339: &[Tok] = &[
        Year,
        Lit("-"),
        ZeroMonth,
        Lit("-"),
        ZeroDay,
        Lit("T"),
        Hour,
        Lit(":"),
        Minute,
        Lit(":"),
        Second,
        ColonZone,
    ];
    pub const DATE_TIME: &[Tok] = &[
        Year,
        Lit("-"),
        ZeroMonth,
        Lit("-"),
        ZeroDay,
        Lit(" "),
        Hour,
        Lit(":"),
        Minute,
        Lit(":"),
        Second,
    ];
    pub const T_SECONDS: &[Tok] = &[
        Year,
        Lit("-"),
        ZeroMonth,
        Lit("-"),
        ZeroDay,
        Lit("T"),
        Hour,
        Lit(":"),
        Minute,
        Lit(":"),
        Second,
    ];
    pub const T_MINUTES: &[Tok] = &[
        Year,
        Lit("-"),
        ZeroMonth,
        Lit("-"),
        ZeroDay,
        Lit("T"),
        Hour,
        Lit(":"),
        Minute,
    ];
    pub const SPACE_MINUTES: &[Tok] = &[
        Year,
        Lit("-"),
        ZeroMonth,
        Lit("-"),
        ZeroDay,
        Lit(" "),
        Hour,
        Lit(":"),
        Minute,
    ];
    pub const DATE_TIME_FRAC: &[Tok] = &[
        Year,
        Lit("-"),
        ZeroMonth,
        Lit("-"),
        ZeroDay,
        Lit(" "),
        Hour,
        Lit(":"),
        Minute,
        Lit(":"),
        Second,
        Frac9,
    ];
    pub const YEAR_MONTH: &[Tok] = &[Year, Lit("-"), ZeroMonth];
    pub const SLASHED: &[Tok] = &[Year, Lit("/"), ZeroMonth, Lit("/"), ZeroDay];
    pub const DAY_SLASH: &[Tok] = &[ZeroDay, Lit("/"), ZeroMonth, Lit("/"), Year];
    pub const SHORT_DAY_SLASH: &[Tok] = &[Day, Lit("/"), NumMonth, Lit("/"), Year];
    pub const DAY_DASH: &[Tok] = &[ZeroDay, Lit("-"), ZeroMonth, Lit("-"), Year];

    /// plain's `clockLayouts`.
    pub const CLOCKS: [&[Tok]; 7] = [
        &[Hour, Lit(":"), Minute, Lit(":"), Second],
        &[Hour, Lit(":"), Minute],
        &[Hour12, Lit(":"), Minute, Lit(":"), Second, Lit(" "), Pm],
        &[Hour12, Lit(":"), Minute, Lit(" "), Pm],
        &[Hour12, Lit(":"), Minute, Lit(":"), Second, Pm],
        &[Hour12, Lit(":"), Minute, Pm],
        &[Hour, Lit("."), Minute, Lit("."), Second],
    ];

    /// schema's `DateLayouts` that begin with a year and a dash, the ones
    /// `IsPlainDate` can match.
    pub const PLAIN_DATES: [&[Tok]; 7] = [
        RFC3339,
        T_SECONDS,
        T_MINUTES,
        DATE_TIME,
        SPACE_MINUTES,
        DATE_ONLY,
        YEAR_MONTH,
    ];
}

// ---------------------------------------------------------------------
// internal/schema

/// Go's `schema.IsPlainDate`: a date written year first.
pub fn is_plain_date(v: &str) -> bool {
    if v.len() < 7 || v.as_bytes()[4] != b'-' {
        return false;
    }
    let v = v.trim();
    if v.len() < 6 {
        return false;
    }
    let c = v.as_bytes()[0];
    if !(c.is_ascii_digit() || (c | 0x20).is_ascii_lowercase()) {
        return false;
    }
    layouts::PLAIN_DATES.iter().any(|l| parse(l, v).is_some())
}

fn re(cell: &'static OnceLock<Option<Regex>>, pattern: &str) -> Option<&'static Regex> {
    cell.get_or_init(|| Regex::new(pattern).ok()).as_ref()
}

/// Go's `schema.IDName`: a column that names things rather than counts.
pub fn id_name(name: &str) -> bool {
    static ID: OnceLock<Option<Regex>> = OnceLock::new();
    let n = name.trim();
    let b = n.as_bytes();
    re(
        &ID,
        r"(?i)(^|[_\t\n\f\r -])(id|no|nr|num|number|code|key|uuid|guid)$|^id[_\t\n\f\r -]|^(id|uuid|guid)$",
    )
    .is_some_and(|r| r.is_match(n))
        || b.len() > 2 && (n.ends_with("Id") || n.ends_with("ID")) && b[b.len() - 3].is_ascii_lowercase()
}

fn date_name(name: &str) -> bool {
    static R: OnceLock<Option<Regex>> = OnceLock::new();
    re(&R, r"(?i)(^|[_\t\n\f\r .-])(date|dates|datetime|tanggal|tgl|birthday|dob|deadline)($|[_\t\n\f\r .-])|(date|datetime|tanggal)$|_(at|on)$|[a-z](At|On)$|^(tanggal|tgl|date)|jatuh.?tempo")
        .is_some_and(|r| r.is_match(name))
}

fn clock_name(name: &str) -> bool {
    static R: OnceLock<Option<Regex>> = OnceLock::new();
    re(&R, r"(?i)(^|[_\t\n\f\r .-])(time|timestamp|ts|waktu|created|updated)($|[_\t\n\f\r .-])|timestamp")
        .is_some_and(|r| r.is_match(name))
}

fn money_name(name: &str) -> bool {
    static R: OnceLock<Option<Regex>> = OnceLock::new();
    re(&R, r"(?i)(^|[_\t\n\f\r .-])(harga|price|amount|biaya|cost|gaji|salary|omzet|omset|revenue|nominal|bayar|pembayaran|payment|rupiah|rp|idr|tagihan|pendapatan|income|subtotal|sales|penjualan|balance|saldo|fee)($|[_\t\n\f\r .-])")
        .is_some_and(|r| r.is_match(name))
}

// ---------------------------------------------------------------------
// internal/plain

/// How a column's cells are written: plain's `Style`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Style {
    Usual,
    Comma,
    MonthFirst,
    Serial,
    Unix,
}

/// What a number cell shows of its column's style: plain's `Mark`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mark {
    None,
    Dots,
    Commas,
    EitherDot,
    EitherComma,
}

/// What a date cell shows of which comes first: plain's `Order`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Order {
    Any,
    DayFirst,
    MonthSecond,
    Either,
}

/// Go's `plain.Empty`.
pub fn empty(v: &str) -> bool {
    let v = v.trim();
    if v.len() > 9 {
        return false;
    }
    matches!(
        v.to_lowercase().as_str(),
        "" | "-"
            | "--"
            | "---"
            | "—"
            | "–"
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
}

/// Go's `plain.EmptyWord`.
pub fn empty_word(v: &str) -> bool {
    matches!(
        v.trim().to_lowercase().as_str(),
        "none" | "na" | "nil" | "n.a." | "kosong" | "tidak ada" | "unknown" | "?"
    )
}

/// Go's `plain.Clean`.
pub fn clean(v: &str) -> &str {
    let b = v.as_bytes();
    if !b.is_empty() && b[0] < 0x80 && b[b.len() - 1] < 0x80 {
        return v.trim();
    }
    v.trim_matches(|c| {
        matches!(
            c,
            ' ' | '\t' | '\r' | '\n' | '\u{a0}' | '\u{200b}' | '\u{feff}' | '\u{202f}'
        )
    })
}

/// Go's `plain.Rupiah`.
pub fn rupiah(v: &str) -> bool {
    let v = v
        .trim_start_matches([' ', '\t', '(', '-', '+'])
        .to_lowercase();
    v.starts_with("rp") || v.starts_with("idr") || v.ends_with("idr")
}

const MONEY: [&str; 19] = [
    "us$", "idr", "usd", "eur", "gbp", "jpy", "sgd", "myr", "aud", "rp.", "rp", "rm", "s$", "a$",
    "$", "€", "£", "¥", "₹",
];

fn digits(v: &str) -> bool {
    !v.is_empty() && v.bytes().all(|c| c.is_ascii_digit())
}

fn valid(body: &str) -> bool {
    let mut n = 0;
    for c in body.bytes() {
        if c.is_ascii_digit() {
            n += 1;
        } else if c != b'.' {
            return false;
        }
    }
    n > 0 && body.matches('.').count() <= 1
}

fn grouped(v: &str, sep: char) -> bool {
    let parts: Vec<&str> = v.split(sep).collect();
    if parts.len() == 1 {
        return digits(v);
    }
    let last = parts.len() - 1;
    for (i, p) in parts.iter().enumerate() {
        let n = p.len();
        if !digits(p)
            || i == 0 && (n > 3 || p.starts_with('0'))
            || i == last && n != 3
            || i > 0 && i < last && n != 3 && n != 2
        {
            return false;
        }
    }
    true
}

fn write(body: &str, neg: bool, touched: bool, was: &str) -> String {
    if !touched {
        return was.to_owned();
    }
    let mut body = if body.starts_with('.') {
        format!("0{body}")
    } else {
        body.to_owned()
    };
    if body.ends_with('.') {
        body.pop();
    }
    if body.find('.').is_some_and(|i| i > 0) && grouped(&body, '.') {
        body.push('0');
    }
    if neg {
        format!("-{body}")
    } else {
        body
    }
}

/// Go's `strip`: the sign, money and percent sign taken off.
fn strip(v: &str) -> (String, bool, bool) {
    let vb = v.as_bytes();
    if vb[0].is_ascii_digit() && vb[vb.len() - 1].is_ascii_digit() && !v.contains('\u{a0}') {
        return (v.to_owned(), false, false);
    }
    let replaced = v
        .replace(['\u{a0}', '\u{202f}'], " ")
        .replace('\u{2212}', "-")
        .replace('’', "'");
    let mut b = replaced.trim().to_owned();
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
        let bb = b.as_bytes();
        if bb[0] == b'-' {
            *b = b[1..].trim().to_owned();
            *neg = true;
        } else if bb[0] == b'+' && bb.len() > 1 && bb[1] != b'0' && bb.len() < 9 {
            *b = b[1..].to_owned();
            *touched = true;
        }
    };
    sign(&mut b, &mut neg, &mut touched);
    let low = b.to_lowercase();
    for m in MONEY {
        if let Some(rest) = low.strip_prefix(m).filter(|r| !r.is_empty()) {
            // Go cuts b by the length of what is left of its lower case.
            let cut = b.len().checked_sub(rest.len()).and_then(|i| b.get(i..));
            b = cut.unwrap_or("").trim().to_owned();
            if let Some(s) = b.strip_suffix(",-") {
                b = s.to_owned();
            }
            if let Some(s) = b.strip_suffix(".-") {
                b = s.to_owned();
            }
            touched = true;
            break;
        }
        if let Some(rest) = low.strip_suffix(m).filter(|r| !r.is_empty()) {
            b = b.get(..rest.len()).unwrap_or("").trim().to_owned();
            touched = true;
            break;
        }
    }
    sign(&mut b, &mut neg, &mut touched);
    if let Some(s) = b.strip_suffix('%') {
        b = s.trim().to_owned();
        touched = true;
    }
    if b.len() > 1 && b.ends_with('-') && !neg {
        b.pop();
        neg = true;
        touched = true;
    }
    (b, neg, touched)
}

/// Go's `plain.Number`: a number cell written in style `s`, written
/// plainly, and what it shows of its column's style.
pub fn number(v: &str, s: Style) -> Option<(String, Mark)> {
    let v = v.trim();
    if v.is_empty() {
        return None;
    }
    if digits(v) {
        return Some((v.to_owned(), Mark::None));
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
                if !touched && go_parse_float(v).is_some() && !v.contains(['x', 'X']) {
                    return Some((v.to_owned(), Mark::None));
                }
                return None;
            }
        }
    }
    if gaps > 0 {
        let (whole, rest) = match body.find(['.', ',']) {
            Some(i) => (body[..i].to_owned(), body[i..].to_owned()),
            None => (body.clone(), String::new()),
        };
        let mut sep = ' ';
        for c in ['\'', '_'] {
            if whole.contains(c) {
                sep = c;
            }
        }
        if whole.matches(sep).count() != gaps || !grouped(&whole, sep) || dots + commas > 1 {
            return None;
        }
        body = whole.replace(sep, "") + &rest.replacen(',', ".", 1);
        let ok = valid(&body);
        return ok.then(|| (write(&body, neg, true, v), Mark::None));
    }
    let mut mark = Mark::None;
    if dots == 0 && commas == 0 {
    } else if dots > 0 && commas > 0 {
        let last_comma = body.rfind(',').unwrap_or(0);
        let last_dot = body.rfind('.').unwrap_or(0);
        if last_comma > last_dot {
            let i = body.find(',').unwrap_or(0);
            if commas > 1 || !grouped(&body[..i], '.') {
                return None;
            }
            body = format!("{}.{}", body[..i].replace('.', ""), &body[i + 1..]);
            mark = Mark::Dots;
        } else {
            let i = body.find('.').unwrap_or(0);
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
            if s == Style::Comma {
                body = body.replacen('.', "", 1);
                touched = true;
            }
        }
    } else {
        mark = Mark::Dots;
        if grouped(&body, ',') {
            mark = Mark::EitherComma;
        }
        touched = true;
        body = if mark == Mark::EitherComma && s != Style::Comma {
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

fn month_of(p: &str) -> u32 {
    if p.as_bytes().first().is_some_and(u8::is_ascii_digit) || p.len() > 12 {
        return 0;
    }
    match p.to_lowercase().as_str() {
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

fn weekday(p: &str) -> bool {
    matches!(
        p.to_lowercase().as_str(),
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

fn num(v: &str) -> i64 {
    // Go's strconv.Atoi: a sign is allowed, nothing else.
    v.parse::<i64>().unwrap_or(-1)
}

fn short(v: &str) -> i64 {
    if v.len() > 2 || !digits(v) {
        return -1;
    }
    num(v)
}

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

fn date_of(y: i64, m: i64, d: i64) -> Option<String> {
    if !in_years(y) || !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    let t = NaiveDate::from_ymd_opt(y as i32, m as u32, d as u32)?;
    Some(format!("{:04}-{:02}-{:02}", t.year(), t.month(), t.day()))
}

fn same_marks(v: &str) -> bool {
    let (slash, dash, dot) = (
        v.matches('/').count(),
        v.matches('-').count(),
        v.matches('.').count(),
    );
    (slash == 0 || dash == 0 && dot == 0) && (dash == 0 || dot == 0)
}

fn split_time(v: &str) -> (&str, &str) {
    let b = v.as_bytes();
    if b.len() > 11 && (b[10] == b'T' || b[10] == b't') && b[4] == b'-' {
        return (&v[..10], &v[11..]);
    }
    let Some(i) = v.find(':') else {
        return (v, "");
    };
    let Some(j) = v[..i].rfind(' ') else {
        return (v, "");
    };
    (v[..j].trim_end_matches([' ', ',']), &v[j + 1..])
}

fn clock_of(v: &str) -> Option<String> {
    let mut v = v.trim().to_owned();
    let mut zone = String::new();
    let up = v.to_uppercase();
    for (z, as_) in [
        ("UTC", "Z"),
        ("GMT", "Z"),
        ("WIB", "+07:00"),
        ("WITA", "+08:00"),
        ("WIT", "+09:00"),
        ("Z", "Z"),
    ] {
        if let Some(rest) = up.strip_suffix(z) {
            v = v.get(..rest.len()).unwrap_or("").trim().to_owned();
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
            zone = format!("{}{}:{}", &v[i..i + 1], &z[..2], &z4[2..4]);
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
    let v = v.to_uppercase();
    for l in layouts::CLOCKS {
        if let Some(t) = parse(l, &v) {
            return Some(format!("{:02}:{:02}:{:02}{zone}", t.hour, t.min, t.sec));
        }
    }
    None
}

fn day_of(v: &str, s: Style) -> Option<(String, Order)> {
    let mut parts: Vec<&str> = v
        .split(['/', '-', '.', ' ', ','])
        .filter(|p| !p.is_empty())
        .collect();
    if parts.len() == 4 && weekday(parts[0]) {
        parts.remove(0);
    }
    let n = parts.len();
    if !(2..=3).contains(&n) || !same_marks(v) {
        return None;
    }
    if n == 2 {
        let (mut m, mut y) = (parts[0], parts[1]);
        if m.len() == 4 && digits(m) {
            (m, y) = (y, m);
        }
        let mut mm = i64::from(month_of(m));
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
    let m = month_of(b);
    if m > 0 {
        return date_of(year(c), i64::from(m), short(a)).map(|t| (t, Order::Any));
    }
    let m = month_of(a);
    if m > 0 {
        let b = b.trim_end_matches(['s', 't', 'n', 'd', 'r', 'h']);
        return date_of(year(c), i64::from(m), short(b)).map(|t| (t, Order::Any));
    }
    if !digits(a) || !digits(b) || !digits(c) || v.contains([' ', ',']) {
        return None;
    }
    if a.len() == 4 {
        return date_of(num(a), short(b), short(c)).map(|t| (t, Order::Any));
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
        (x, y) = (y, x);
    }
    date_of(z, y, x).map(|t| (t, order))
}

/// Go's `plain.Date`: a date cell written in style `s`, as 2026-12-31 or
/// 2026-12-31T08:30:00 (with its zone), and what it shows of its order.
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
        return date_of(num(&v[..4]), num(&v[4..6]), num(&v[6..])).map(|t| (t, Order::Any));
    }
    let (day, clock) = split_time(v);
    let (out, order) = day_of(day, s)?;
    if clock.is_empty() || out.len() < 10 {
        return clock.is_empty().then_some((out, order));
    }
    let c = clock_of(clock)?;
    Some((format!("{out}T{c}"), order))
}

/// Go's `plain.SerialDate`: a spreadsheet's day number, 1954 to 2119.
pub fn serial_date(v: &str) -> Option<String> {
    let b = v.as_bytes();
    if b.len() < 5 || !(b'1'..=b'9').contains(&b[0]) {
        return None;
    }
    let f = go_parse_float(v)?;
    if !(20000.0..80000.0).contains(&f) {
        return None;
    }
    let day = f.trunc();
    let part = f - day;
    let t =
        NaiveDate::from_ymd_opt(1899, 12, 30)?.checked_add_signed(Duration::days(day as i64))?;
    if part < 1.0 / 86400.0 {
        return Some(t.format("%Y-%m-%d").to_string());
    }
    let at = t.and_hms_opt(0, 0, 0)? + Duration::seconds((part * 86400.0).round() as i64);
    Some(at.format("%Y-%m-%dT%H:%M:%S").to_string())
}

/// Go's `plain.UnixDate`: seconds or milliseconds since 1970, from 2001 on.
pub fn unix_date(v: &str) -> Option<String> {
    let b = v.as_bytes();
    if b.len() < 10 || !(b'1'..=b'9').contains(&b[0]) {
        return None;
    }
    let mut f = go_parse_float(v)?;
    const FROM: f64 = 978_307_200.0;
    const TO: f64 = 4_102_444_800.0;
    if (FROM..TO).contains(&f) {
    } else if (FROM * 1000.0..TO * 1000.0).contains(&f) {
        f /= 1000.0;
    } else {
        return None;
    }
    let t = Utc.timestamp_opt(f as i64, 0).single()?;
    Some(t.format("%Y-%m-%dT%H:%M:%S").to_string())
}

// ---------------------------------------------------------------------
// internal/tidy

/// Go's `separator`: what stands between the cells, and where the table
/// starts (after Excel's `sep=;` line).
fn separator(b: &[u8]) -> (char, usize) {
    let head = b.strip_prefix("\u{feff}".as_bytes()).unwrap_or(b);
    let start = b.len() - head.len();
    if head.len() >= 6 && head[..4].eq_ignore_ascii_case(b"sep=") && b";,|\t".contains(&head[4]) {
        if let Some(i) = head.iter().position(|&c| c == b'\n') {
            if i == 5 || i == 6 {
                return (char::from(head[4]), start + i + 1);
            }
        }
    }
    let lines = first_lines(head, 20);
    if lines.is_empty() {
        return (',', 0);
    }
    let (mut best, mut most) = (',', count(lines[0], b','));
    for s in *b";\t|" {
        let n = count(lines[0], s);
        if n <= most {
            continue;
        }
        let same = lines[1..].iter().filter(|l| count(l, s) == n).count();
        if same * 2 >= lines.len() - 1 {
            (best, most) = (char::from(s), n);
        }
    }
    (best, 0)
}

fn trim_space(b: &[u8]) -> &[u8] {
    let s = String::from_utf8_lossy(b);
    if s.len() != b.len() {
        return b.trim_ascii();
    }
    let t = s.trim();
    let start = s.len() - s.trim_start().len();
    &b[start..start + t.len()]
}

fn first_lines(b: &[u8], n: usize) -> Vec<&[u8]> {
    let b = &b[..b.len().min(1 << 20)];
    let mut out = Vec::new();
    let (mut quoted, mut at) = (false, 0);
    for (i, &c) in b.iter().enumerate() {
        if c == b'"' {
            quoted = !quoted;
        }
        if c != b'\n' || quoted {
            continue;
        }
        if !trim_space(&b[at..i]).is_empty() {
            out.push(&b[at..i]);
            if out.len() == n {
                return out;
            }
        }
        at = i + 1;
    }
    if !trim_space(&b[at..]).is_empty() {
        out.push(&b[at..]);
    }
    out
}

fn count(line: &[u8], sep: u8) -> usize {
    let (mut n, mut quoted) = (0, false);
    for &c in line {
        if c == b'"' {
            quoted = !quoted;
        } else if c == sep && !quoted {
            n += 1;
        }
    }
    n
}

#[derive(Clone, Copy, PartialEq)]
enum What {
    Words,
    Numbers,
    Dates,
    YesNo,
}

/// What the cells of one column show: Go's `seen`.
struct Seen {
    name: String,
    reads: Style,
    missing: i64,
    id: bool,
    filled: i64,
    maybe: i64,
    nums: i64,
    not_nums: bool,
    dots: i64,
    commas: i64,
    e_dot: i64,
    e_com: i64,
    big: i64,
    small: i64,
    rupiah: i64,
    touched: i64,
    looked: i64,
    days: i64,
    day_first: i64,
    month_first: i64,
    either: i64,
    compact: i64,
    plain_days: i64,
    serial: i64,
    unix: i64,
    yes: i64,
    /// Spellings in the order first seen, with their counts.
    spellings: Vec<(String, i64)>,
    is: What,
    respell: HashMap<String, String>,
    changes: bool,
}

impl Seen {
    fn new(name: String) -> Seen {
        Seen {
            id: id_name(&name),
            name,
            reads: Style::Usual,
            missing: 0,
            filled: 0,
            maybe: 0,
            nums: 0,
            not_nums: false,
            dots: 0,
            commas: 0,
            e_dot: 0,
            e_com: 0,
            big: 0,
            small: 0,
            rupiah: 0,
            touched: 0,
            looked: 0,
            days: 0,
            day_first: 0,
            month_first: 0,
            either: 0,
            compact: 0,
            plain_days: 0,
            serial: 0,
            unix: 0,
            yes: 0,
            spellings: Vec::new(),
            is: What::Words,
            respell: HashMap::new(),
            changes: false,
        }
    }

    fn add(&mut self, raw: &str) {
        let v = clean(raw);
        if empty(v) {
            if !v.is_empty() {
                self.missing += 1;
            }
            return;
        }
        self.filled += 1;
        if empty_word(v) {
            self.maybe += 1;
            return;
        }
        if self.spellings.len() <= 12 {
            match self.spellings.iter_mut().find(|(s, _)| s == v) {
                Some((_, n)) => *n += 1,
                None => self.spellings.push((v.to_owned(), 1)),
            }
        }
        if yes_no(v).is_some() {
            self.yes += 1;
        }
        if !self.not_nums {
            self.number(v);
        }
        if self.looked < 100 || self.days * 2 > self.looked {
            self.looked += 1;
            self.date(v);
        }
    }

    fn number(&mut self, v: &str) {
        let Some((out, mark)) = number(v, Style::Usual) else {
            self.not_nums = true;
            return;
        };
        self.nums += 1;
        if out != v {
            self.touched += 1;
        }
        if rupiah(v) {
            self.rupiah += 1;
        }
        match mark {
            Mark::Dots => self.dots += 1,
            Mark::Commas => self.commas += 1,
            Mark::EitherDot => self.e_dot += 1,
            Mark::EitherComma => self.e_com += 1,
            Mark::None => {
                if out.trim_start_matches('-').len() > 3 {
                    self.big += 1;
                } else {
                    self.small += 1;
                }
            }
        }
        if serial_date(v).is_some() {
            self.serial += 1;
        }
        if unix_date(v).is_some() {
            self.unix += 1;
        }
    }

    fn date(&mut self, v: &str) {
        let Some((_, order)) = date(v, Style::Usual) else {
            return;
        };
        self.days += 1;
        match order {
            Order::DayFirst => self.day_first += 1,
            Order::MonthSecond => self.month_first += 1,
            Order::Either => self.either += 1,
            Order::Any => {}
        }
        if v.len() == 8 && !v.contains(['-', '/', '.', ' ']) {
            self.compact += 1;
        } else if is_plain_date(v) {
            self.plain_days += 1;
        }
    }

    fn numeric(&self) -> bool {
        !self.not_nums && self.nums > 0
    }

    /// Go's `settle`. `query` is set for a database's rows; `known` is how
    /// an earlier version of the table wrote the column.
    fn settle(&mut self, query: bool, abroad: bool, known: Option<Style>) {
        let told = self.filled - self.maybe;
        let named = date_name(&self.name);
        if told == 0 {
        } else if self.days > 0
            && self.days * 10 >= self.looked * 9
            && (self.compact < self.days || named || told >= 3 && self.compact == told)
        {
            self.is = What::Dates;
            if (self.month_first > 0 || known == Some(Style::MonthFirst)) && self.day_first == 0 {
                self.reads = Style::MonthFirst;
            }
            self.changes = self.plain_days < told;
        } else if self.numeric() && self.serial == told && (named || known == Some(Style::Serial)) {
            (self.is, self.reads, self.changes) = (What::Dates, Style::Serial, true);
        } else if self.numeric()
            && self.unix == told
            && (named || clock_name(&self.name) || known == Some(Style::Unix))
        {
            (self.is, self.reads, self.changes) = (What::Dates, Style::Unix, true);
        } else if self.numeric() && !self.id {
            self.is = What::Numbers;
            self.settle_numbers(query, abroad, known);
            self.changes =
                self.touched > 0 || self.reads == Style::Comma && self.e_dot + self.e_com > 0;
        } else if self.yes == told && !self.numeric() {
            self.is = What::YesNo;
            self.settle_words();
            self.changes = !self.respell.is_empty();
        }
        if self.is != What::Words {
            self.missing += self.maybe;
        }
        self.changes = self.changes || self.missing > 0;
    }

    fn settle_numbers(&mut self, query: bool, abroad: bool, known: Option<Style>) {
        if known == Some(Style::Comma) {
            self.reads = Style::Comma;
        } else if self.dots != self.commas {
            if self.dots > self.commas {
                self.reads = Style::Comma;
            }
        } else if self.dots > 0 || self.e_dot > 0 && self.e_com > 0 {
        } else if self.e_com > 0 {
            if abroad {
                self.reads = Style::Comma;
            }
        } else if self.e_dot == 0 {
        } else if self.rupiah > 0 {
            self.reads = Style::Comma;
        } else if self.big > 0 {
        } else if abroad {
            self.reads = Style::Comma; // thousands
        } else if query {
            // A database's decimals are all there.
        } else if self.small > 0 && self.e_dot >= 3 || money_name(&self.name) {
            self.reads = Style::Comma; // thousands
        }
        // Otherwise decimals: the usual style.
    }

    fn settle_words(&mut self) {
        if self.spellings.len() > 12 {
            return;
        }
        let count = |s: &str| {
            self.spellings
                .iter()
                .find(|(x, _)| x == s)
                .map_or(0, |(_, n)| *n)
        };
        let mut best: HashMap<String, String> = HashMap::new();
        for (v, n) in &self.spellings {
            let low = v.to_lowercase();
            match best.get(&low) {
                Some(b) if !(*n > count(b) || *n == count(b) && v < b) => {}
                _ => {
                    best.insert(low, v.clone());
                }
            }
        }
        let mut respell = HashMap::new();
        for (v, _) in &self.spellings {
            if let Some(b) = best.get(&v.to_lowercase()) {
                if b != v {
                    respell.insert(v.clone(), b.clone());
                }
            }
        }
        if best.contains_key("y") && best.len() == 2 && best.get("t").is_some_and(|t| !t.is_empty())
        {
            for (v, _) in &self.spellings {
                let to = match v.to_lowercase().as_str() {
                    "y" => "ya",
                    "t" => "tidak",
                    _ => "",
                };
                respell.insert(v.clone(), to.to_owned());
            }
        }
        self.respell = respell;
    }

    fn cell(&self, v: &str) -> String {
        let v = clean(v);
        if empty(v) || self.is != What::Words && empty_word(v) {
            return String::new();
        }
        match self.is {
            What::Numbers => {
                if let Some((out, _)) = number(v, self.reads) {
                    return out;
                }
            }
            What::Dates => {
                if is_plain_date(v) {
                    return v.to_owned();
                }
                if let Some((out, _)) = date(v, self.reads) {
                    return out;
                }
            }
            What::YesNo => {
                if let Some(out) = self.respell.get(v) {
                    return out.clone();
                }
            }
            What::Words => {}
        }
        v.to_owned()
    }
}

/// What is known of a table: Go's `tidy.Options`.
#[derive(Clone, Debug, Default)]
pub struct Options {
    /// The rows of a database, whose numbers have all their decimals.
    pub query: bool,
    /// The columns of an earlier version of the table, by name, with how
    /// each was written (None for a style Go's `plain` doesn't name).
    pub known: Vec<(String, Option<Style>)>,
}

/// A style by the name Go's `plain.Style` gives it.
pub fn style_of(name: &str) -> Option<Style> {
    match name {
        "usual" => Some(Style::Usual),
        "comma" => Some(Style::Comma),
        "month_first" => Some(Style::MonthFirst),
        "serial" => Some(Style::Serial),
        "unix" => Some(Style::Unix),
        _ => None,
    }
}

fn look(b: &[u8], sep: char, o: &Options) -> Result<Vec<Seen>, ParseError> {
    let mut r = Reader::new(b, sep, sep != '\t');
    let Some(header) = r.read()? else {
        return Ok(Vec::new());
    };
    let mut cols: Vec<Seen> = header
        .iter()
        .map(|h| Seen::new(h.strip_prefix('\u{feff}').unwrap_or(h).trim().to_owned()))
        .collect();
    while let Some(rec) = r.read()? {
        for (c, v) in cols.iter_mut().zip(&rec) {
            c.add(v);
        }
    }
    let (mut dotted, mut comma) = (0, 0);
    for c in &cols {
        if !c.numeric() || c.id {
            continue;
        }
        if c.dots > c.commas || c.rupiah > 0 && c.commas == 0 {
            dotted += 1;
        } else if c.commas > c.dots {
            comma += 1;
        }
    }
    let abroad = dotted > comma || sep == ';' && comma == 0;
    for c in &mut cols {
        // Go's map: the last of a name wins.
        let known = o
            .known
            .iter()
            .rev()
            .find(|(n, _)| *n == c.name)
            .and_then(|(_, s)| *s);
        c.settle(o.query, abroad, known);
    }
    Ok(cols)
}

fn rewrite(b: &[u8], sep: char, cols: Option<&[Seen]>) -> Result<Vec<u8>, ParseError> {
    let mut r = Reader::new(b, sep, sep != '\t');
    let mut out = String::with_capacity(b.len() + b.len() / 16);
    let mut first = true;
    while let Some(mut rec) = r.read()? {
        if first {
            if let Some(f) = rec.first_mut() {
                if let Some(s) = f.strip_prefix('\u{feff}') {
                    *f = s.to_owned();
                }
            }
        } else if let Some(cols) = cols {
            for (v, c) in rec.iter_mut().zip(cols) {
                *v = c.cell(v);
            }
        }
        first = false;
        write_record(&mut out, &rec);
    }
    Ok(out.into_bytes())
}

/// Go's `tidy.Read(b, tidy.Options{}).CSV`: the table in plain form, or
/// as it came when it needs no change or can't be read.
pub fn read(b: &[u8]) -> Vec<u8> {
    read_with(b, &Options::default())
}

/// Go's `tidy.Read(b, o).CSV`.
pub fn read_with(b: &[u8], o: &Options) -> Vec<u8> {
    let (sep, from) = separator(b);
    let cols = match look(&b[from..], sep, o) {
        Ok(cols) if !cols.is_empty() => cols,
        _ => return b.to_vec(),
    };
    let changes = sep != ',' || from > 0 || cols.iter().any(|c| c.changes);
    if !changes {
        return b.to_vec();
    }
    rewrite(&b[from..], sep, Some(&cols)).unwrap_or_else(|_| b.to_vec())
}

/// Go's `tidy.Commas`: commas between the cells, the cells as they are.
pub fn commas(b: &[u8]) -> Vec<u8> {
    let (sep, from) = separator(b);
    if sep == ',' && from == 0 {
        return b.to_vec();
    }
    rewrite(&b[from..], sep, None).unwrap_or_else(|_| b.to_vec())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;

    fn all(s: &str, comma: char) -> Result<Vec<Vec<String>>, String> {
        let mut r = Reader::new(s.as_bytes(), comma, comma != '\t');
        let mut out = Vec::new();
        loop {
            match r.read() {
                Ok(Some(rec)) => out.push(rec),
                Ok(None) => return Ok(out),
                Err(e) => return Err(e.to_string()),
            }
        }
    }

    #[test]
    fn csv_reads_and_fails_as_go_does() {
        assert_eq!(
            all("a; b;c\r\n\n\"x;\"\"y\"\"\";2\n", ';').unwrap(),
            vec![vec!["a", "b", "c"], vec!["x;\"y\"", "2"]]
        );
        assert_eq!(
            all("a,b\nc,d\"e\n", ',').unwrap_err(),
            "parse error on line 2, column 4: bare \" in non-quoted-field"
        );
        assert_eq!(
            all("a,\"b\"x\n", ',').unwrap_err(),
            "parse error on line 1, column 5: extraneous or missing \" in quoted-field"
        );
        assert_eq!(
            all("a\n\"b\nc", ',').unwrap_err(),
            "record on line 2; parse error on line 3, column 2: extraneous or missing \" in quoted-field"
        );
    }

    #[test]
    fn csv_writes_as_go_does() {
        let mut out = String::new();
        write_record(
            &mut out,
            &[
                "a".into(),
                "b,c".into(),
                " d".into(),
                "e\"f".into(),
                String::new(),
            ],
        );
        assert_eq!(out, "a,\"b,c\",\" d\",\"e\"\"f\",\n");
    }

    #[test]
    fn layouts_parse_as_go_parses() {
        use layouts::*;
        assert!(parse(DATE_ONLY, "2026-02-29").is_none());
        assert!(parse(DATE_ONLY, "2028-02-29").is_some());
        assert!(parse(RFC3339, "2026-01-02T03:04:05.123+07:00").is_some());
        assert!(parse(RFC3339, "2026-01-02T03:04:05").is_none());
        assert!(parse(DATE_TIME, "2026-01-02  03:04:05").is_some());
        assert!(parse(SHORT_DAY_SLASH, "2/1/2026").is_some());
        assert!(parse(DAY_SLASH, "2/1/2026").is_none());
        let t = parse(CLOCKS[3], "12:30 AM").unwrap();
        assert_eq!((t.hour, t.min), (0, 30));
        assert!(parse(CLOCKS[0], "24:00:00").is_none());
    }

    #[test]
    fn plain_reads_as_go_reads() {
        assert_eq!(
            number("1.250", Style::Usual),
            Some(("1.250".into(), Mark::EitherDot))
        );
        assert_eq!(
            number("1.250", Style::Comma),
            Some(("1250".into(), Mark::EitherDot))
        );
        // Go reads the usual style's "15.000,-" as 15.0000.
        assert_eq!(
            number("Rp 15.000,-", Style::Usual),
            Some(("15.0000".into(), Mark::EitherDot))
        );
        assert_eq!(
            number("Rp 15.000,-", Style::Comma),
            Some(("15000".into(), Mark::EitherDot))
        );
        assert_eq!(
            number("(12.00)", Style::Usual),
            Some(("-12.00".into(), Mark::Commas))
        );
        assert_eq!(
            number("1e6", Style::Usual),
            Some(("1e6".into(), Mark::None))
        );
        assert_eq!(
            date("31/12/2026", Style::Usual),
            Some(("2026-12-31".into(), Order::DayFirst))
        );
        assert_eq!(
            date("05/12/2026", Style::MonthFirst),
            Some(("2026-05-12".into(), Order::Either))
        );
        assert_eq!(
            date("31 Desember 2026", Style::Usual),
            Some(("2026-12-31".into(), Order::Any))
        );
        assert_eq!(
            date("2026-12-31 8:30 PM WIB", Style::Usual),
            Some(("2026-12-31T20:30:00+07:00".into(), Order::Any))
        );
        assert_eq!(serial_date("46022"), Some("2025-12-31".into()));
        assert_eq!(unix_date("1767139200"), Some("2025-12-31T00:00:00".into()));
        assert!(id_name("customer_id") && id_name("userId") && !id_name("idea"));
        assert!(is_plain_date("2026-12-31") && !is_plain_date("31-12-2026"));
    }

    #[test]
    fn tables_are_tidied_as_go_tidies_them() {
        let got = read(b"date;name\n31/12/2026;Tahun Baru\n01/01/2027;\n");
        assert_eq!(
            String::from_utf8(got).unwrap(),
            "date,name\n2026-12-31,Tahun Baru\n2027-01-01,\n"
        );
        let plain = b"date,name\n2026-12-31,x\n";
        assert_eq!(read(plain), plain.to_vec());
        assert_eq!(commas(b"a|b\n1|2\n"), b"a,b\n1,2\n".to_vec());
    }

    #[test]
    fn known_columns_and_queries_are_read_as_go_reads_them() {
        let known = |name: &str, style: &str| Options {
            query: false,
            known: vec![(name.to_owned(), style_of(style))],
        };
        // 1.250 alone could be decimals; a column known to have commas
        // before its decimals reads it as thousands.
        assert_eq!(read(b"qty\n1.250\n"), b"qty\n1.250\n".to_vec());
        assert_eq!(
            read_with(b"qty\n1.250\n", &known("qty", "comma")),
            b"qty\n1250\n".to_vec()
        );
        // The last of a name wins, as in Go's map.
        let mut o = known("qty", "comma");
        o.known.push(("qty".into(), style_of("")));
        assert_eq!(read_with(b"qty\n1.250\n", &o), b"qty\n1.250\n".to_vec());
        // A price's dot is thousands, but not in a database's rows.
        assert_eq!(read(b"harga\n1.250\n"), b"harga\n1250\n".to_vec());
        let q = Options {
            query: true,
            known: Vec::new(),
        };
        assert_eq!(read_with(b"harga\n1.250\n", &q), b"harga\n1.250\n".to_vec());
        assert_eq!(
            read_with(b"day\n05/06/2026\n", &known("day", "month_first")),
            b"day\n2026-05-06\n".to_vec()
        );
        assert_eq!(read(b"day\n05/06/2026\n"), b"day\n2026-06-05\n".to_vec());
        assert_eq!(
            read_with(b"n\n46022\n", &known("n", "serial")),
            b"n\n2025-12-31\n".to_vec()
        );
    }
}
