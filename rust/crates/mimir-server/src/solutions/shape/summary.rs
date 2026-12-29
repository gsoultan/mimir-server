// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! A summary: how many rows each group has, and their numbers added up,
//! averaged, or the lowest and highest.

use std::collections::HashMap;

use super::cells::{compare, number, Cells};
use super::ready::{Checking, Columns};
use super::{stream, Reader, Shaped, Source, MAX_ROWS};
use crate::solutions::calc::round_cell;
use crate::solutions::cond::go_lower;
use crate::text::go_quote;

/// What the only group is called when rows aren't grouped.
const ALL_ROWS: &str = "All rows";

#[derive(Clone, Copy, PartialEq)]
enum How {
    Count,
    Sum,
    Avg,
    Min,
    Max,
}

impl How {
    fn of(how: &str) -> Option<How> {
        Some(match how {
            "count" => How::Count,
            "sum" => How::Sum,
            "avg" => How::Avg,
            "min" => How::Min,
            "max" => How::Max,
            _ => return None,
        })
    }

    /// What people call it over a column. Go's `sumName`.
    fn name(self, col: &str) -> String {
        match self {
            How::Count => "Rows".into(),
            How::Sum => format!("Total {col}"),
            How::Avg => format!("Average {col}"),
            How::Min => format!("Lowest {col}"),
            How::Max => format!("Highest {col}"),
        }
    }
}

struct Sum {
    name: String,
    how: How,
    /// The column added up; none for a count.
    col: Option<usize>,
}

/// One sum of one group so far.
#[derive(Clone, Copy, Default)]
struct Running {
    count: u64,
    /// The total, or the lowest or highest so far.
    v: f64,
}

impl Running {
    fn add(&mut self, how: How, v: f64) {
        self.v = match how {
            How::Min if self.count > 0 && v >= self.v => self.v,
            How::Max if self.count > 0 && v <= self.v => self.v,
            How::Min | How::Max => v,
            _ => self.v + v,
        };
        self.count += 1;
    }

    /// Its value; none when no row had a number.
    #[allow(clippy::cast_precision_loss)]
    fn value(self, how: How) -> Option<f64> {
        match how {
            How::Count => Some(self.count as f64),
            How::Sum => Some(self.v),
            _ if self.count == 0 => None,
            How::Avg => Some(self.v / self.count as f64),
            How::Min | How::Max => Some(self.v),
        }
    }
}

pub struct Summary {
    by: Option<usize>,
    sums: Vec<Sum>,
}

impl Summary {
    pub fn new(c: &Checking<'_>) -> Result<Summary, String> {
        let by = c.find.any(&c.r.group_by, "to sum up by")?;
        let mut sums: Vec<Sum> = Vec::new();
        for s in &c.r.sums {
            let Some(how) = How::of(&s.how) else {
                return Err(format!(
                    "A sum adds up, averages, counts, or takes the lowest or highest; {} isn't one of those",
                    go_quote(&s.how)
                ));
            };
            let col = match how {
                How::Count => None,
                _ => Some(c.find.need(&s.column, "to sum up")?),
            };
            let name = match s.name.trim() {
                "" => how.name(&s.column),
                name => name.to_owned(),
            };
            if sums.iter().any(|o| go_lower(&o.name) == go_lower(&name)) {
                return Err(format!(
                    "Two sums are called {}; give each its own name",
                    go_quote(&name)
                ));
            }
            sums.push(Sum { name, how, col });
        }
        if sums.is_empty() {
            sums.push(Sum {
                name: "Rows".into(),
                how: How::Count,
                col: None,
            });
        }
        Ok(Summary { by, sums })
    }

    pub fn apply<'a>(&self, cols: &Columns, mut next: Reader<'a>) -> Result<Shaped<'a>, String> {
        let n = self.sums.len();
        let mut groups: HashMap<String, usize> = HashMap::new();
        // Each group's sums, n of them after each other.
        let mut all: Vec<Running> = Vec::new();
        while let Some(row) = next.next()? {
            let name = match self.by {
                Some(_) => row.cell(self.by),
                None => ALL_ROWS,
            };
            let at = match groups.get(name) {
                Some(&at) => at,
                None => {
                    let at = groups.len();
                    if at >= MAX_ROWS {
                        return Err(format!("A summary has up to {MAX_ROWS} groups"));
                    }
                    all.resize(all.len() + n, Running::default());
                    *groups.entry(name.to_owned()).or_insert(at)
                }
            };
            let Some(of) = all.get_mut(at * n..at * n + n) else {
                continue;
            };
            for (s, run) in self.sums.iter().zip(of) {
                match s.col {
                    None => run.count += 1,
                    Some(_) => {
                        if let Some(v) = number(row.cell(s.col)) {
                            run.add(s.how, v);
                        }
                    }
                }
            }
        }
        let how: Vec<How> = self.sums.iter().map(|s| s.how).collect();
        let mut made: Vec<(String, Vec<Option<f64>>)> = Vec::with_capacity(groups.len());
        let mut groups: Vec<(String, usize)> = groups.into_iter().collect();
        groups.sort_unstable_by_key(|(_, at)| *at);
        for ((name, _), of) in groups.into_iter().zip(all.chunks(n)) {
            let values = how.iter().zip(of).map(|(how, run)| run.value(*how));
            made.push((name, values.collect()));
        }
        // The most first; ties stay in the order they came.
        let first = |v: &[Option<f64>]| v.first().copied().flatten().unwrap_or(0.0);
        made.sort_by(|a, b| compare(first(&b.1), first(&a.1)));
        let mut header = vec![self.by.map_or(ALL_ROWS, |i| cols.name(i)).to_owned()];
        header.extend(self.sums.iter().map(|s| s.name.clone()));
        let rows = made.into_iter().map(|(name, values)| {
            let mut row = Vec::with_capacity(values.len() + 1);
            row.push(name);
            row.extend(
                values
                    .iter()
                    .map(|v| v.map_or_else(String::new, round_cell)),
            );
            row
        });
        Ok(Shaped {
            header,
            rows: stream(rows),
            key: self.by.map(|_| 0),
            notes: None,
        })
    }
}
