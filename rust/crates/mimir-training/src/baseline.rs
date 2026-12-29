// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What the examples a model learned from looked like, column by column,
//! to compare the questions it is asked with (Go's baseline.go, and the
//! half of internal/drift that reads examples).
//!
//! Each column's cells are sorted into a few buckets, and the share in
//! each is kept. After bucket 0, for empty cells, a column has:
//!
//! - a number: one for each range, then one for what isn't a number;
//! - a category or a key: one for each value, then one for others;
//! - yes or no: yes, no, then one for anything else;
//! - text: one for cells with something in them.

use mimir_data::csv;
use mimir_data::gorand::{Pcg, Rand};
use mimir_data::plain;
use mimir_data::schema::{self, Column};
use mimir_data::table::MAX_ROWS;
use serde::{Deserialize, Serialize};

use crate::archive::Archive;
use crate::error::{Error, Result};
use crate::json::{empty, or_empty};
use crate::load::Source;
use crate::settings::DatasetKind;

/// How many ranges a number column is cut into.
const BINS: usize = 10;
/// How many of a number column's cells are kept to find its ranges.
const SAMPLE: usize = 20_000;

/// What one input column's cells looked like in the examples (Go's
/// `drift.Column`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Looks {
    pub name: String,
    pub kind: String,
    /// Each bucket's share of the cells.
    #[serde(deserialize_with = "or_empty")]
    pub shares: Vec<f64>,
    pub rows: usize,
    /// These cut a number column's cells into ranges of about equal share:
    /// a cell up to place i falls in range i.
    #[serde(skip_serializing_if = "empty")]
    pub edges: Vec<f64>,
    /// These hold the middle 80% of a number column's cells.
    #[serde(skip_serializing_if = "empty")]
    pub low: f64,
    #[serde(skip_serializing_if = "empty")]
    pub high: f64,
    /// A category or key column's values, as the model has them.
    #[serde(skip_serializing_if = "empty")]
    pub values: Vec<String>,
    /// How people write the cells of a question.
    #[serde(skip_serializing_if = "empty")]
    pub reads: String,
}

/// Describes what the examples of src looked like in the columns a model
/// reads. Only a table, alone or with photos, has columns; other sources
/// give none.
pub fn baseline(src: &Source, cols: &[Column]) -> Result<Vec<Looks>> {
    if cols.is_empty() {
        return Ok(Vec::new());
    }
    match src.kind {
        DatasetKind::Table => read(&src.file, &src.target, cols),
        DatasetKind::PhotoTable => {
            let (_, table) = Archive::open(&src.file)?.table()?;
            read(&table, &src.target, cols)
        }
        _ => Ok(Vec::new()),
    }
}

fn read(table: &[u8], target: &str, cols: &[Column]) -> Result<Vec<Looks>> {
    let mut r = csv::Reader::new(table);
    r.trim_leading_space = true;
    let csv::Read::Record(header) = r.read() else {
        return Err(Error::table("the first row must name the columns"));
    };
    let names: Vec<&str> = header
        .iter()
        .map(|h| h.strip_prefix('\u{feff}').unwrap_or(h).trim())
        .collect();
    let find = |name: &str| names.iter().position(|n| *n == name);
    let answer = match target {
        "" => names.len().checked_sub(1),
        name => find(name),
    };
    // A column the table no longer has reads as empty.
    let mut all: Vec<(Option<usize>, Cells<'_>)> = cols
        .iter()
        .filter(|c| c.kind != schema::PHOTO)
        .map(|c| (find(&c.name), Cells::new(c)))
        .collect();
    let mut pick = Rand::new(Pcg::new(1, 2));
    let mut rows = 0;
    for _ in 0..MAX_ROWS {
        let row = match r.read() {
            csv::Read::Record(row) => row,
            csv::Read::End => break,
            csv::Read::Broken(e) => return Err(Error::Table(e.to_string())),
        };
        let cell = |at: usize| row.get(at).map_or("", |c| c.trim());
        // Rows without an answer weren't learned from.
        if answer.is_some_and(|at| cell(at).is_empty()) {
            continue;
        }
        rows += 1;
        for (at, cells) in &mut all {
            cells.add(at.map_or("", cell), &mut pick);
        }
    }
    if rows == 0 {
        return Ok(Vec::new());
    }
    Ok(all.into_iter().map(|(_, c)| c.looks(rows)).collect())
}

/// A column's cells, counted as its rows are read.
struct Cells<'a> {
    of: &'a Column,
    /// How many fell in each bucket. A number column has only three until
    /// its ranges are known: empty, a number, and not a number.
    counts: Vec<f64>,
    /// Some of a number column's cells, each as likely to be here, and how
    /// many it has.
    sample: Vec<f64>,
    seen: usize,
}

impl Cells<'_> {
    fn new(of: &Column) -> Cells<'_> {
        let buckets = match of.kind.as_str() {
            schema::NUMBER => 3,
            schema::CATEGORY | schema::KEY => of.values.len() + 2,
            schema::YES_NO => 4,
            _ => 2,
        };
        Cells {
            of,
            counts: vec![0.0; buckets],
            sample: Vec::new(),
            seen: 0,
        }
    }

    fn add(&mut self, cell: &str, pick: &mut Rand) {
        let bucket = match self.of.kind.as_str() {
            _ if cell.is_empty() => 0,
            schema::NUMBER => match schema::parse_number(cell) {
                Some(v) => {
                    self.keep(v, pick);
                    1
                }
                None => 2,
            },
            schema::CATEGORY | schema::KEY => {
                let known = self.of.values.iter().position(|v| v == cell);
                1 + known.unwrap_or(self.of.values.len())
            }
            schema::YES_NO => match plain::yes_no(cell) {
                Some(true) => 1,
                Some(false) => 2,
                None => 3,
            },
            _ => 1,
        };
        if let Some(n) = self.counts.get_mut(bucket) {
            *n += 1.0;
        }
    }

    fn keep(&mut self, v: f64, pick: &mut Rand) {
        self.seen += 1;
        if self.sample.len() < SAMPLE {
            self.sample.push(v);
        } else if let Some(kept) = self.sample.get_mut(pick.int_n(self.seen)) {
            *kept = v;
        }
    }

    fn looks(mut self, rows: usize) -> Looks {
        let c = self.of;
        let mut out = Looks {
            name: c.name.clone(),
            kind: c.kind.clone(),
            rows,
            reads: c.reads.clone(),
            ..Looks::default()
        };
        match c.kind.as_str() {
            schema::CATEGORY | schema::KEY => out.values.clone_from(&c.values),
            schema::NUMBER => {
                let sample = &mut self.sample;
                sample.sort_unstable_by(f64::total_cmp);
                out.edges = edges(sample);
                (out.low, out.high) = (quantile(sample, 0.1), quantile(sample, 0.9));
                let [blank, numbers, other] = *self.counts.as_slice() else {
                    return out;
                };
                let mut ranges = vec![0.0; out.edges.len() + 1];
                for v in sample.iter() {
                    let at = out.edges.partition_point(|e| e < v);
                    if let Some(n) = ranges.get_mut(at) {
                        *n += 1.0;
                    }
                }
                let of = sample.len().max(1) as f64;
                self.counts = std::iter::once(blank)
                    .chain(ranges.iter().map(|n| numbers * n / of))
                    .chain([other])
                    .collect();
            }
            _ => {}
        }
        out.shares = self.counts.iter().map(|n| n / rows as f64).collect();
        out
    }
}

/// Cuts sorted numbers into ranges of about equal share; a value that
/// fills more than one keeps one edge.
fn edges(sorted: &[f64]) -> Vec<f64> {
    let mut out: Vec<f64> = Vec::new();
    if sorted.is_empty() {
        return out;
    }
    for i in 1..BINS {
        let edge = quantile(sorted, i as f64 / BINS as f64);
        if out.last().is_none_or(|last| edge > *last) {
            out.push(edge);
        }
    }
    out
}

/// The value below which share q of the sorted numbers falls.
fn quantile(sorted: &[f64], q: f64) -> f64 {
    let at = (q * sorted.len().saturating_sub(1) as f64).round() as usize;
    sorted.get(at).copied().unwrap_or_default()
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::fmt::Write;

    use serde_json::Value;

    use super::*;

    /// What the Go server says of the same tables (testdata/baseline.json).
    #[test]
    fn examples_look_as_in_go() {
        let all: Value = serde_json::from_str(include_str!("../testdata/baseline.json")).unwrap();
        for case in all.as_array().unwrap() {
            let mut table = case["csv"].as_str().unwrap().to_owned();
            if let Some(rows) = case["rows"].as_u64() {
                // More rows than are kept, so which are matters.
                table = String::from("n,y\n");
                for i in 0..rows {
                    writeln!(table, "{},{}", i * 7919 % 10007, i % 2).unwrap();
                }
            }
            let src = Source {
                file: table.into(),
                target: case["target"].as_str().unwrap().into(),
                ..Source::default()
            };
            let cols = case["columns"].as_array().unwrap();
            let cols: Vec<Column> = cols.iter().map(Column::from_json).collect();
            let got = crate::json::write(&baseline(&src, &cols).unwrap());
            let got: Value = serde_json::from_str(&got).unwrap();
            assert_eq!(got, case["baseline"]);
        }
    }

    #[test]
    fn only_tables_have_columns() {
        let src = Source {
            kind: DatasetKind::Photos,
            ..Source::default()
        };
        assert!(baseline(&src, &[Column::default()]).unwrap().is_empty());
        let none = Source::default();
        assert!(baseline(&none, &[]).unwrap().is_empty());
        assert!(baseline(&none, &[Column::default()]).is_err());
    }
}
