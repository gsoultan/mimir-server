// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! How the shapes read and write cells, and count their work.

use std::borrow::Cow;
use std::cmp::Ordering;

use mimir_data::dates;
use mimir_data::gotime::{days_from_civil, GoTime};
use serde_json::Value;

use super::Stop;
use crate::plain::go_parse_float;
use crate::solutions::cond::{go_lower, parse_number};

/// A row's cells, however they are held.
pub trait Cells {
    /// Cell `i` as it is; empty past the row's end.
    fn raw(&self, i: usize) -> &str;

    /// Cell `i` without the space around it; empty for no column. Go's
    /// `cell`.
    fn cell(&self, i: Option<usize>) -> &str {
        i.map_or("", |i| self.raw(i).trim())
    }
}

impl Cells for [String] {
    fn raw(&self, i: usize) -> &str {
        self.get(i).map_or("", String::as_str)
    }
}

/// How much work is done between two looks at whether to stop.
const PER_LOOK: usize = 4096;

/// Counts work, and asks now and then whether to stop.
pub struct Ticks<'a> {
    stop: Stop<'a>,
    done: usize,
}

impl<'a> Ticks<'a> {
    pub fn new(stop: Stop<'a>) -> Ticks<'a> {
        Ticks {
            stop,
            done: PER_LOOK,
        }
    }

    /// Counts `n` more pieces of work, such as rows read.
    pub fn tick(&mut self, n: usize) -> Result<(), String> {
        self.done = self.done.saturating_add(n);
        if self.done < PER_LOOK {
            return Ok(());
        }
        self.done = 0;
        if (self.stop)() {
            return Err("stopped".into());
        }
        Ok(())
    }
}

/// Go's `number`: a cell as a number; "1,200", "45%" and "$3.5" read too.
pub fn number(v: &str) -> Option<f64> {
    let v = v.trim();
    if v.is_empty() {
        return None;
    }
    if let Some(n) = go_parse_float(v) {
        return Some(n);
    }
    const MARKS: [char; 4] = [',', '$', '€', '£'];
    if !v.contains(MARKS) && !v.contains("Rp") {
        return parse_number(v);
    }
    // As Go's Replacer, which doesn't look again at what it leaves: an
    // "Rp" the other marks leave behind stays.
    parse_number(&v.replace("Rp", "").replace(MARKS, ""))
}

/// Go's `cmp.Compare` of floats: NaN comes before every number.
pub fn compare(a: f64, b: f64) -> Ordering {
    a.partial_cmp(&b)
        .unwrap_or_else(|| b.is_nan().cmp(&a.is_nan()))
}

/// Go's `cmp.Or` of two strings.
pub fn or<'a>(a: &'a str, b: &'a str) -> &'a str {
    if a.is_empty() {
        b
    } else {
        a
    }
}

/// A word in lower case, without a copy when it is so already.
pub fn lower(s: &str) -> Cow<'_, str> {
    if s.bytes().all(|b| b.is_ascii() && !b.is_ascii_uppercase()) {
        Cow::Borrowed(s)
    } else {
        Cow::Owned(go_lower(s))
    }
}

/// Go's `strconv.Atoi`, none for what isn't a whole number.
fn atoi(s: &str) -> Option<i64> {
    let digits = s.strip_prefix(['+', '-']).unwrap_or(s);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse().ok()
}

/// Go's `minuteOf`: minutes after midnight, from a number or HH:MM.
pub fn minute_of(s: &str) -> Option<i64> {
    if s.is_empty() {
        return None;
    }
    if let Some((h, m)) = s.split_once(':') {
        let (h, m) = (atoi(h)?, atoi(m.get(..m.len().min(2))?)?);
        return ((0..=24).contains(&h) && (0..=59).contains(&m)).then_some(h * 60 + m);
    }
    let f = go_parse_float(s)?;
    #[allow(clippy::cast_possible_truncation)]
    (0.0..=24.0 * 60.0).contains(&f).then_some(f as i64)
}

/// Go's `clockOf`: minutes after midnight as HH:MM.
pub fn clock_of(m: i64) -> String {
    format!("{:02}:{:02}", m / 60, m % 60)
}

/// Go's `yes`.
pub fn yes(s: &str) -> bool {
    matches!(
        lower(s.trim()).as_ref(),
        "yes" | "y" | "true" | "1" | "t" | "ya"
    )
}

/// Go's `onEarth`: whether this is a place. 0, 0 is read as none.
pub fn on_earth(lat: f64, lon: f64) -> bool {
    (-90.0..=90.0).contains(&lat) && (-180.0..=180.0).contains(&lon) && !(lat == 0.0 && lon == 0.0)
}

/// Go's `arch.ParseDate`.
pub fn parse_date(v: &str) -> Option<GoTime> {
    dates::parse_date(v.trim())
}

/// The day a time is on, as days since 1970-01-01.
pub fn day_of(t: &GoTime) -> i64 {
    days_from_civil(t.year, t.month, t.day)
}

/// Today in UTC, as days since 1970-01-01.
pub fn today_utc() -> i64 {
    chrono::Utc::now().timestamp().div_euclid(86_400)
}

/// A number of the notes: whole ones without a point, as Go writes them.
pub fn json_number(v: f64) -> Value {
    #[allow(clippy::cast_possible_truncation)]
    if v.fract() == 0.0 && v.abs() < 1e15 {
        Value::from(v as i64)
    } else {
        Value::from(v)
    }
}

/// Go's `math.Round(v * by) / by`.
pub fn round_to(v: f64, by: f64) -> f64 {
    (v * by).round() / by
}
