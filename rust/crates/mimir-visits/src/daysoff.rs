// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! A list of days off: a date column, and optionally an end date, whose leave
//! it is and a name; and why, for people, when none of its rows could be read.

use mimir_data::csv::{Read, Reader};
use mimir_data::gotime::{self, Tok, Tok::*};
use mimir_data::plain::go_parse_float;
use mimir_data::text::go_quote;
use mimir_data::tidy;

/// The most days off one list holds.
pub const MAX_DAYS_OFF: usize = 5000;
/// The longest run of days one row may cover.
pub const MAX_DAYS_OFF_RUN: i64 = 62;

const COL_START: [&str; 9] = [
    "date",
    "start_date",
    "off_date",
    "day_off",
    "holiday_date",
    "from",
    "from_date",
    "leave_date",
    "start",
];
const COL_END: [&str; 6] = ["end_date", "until", "until_date", "to", "to_date", "end"];
const COL_WHO: [&str; 6] = [
    "salesperson_id",
    "salesperson",
    "sales_id",
    "employee_id",
    "person_id",
    "user_id",
];
const COL_NAME: [&str; 6] = ["name", "holiday", "reason", "description", "note", "title"];

/// Days in a row from `start` to `end` (days since 1970) nobody works; or,
/// with `salesperson`, that one person doesn't.
#[derive(Clone, Debug, PartialEq)]
pub struct DayOff {
    pub start: i64,
    pub end: i64,
    pub salesperson: String,
    pub name: String,
}

impl DayOff {
    /// Whether it is a day off for the whole team.
    pub fn everyone(&self) -> bool {
        self.salesperson.is_empty()
    }

    /// Whether `day` falls in it.
    pub fn covers(&self, day: i64) -> bool {
        (self.start..=self.end).contains(&day)
    }
}

/// Ten thousand years of days, more than a date here ever is.
const MOST_DAYS: i64 = 3_652_425;

/// Day `d` as 2026-12-31.
pub fn date(d: i64) -> String {
    // No table holds a day further off than this many years.
    let (year, month, day) = gotime::civil_from_days(d.clamp(-MOST_DAYS, MOST_DAYS));
    format!("{year:04}-{month:02}-{day:02}")
}

const DATE_ONLY: &[Tok] = &[LongYear, Lit("-"), ZeroMonth, Lit("-"), ZeroDay];
const DATE_TIME: &[Tok] = &[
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
];
const T_SECONDS: &[Tok] = &[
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
];
const DATE_TIME_FRAC: &[Tok] = &[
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
    Frac9,
];

/// forecast's `dateLayouts`.
const DATE_LAYOUTS: [&[Tok]; 9] = [
    DATE_ONLY,
    gotime::RFC3339,
    DATE_TIME,
    T_SECONDS,
    DATE_TIME_FRAC,
    &[LongYear, Lit("/"), ZeroMonth, Lit("/"), ZeroDay],
    &[ZeroDay, Lit("/"), ZeroMonth, Lit("/"), LongYear],
    &[Day, Lit("/"), NumMonth, Lit("/"), LongYear],
    &[ZeroDay, Lit("-"), ZeroMonth, Lit("-"), LongYear],
];

/// A date as tables and databases write one.
pub fn parse_day(s: &str) -> Option<i64> {
    if s.is_empty() {
        return None;
    }
    for l in DATE_LAYOUTS {
        if let Some(t) = gotime::parse(l, s) {
            return Some(gotime::days_from_civil(t.year, t.month, t.day));
        }
    }
    // A timestamp with a zone name or more digits: the date is enough.
    if s.len() >= 10 {
        if let Some(t) = s.get(..10).and_then(|d| gotime::parse(DATE_ONLY, d)) {
            return Some(gotime::days_from_civil(t.year, t.month, t.day));
        }
    }
    number_day(s)
}

/// Unix seconds or milliseconds from 2001 to 2100, or a Julian day number.
pub fn number_day(s: &str) -> Option<i64> {
    let f = go_parse_float(s)?;
    const FROM: f64 = 978_307_200.0;
    const TO: f64 = 4_102_444_800.0;
    if (FROM..TO).contains(&f) {
        Some((f as i64).div_euclid(86400))
    } else if (FROM * 1000.0..TO * 1000.0).contains(&f) {
        Some((f as i64).div_euclid(86_400_000))
    } else if (2_451_910.5..2_488_069.5).contains(&f) {
        Some((f - 2_440_587.5).floor() as i64)
    } else {
        None
    }
}

/// Go's `strings.EqualFold(h, n)` for an ASCII `n`.
pub fn fold_eq(h: &str, n: &str) -> bool {
    let mut hs = h.chars();
    for nc in n.chars() {
        let Some(hc) = hs.next() else {
            return false;
        };
        let same = hc.eq_ignore_ascii_case(&nc)
            || hc == '\u{212a}' && nc.eq_ignore_ascii_case(&'k')
            || hc == '\u{17f}' && nc.eq_ignore_ascii_case(&'s');
        if !same {
            return false;
        }
    }
    hs.next().is_none()
}

pub fn column_index(header: &[String], names: &[&str]) -> Option<usize> {
    names
        .iter()
        .find_map(|n| header.iter().position(|h| fold_eq(h.trim(), n)))
}

pub fn column_name(header: &[String], i: Option<usize>) -> String {
    i.and_then(|i| header.get(i))
        .map(|h| h.trim().to_owned())
        .unwrap_or_default()
}

pub fn cell(row: &[String], i: Option<usize>) -> &str {
    i.and_then(|i| row.get(i)).map_or("", |c| c.trim())
}

/// The header and the rows, with commas between cells.
pub fn read_csv(b: &[u8]) -> Result<(Vec<String>, Vec<Vec<String>>), String> {
    let b = tidy::commas(b);
    let (header, mut from) = Rows::of(&b)?;
    let mut rows = Vec::new();
    while let Some(row) = from.next()? {
        rows.push(row);
    }
    Ok((header, rows))
}

/// The rows of a table with commas between cells, one at a time: a list that
/// may have so many rows is left as soon as it has more.
pub struct Rows<'a> {
    from: Reader<'a>,
    /// How many have been read.
    pub read: usize,
}

impl<'a> Rows<'a> {
    /// The header of `b`, and its rows.
    pub fn of(b: &'a [u8]) -> Result<(Vec<String>, Rows<'a>), String> {
        let mut rows = Rows {
            from: Reader::new(b),
            read: 0,
        };
        let mut header = rows.next()?.ok_or("the table is empty")?;
        rows.read = 0;
        if let Some(h) = header.first_mut() {
            if let Some(s) = h.strip_prefix('\u{feff}') {
                *h = s.to_owned();
            }
        }
        Ok((header, rows))
    }

    /// The next row, or none after the last one.
    #[allow(clippy::should_implement_trait)] // it may fail
    pub fn next(&mut self) -> Result<Option<Vec<String>>, String> {
        match self.from.read() {
            Read::Record(row) => {
                self.read += 1;
                Ok(Some(row))
            }
            Read::End => Ok(None),
            Read::Broken(e) => Err(format!("the table can't be read: {e}")),
        }
    }
}

/// Why rows couldn't be read.
#[derive(Default)]
pub struct Unread {
    reasons: Vec<(String, String, usize)>,
}

impl Unread {
    pub fn skip(&mut self, key: &str, text: String) {
        match self.reasons.iter_mut().find(|r| r.0 == key) {
            Some(r) => r.2 += 1,
            None => self.reasons.push((key.to_owned(), text, 1)),
        }
    }

    pub fn empty(&mut self, column: &str) {
        self.skip(&format!("{column}:empty"), format!("{column} was empty"));
    }

    pub fn bad(&mut self, column: &str, value: &str, what: &str) {
        let value = if value.chars().count() > 40 {
            format!("{}…", value.chars().take(40).collect::<String>())
        } else {
            value.to_owned()
        };
        self.skip(
            &format!("{column}:{what}"),
            format!("{column} {} isn't {what}", go_quote(&value)),
        );
    }

    pub fn explain(&self, one: &str, many: &str, rows: usize) -> String {
        if rows == 0 {
            return format!("the {many} have no rows: when they come from a database query, the query returned nothing, so check its WHERE filter and that it reads the right database");
        }
        let mut rs: Vec<&(String, String, usize)> = self.reasons.iter().collect();
        // Most rows first, ties as they came (Go's insertion sort).
        rs.sort_by_key(|a| std::cmp::Reverse(a.2));
        let parts: Vec<String> = rs
            .iter()
            .take(3)
            .map(|(_, text, n)| {
                if *n == rows && rows == 1 {
                    text.clone()
                } else if *n == rows {
                    format!("{text} in all {} rows", thousands(rows))
                } else if *n == 1 {
                    format!("{text} in 1 row")
                } else {
                    format!("{text} in {} rows", thousands(*n))
                }
            })
            .collect();
        if parts.is_empty() {
            return format!("none of the {many} could be read");
        }
        if rows == 1 {
            return format!("the only {one} couldn't be read: {}", parts[0]);
        }
        format!(
            "none of the {} {many} could be read: {}",
            thousands(rows),
            parts.join("; ")
        )
    }
}

/// `n` with commas between thousands.
pub fn thousands(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// The days off in a CSV, by start, or why they can't be read.
pub fn read(b: &[u8]) -> Result<Vec<DayOff>, String> {
    let unread = |e| format!("days off: {e}");
    let csv = tidy::read(b, false, &[]).csv;
    let csv = tidy::commas(&csv);
    let (header, mut rows) = Rows::of(&csv).map_err(unread)?;
    let Some(cs) = column_index(&header, &COL_START) else {
        return Err("the days off need a date column".into());
    };
    let cs = Some(cs);
    let ce = column_index(&header, &COL_END);
    let cw = column_index(&header, &COL_WHO);
    let cn = column_index(&header, &COL_NAME);
    let mut out: Vec<DayOff> = Vec::new();
    let mut bad = 0;
    let mut why = Unread::default();
    let (ns, ne) = (column_name(&header, cs), column_name(&header, ce));
    while let Some(row) = rows.next().map_err(unread)? {
        let row = &row;
        let first = cell(row, cs);
        let Some(start) = parse_day(first) else {
            if first.is_empty() {
                why.empty(&ns);
            } else {
                why.bad(&ns, first, "a date");
            }
            bad += 1;
            continue;
        };
        let mut end = start;
        let v = cell(row, ce);
        if !v.is_empty() {
            let e = parse_day(v);
            match e {
                None => why.bad(&ne, v, "a date"),
                Some(e) if e < start => why.skip(
                    "end before start",
                    format!("{ne} {v} is before {ns} {first}"),
                ),
                Some(e) if e - start >= MAX_DAYS_OFF_RUN => why.skip(
                    "too long",
                    format!(
                        "{ne} {v} is more than {} days after {ns} {first}",
                        MAX_DAYS_OFF_RUN - 1
                    ),
                ),
                Some(_) => {}
            }
            match e {
                Some(e) if e >= start && e - start < MAX_DAYS_OFF_RUN => end = e,
                _ => {
                    bad += 1;
                    continue;
                }
            }
        }
        out.push(DayOff {
            start,
            end,
            salesperson: cell(row, cw).to_owned(),
            name: cell(row, cn).to_owned(),
        });
        if out.len() > MAX_DAYS_OFF {
            return Err(format!("the days off have more than {MAX_DAYS_OFF} rows"));
        }
    }
    if out.is_empty() && bad > 0 {
        return Err(why.explain("day off", "days off", rows.read));
    }
    out.sort_by_key(|d| d.start);
    Ok(out)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;

    fn day(y: i64, m: u32, d: u32) -> Option<i64> {
        Some(gotime::days_from_civil(y, m, d))
    }

    #[test]
    fn days_are_read() {
        assert_eq!(parse_day("2026-12-31"), day(2026, 12, 31));
        assert_eq!(parse_day("31/12/2026"), day(2026, 12, 31));
        assert_eq!(parse_day("2026-12-31 08:00:00 WIB"), day(2026, 12, 31));
        assert_eq!(parse_day("1767139200"), day(2025, 12, 31));
        assert_eq!(parse_day("2461405.5"), day(2026, 12, 31));
        assert_eq!(parse_day("31-12-26"), None);
        assert_eq!(date(day(2026, 12, 31).unwrap()), "2026-12-31");
        assert_eq!(thousands(71718), "71,718");
        assert_eq!(thousands(100), "100");
    }

    #[test]
    fn lists_are_read() {
        let got =
            read(b"date,end_date,name\n2026-12-25,,Christmas\n2026-03-20,2026-03-21,Lebaran\n")
                .unwrap();
        assert_eq!(got.len(), 2);
        assert_eq!(
            (got[0].start, got[0].end),
            (day(2026, 3, 20).unwrap(), day(2026, 3, 21).unwrap())
        );
        assert_eq!(got[1].name, "Christmas");
        assert_eq!(
            read(b"when\n2026-01-01\n").unwrap_err(),
            "the days off need a date column"
        );
        assert_eq!(read(b"").unwrap_err(), "days off: the table is empty");
        assert_eq!(
            read(b"date\nsoon\nlater\n").unwrap_err(),
            "none of the 2 days off could be read: date \"soon\" isn't a date in all 2 rows"
        );
        assert_eq!(
            read(b"date,end\n2026-01-05,2026-01-01\n").unwrap_err(),
            "the only day off couldn't be read: end 2026-01-01 is before date 2026-01-05"
        );
        assert!(read(b"date\n").unwrap().is_empty());
        // A list with too many rows is left there: what follows isn't read.
        let broken = |rows: usize| format!("date\n{}\"never closed\n", "2026-01-05\n".repeat(rows));
        assert_eq!(
            read(broken(MAX_DAYS_OFF + 1).as_bytes()).unwrap_err(),
            "the days off have more than 5000 rows"
        );
        let e = read(broken(MAX_DAYS_OFF).as_bytes()).unwrap_err();
        assert!(e.starts_with("days off: the table can't be read: "), "{e}");
    }
}
