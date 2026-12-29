// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! A timeline: a value for each id over the coming periods. The rows asked
//! about are made from each id's latest, one for each period, with its date
//! moved ahead.

use std::collections::HashMap;

use mimir_data::gotime::{civil_from_days, days_from_civil};
use serde_json::json;

use super::best::name_header;
use super::cells::{or, parse_date, today_utc, Cells, Ticks};
use super::held::Row;
use super::plan::date;
use super::ready::{Checking, Columns};
use super::{stream, Reader, Shaped, Source, Stop, Stream, MAX_ROWS};

/// The most periods it looks ahead.
const MAX_AHEAD: i32 = 52;

pub struct Timeline {
    key: usize,
    date: usize,
    value: usize,
    every: String,
    pub periods: Vec<String>,
}

/// The rows a timeline asks about, made as they are read.
pub struct Expanded {
    pub total: usize,
    pub rows: Stream<'static>,
}

/// The latest row of an id.
struct Latest {
    row: Row,
    cells: usize,
    /// Its date as seconds and nanoseconds.
    at: (i64, u32),
}

/// When the time isn't one: Go's zero time, before every other.
const NO_TIME: (i64, u32) = (-62_135_596_800, 0);

/// The day `n` months after day d. A day the month doesn't have runs on into
/// the next: 31 January and a month is 3 March.
fn months_after(d: i64, n: i64) -> i64 {
    let (y, m, day) = civil_from_days(d);
    // Counted from January of year 0.
    let month = y * 12 + i64::from(m) - 1 + n;
    let of_year = u32::try_from(month.rem_euclid(12)).unwrap_or(0) + 1;
    days_from_civil(month.div_euclid(12), of_year, day)
}

/// The dates of `ahead` periods after the day `from`.
pub fn periods_ahead(from: i64, every: &str, ahead: usize) -> Vec<String> {
    let mut d = from;
    (0..ahead)
        .map(|_| {
            d = match every {
                "day" => d + 1,
                "week" => d + 7,
                "quarter" => months_after(d, 3),
                "semester" => months_after(d, 6),
                "year" => months_after(d, 12),
                _ => months_after(d, 1),
            };
            date(d)
        })
        .collect()
}

impl Timeline {
    pub fn new(c: &Checking<'_>) -> Result<Timeline, String> {
        let r = c.r;
        let key = c
            .key
            .ok_or("Pick the id column: a timeline is for each id")?;
        if key >= c.own {
            return Err("The id column must be one of the list's own columns".into());
        }
        let date = c.find.need(&r.date, "with each row's date")?;
        if date >= c.own {
            return Err("The date column must be one of the list's own columns".into());
        }
        let main = c.find.name(c.main.unwrap_or(0));
        let value = c.find.need(or(&r.value, main), "to show over time")?;
        let every = or(&r.every, "week");
        if !matches!(
            every,
            "day" | "week" | "month" | "quarter" | "semester" | "year"
        ) {
            return Err("A timeline goes by day, week, month, quarter, half year or year".into());
        }
        let ahead = if r.ahead == 0 { 4 } else { r.ahead };
        if !(1..=MAX_AHEAD).contains(&ahead) {
            return Err(format!("Look between 1 and {MAX_AHEAD} periods ahead"));
        }
        let ahead = usize::try_from(ahead).unwrap_or(1);
        Ok(Timeline {
            key,
            date,
            value,
            every: every.to_owned(),
            periods: periods_ahead(today_utc(), every, ahead),
        })
    }

    /// One row for each period ahead from each id's latest row, its date set
    /// to the period's.
    pub fn expand(
        &self,
        cols: &Columns,
        next: Stream<'_>,
        stop: Stop<'_>,
    ) -> Result<Expanded, String> {
        let mut next = Reader {
            next,
            ticks: Ticks::new(stop),
        };
        let mut at: HashMap<String, usize> = HashMap::new();
        let mut latest: Vec<Latest> = Vec::new();
        let mut read = 0;
        while let Some(row) = next.next()? {
            read += 1;
            if read > MAX_ROWS {
                return Err(format!("A timeline reads up to {MAX_ROWS} rows"));
            }
            let id = row.cell(Some(self.key));
            if id.is_empty() {
                continue;
            }
            let when = parse_date(row.cell(Some(self.date)));
            let when = when.map_or(NO_TIME, |t| (t.unix(), t.nsec));
            let old = at.get(id).copied();
            if let Some(l) = old.and_then(|i| latest.get(i)) {
                if when < l.at {
                    continue;
                }
            }
            let new = Latest {
                row: Row::new(&row),
                cells: row.len(),
                at: when,
            };
            match old.and_then(|i| latest.get_mut(i)) {
                Some(l) => *l = new,
                None => {
                    at.insert(id.to_owned(), latest.len());
                    latest.push(new);
                }
            }
        }
        if latest.is_empty() {
            return Err(format!("No row has an id in {}", cols.name(self.key)));
        }
        let total = latest.len() * self.periods.len();
        let (periods, date) = (self.periods.clone(), self.date);
        let rows = latest.into_iter().flat_map(move |l| {
            let n = l.cells.max(date + 1);
            let cells: Vec<String> = (0..n).map(|i| l.row.raw(i).to_owned()).collect();
            periods.clone().into_iter().map(move |p| {
                let mut row = cells.clone();
                if let Some(c) = row.get_mut(date) {
                    *c = p;
                }
                row
            })
        });
        Ok(Expanded {
            total,
            rows: stream(rows),
        })
    }

    pub fn apply<'a>(&self, cols: &Columns, mut next: Reader<'a>) -> Result<Shaped<'a>, String> {
        let n = self.periods.len();
        let period: HashMap<&str, usize> =
            self.periods.iter().map(String::as_str).zip(0..).collect();
        let mut at: HashMap<String, usize> = HashMap::new();
        let mut names: Vec<String> = Vec::new();
        // Each id's values, one for each period, after each other.
        let mut values: Vec<String> = Vec::new();
        let mut order: Vec<String> = Vec::new();
        while let Some(row) = next.next()? {
            let id = row.cell(Some(self.key));
            let i = match at.get(id) {
                Some(&i) => i,
                None => {
                    order.push(id.to_owned());
                    names.push(String::new());
                    values.resize(values.len() + n, String::new());
                    *at.entry(id.to_owned()).or_insert(order.len() - 1)
                }
            };
            if let Some(name) = names.get_mut(i).filter(|name| name.is_empty()) {
                row.cell(cols.key_name).clone_into(name);
            }
            if let Some(p) = period.get(row.cell(Some(self.date))) {
                if let Some(v) = values.get_mut(i * n + p) {
                    row.cell(Some(self.value)).clone_into(v);
                }
            }
        }
        let mut header = vec![cols.name(self.key).to_owned()];
        header.extend(self.periods.iter().cloned());
        let mut notes = name_header(cols, &mut header, None);
        notes.insert("periods".into(), json!(self.periods));
        notes.insert("every".into(), json!(self.every));
        notes.insert("value".into(), json!(cols.name(self.value)));
        let named = cols.key_name.is_some();
        let mut values = values.into_iter();
        let rows = order.into_iter().zip(names).map(move |(id, name)| {
            let mut row = Vec::with_capacity(n + 2);
            row.push(id);
            row.extend(values.by_ref().take(n));
            if named {
                row.push(name);
            }
            row
        });
        Ok(Shaped {
            header,
            rows: stream(rows),
            key: Some(0),
            notes: Some(serde_json::Value::Object(notes)),
        })
    }
}
