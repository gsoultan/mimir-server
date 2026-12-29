// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Whether the rows a sample kept look like all of them.

use mimir_data::schema::go_float;
use std::collections::HashMap;

/// The most different values a column's shares are kept for.
const MAX_VALUES: usize = 30;

// A share may differ by half a point plus a twentieth of itself; an
// average by a twentieth of the spread of the values (a standardized
// difference of 0.05, well under what is called small).
const SHARE_SLACK: f64 = 0.005;
const SHARE_SHARE: f64 = 0.05;
const MEAN_SPREAD: f64 = 0.05;
const MAX_CHECKS: usize = 8;

/// One column's share of a value, or its average, over all rows and over
/// the rows kept.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Check {
    pub column: String,
    /// The value whose share is compared; "" for the average.
    pub value: String,
    pub all: f64,
    pub kept: f64,
    pub ok: bool,
}

/// Sums up each column of some rows, to compare two sets of rows.
pub(super) struct Stats {
    rows: i64,
    cols: Vec<Column>,
}

struct Column {
    filled: i64,
    numbers: i64,
    sum: f64,
    squares: f64,
    /// How often each value came; None once there are too many values.
    counts: Option<HashMap<String, i64>>,
}

impl Stats {
    pub fn new(n: usize) -> Stats {
        let col = || Column {
            filled: 0,
            numbers: 0,
            sum: 0.0,
            squares: 0.0,
            counts: Some(HashMap::new()),
        };
        Stats {
            rows: 0,
            cols: (0..n).map(|_| col()).collect(),
        }
    }

    pub fn add(&mut self, row: &[String]) {
        self.step(row, 1);
    }

    pub fn remove(&mut self, row: &[String]) {
        self.step(row, -1);
    }

    fn step(&mut self, row: &[String], d: i64) {
        self.rows += d;
        for (c, v) in self.cols.iter_mut().zip(row) {
            let v = v.trim();
            if !v.is_empty() {
                c.step(v, d);
            }
        }
    }

    /// The share of the rows whose column i is v.
    fn share(&self, i: usize, v: &str) -> f64 {
        let counts = self.cols.get(i).and_then(|c| c.counts.as_ref());
        let n = counts.and_then(|m| m.get(v)).copied().unwrap_or(0);
        n as f64 / self.rows.max(1) as f64
    }
}

impl Column {
    fn step(&mut self, v: &str, d: i64) {
        self.filled += d;
        if let Some(x) = go_float(v).filter(|x| x.is_finite()) {
            self.numbers += d;
            self.sum += d as f64 * x;
            self.squares += d as f64 * x * x;
        }
        let Some(counts) = &mut self.counts else {
            return;
        };
        match counts.get_mut(v) {
            Some(n) => *n += d,
            None => {
                counts.insert(v.to_owned(), d);
                if counts.len() > MAX_VALUES {
                    self.counts = None;
                }
            }
        }
    }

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
}

/// Checks the rows kept against all of them: each share of the answer,
/// then each number column's average and each other column's most common
/// value. Gives the most telling checks, failed ones first, and whether
/// every check passed.
pub(super) fn compare(
    cols: &[String],
    answer: Option<usize>,
    all: &Stats,
    some: &Stats,
) -> (Vec<Check>, bool) {
    let mut checks = Vec::new();
    let name = |i: usize| cols.get(i).cloned().unwrap_or_default();
    let share = |i: usize, v: &str| {
        let (a, k) = (all.share(i, v), some.share(i, v));
        Check {
            column: name(i),
            value: v.to_owned(),
            all: a,
            kept: k,
            ok: (a - k).abs() <= SHARE_SLACK + SHARE_SHARE * a,
        }
    };
    if let Some(i) = answer {
        let counts = all.cols.get(i).and_then(|c| c.counts.as_ref());
        checks.extend(common(counts, 3).into_iter().map(|v| share(i, v)));
    }
    for (i, (c, s)) in all.cols.iter().zip(&some.cols).enumerate() {
        if Some(i) == answer || c.filled == 0 {
            continue;
        }
        if c.is_number() {
            let (a, k, sd) = (c.mean(), s.mean(), c.spread());
            checks.push(Check {
                column: name(i),
                value: String::new(),
                all: a,
                kept: k,
                ok: sd == 0.0 && a == k || sd > 0.0 && (a - k).abs() <= MEAN_SPREAD * sd,
            });
        } else if c.counts.as_ref().is_some_and(|m| m.len() > 1) {
            let most = common(c.counts.as_ref(), 1);
            checks.extend(most.into_iter().map(|v| share(i, v)));
        }
    }
    let ok = checks.iter().all(|c| c.ok);
    // The answer first, then what failed, then the rest in column order.
    let answer = answer.map(name);
    checks.sort_by_key(|c| {
        if answer.as_ref() == Some(&c.column) {
            0
        } else if !c.ok {
            1
        } else {
            2
        }
    });
    checks.truncate(MAX_CHECKS);
    (checks, ok)
}

/// The n most common values, most first.
fn common(counts: Option<&HashMap<String, i64>>, n: usize) -> Vec<&str> {
    let all = counts.into_iter().flatten().filter(|(_, &k)| k > 0);
    let mut vals: Vec<(&str, i64)> = all.map(|(v, &k)| (v.as_str(), k)).collect();
    vals.sort_unstable_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
    vals.into_iter().take(n).map(|(v, _)| v).collect()
}
