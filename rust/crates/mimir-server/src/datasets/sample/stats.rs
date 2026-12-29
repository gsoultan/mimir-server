// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What rows look like, column by column, for comparing the rows kept with
//! all of them (stats.go in internal/sample).

use std::cmp::Reverse;
use std::collections::HashMap;

use super::Check;
use crate::datasets::schema::go_float;

/// The most different values a column's shares are kept for.
const MAX_VALUES: usize = 30;

/// A share may differ by half a point plus a twentieth of itself.
const SHARE_SLACK: f64 = 0.005;
const SHARE_SHARE: f64 = 0.05;

/// An average may differ by a twentieth of the spread of the values: a
/// standardized difference of 0.05, well under what is called small.
const MEAN_SPREAD: f64 = 0.05;

const MAX_CHECKS: usize = 8;

/// Sums up each column of some rows.
#[derive(Debug)]
pub struct Stats {
    rows: i64,
    columns: Vec<Column>,
}

#[derive(Debug)]
struct Column {
    filled: i64,
    numbers: i64,
    sum: f64,
    squares: f64,
    /// `None` once there are too many values.
    counts: Option<HashMap<String, i64>>,
}

impl Column {
    fn is_number(&self) -> bool {
        self.filled > 0 && self.numbers as f64 >= 0.95 * self.filled as f64
    }

    fn mean(&self) -> f64 {
        self.sum / self.numbers.max(1) as f64
    }

    fn spread(&self) -> f64 {
        let n = self.numbers.max(1) as f64;
        (self.squares / n - (self.sum / n) * (self.sum / n))
            .max(0.0)
            .sqrt()
    }

    fn count(&self, value: &str) -> i64 {
        let counts = self.counts.as_ref();
        counts.and_then(|c| c.get(value)).copied().unwrap_or(0)
    }
}

impl Stats {
    pub fn new(columns: usize) -> Stats {
        let blank = || Column {
            filled: 0,
            numbers: 0,
            sum: 0.0,
            squares: 0.0,
            counts: Some(HashMap::new()),
        };
        Stats {
            rows: 0,
            columns: (0..columns).map(|_| blank()).collect(),
        }
    }

    pub fn add(&mut self, row: &[String]) {
        self.step(row, 1);
    }

    pub fn remove(&mut self, row: &[String]) {
        self.step(row, -1);
    }

    fn step(&mut self, row: &[String], by: i64) {
        self.rows += by;
        for (column, cell) in self.columns.iter_mut().zip(row) {
            let v = cell.trim();
            if v.is_empty() {
                continue;
            }
            column.filled += by;
            if let Some(x) = go_float(v).filter(|x| x.is_finite()) {
                column.numbers += by;
                column.sum += by as f64 * x;
                column.squares += by as f64 * x * x;
            }
            let Some(counts) = &mut column.counts else {
                continue;
            };
            let full = counts.len() >= MAX_VALUES;
            match counts.get_mut(v) {
                Some(n) => *n += by,
                None if full => column.counts = None,
                None => {
                    counts.insert(v.to_owned(), by);
                }
            }
        }
    }
}

/// Compares the rows kept with all of them: each share of the answer, then
/// each number column's average and each other column's most common value.
/// Gives the most telling checks, failed ones first, and whether all
/// passed.
pub fn compare(
    names: &[String],
    answer: Option<usize>,
    all: &Stats,
    some: &Stats,
) -> (Vec<Check>, bool) {
    let share = |i: usize, value: &str| {
        let of = |s: &Stats| {
            let n = s.columns.get(i).map_or(0, |c| c.count(value));
            n as f64 / s.rows.max(1) as f64
        };
        let (a, k) = (of(all), of(some));
        Check {
            column: names.get(i).cloned().unwrap_or_default(),
            value: value.to_owned(),
            all: a,
            kept: k,
            ok: (a - k).abs() <= SHARE_SLACK + SHARE_SHARE * a,
        }
    };
    let mut checks = Vec::new();
    if let Some(i) = answer {
        if let Some(counts) = all.columns.get(i).and_then(|c| c.counts.as_ref()) {
            checks.extend(common(counts, 3).into_iter().map(|v| share(i, v)));
        }
    }
    for (i, (c, kept)) in all.columns.iter().zip(&some.columns).enumerate() {
        if Some(i) == answer || c.filled == 0 {
            continue;
        }
        if c.is_number() {
            let (a, k, spread) = (c.mean(), kept.mean(), c.spread());
            checks.push(Check {
                column: names.get(i).cloned().unwrap_or_default(),
                value: String::new(),
                all: a,
                kept: k,
                ok: (spread == 0.0 && a == k)
                    || (spread > 0.0 && (a - k).abs() <= MEAN_SPREAD * spread),
            });
        } else if let Some(counts) = c.counts.as_ref().filter(|c| c.len() > 1) {
            checks.extend(common(counts, 1).into_iter().map(|v| share(i, v)));
        }
    }
    let ok = checks.iter().all(|c| c.ok);
    // The answer first, then what failed, then the rest in column order.
    let answer = answer.and_then(|i| names.get(i));
    checks.sort_by_key(|c| match answer {
        Some(name) if *name == c.column => 0,
        _ if !c.ok => 1,
        _ => 2,
    });
    checks.truncate(MAX_CHECKS);
    (checks, ok)
}

/// The `n` most common values, most first.
fn common(counts: &HashMap<String, i64>, n: usize) -> Vec<&str> {
    let mut values: Vec<(&str, i64)> = counts
        .iter()
        .filter(|(_, &k)| k > 0)
        .map(|(v, &k)| (v.as_str(), k))
        .collect();
    values.sort_by_key(|&(v, k)| (Reverse(k), v));
    values.into_iter().take(n).map(|(v, _)| v).collect()
}
