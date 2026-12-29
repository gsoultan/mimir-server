// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The shapes that are the rows themselves: a table, ranked, and only the
//! ones to look at.

use std::collections::HashMap;
use std::sync::Arc;

use mimir_api::mimir::v1::SolutionRule;

use super::cells::{number, Cells};
use super::held::By;
use super::ready::{Checking, Columns};
use super::{stream, Reader, Shaped, Source};
use crate::solutions::cond::{eq_fold, parse_number};
use crate::text::go_quote;

/// The columns these add.
const RANK: &str = "Rank";
const WHY: &str = "Why";

/// Every row, its kept columns, as they are read.
pub fn table<'a>(cols: &Columns, mut next: Reader<'a>) -> Shaped<'a> {
    let keep = Arc::clone(&cols.keep);
    Shaped {
        header: cols.header(&[]),
        rows: Box::new(move || Ok(next.next()?.map(|row| keep.take(row)))),
        key: cols.kept_key(0),
        notes: None,
    }
}

/// The best rows first, in all or in each group.
pub struct Ranked {
    by: By,
    within: Option<usize>,
    /// How many of each group; 0 for all.
    top: usize,
}

impl Ranked {
    pub fn new(c: &Checking<'_>) -> Result<Ranked, String> {
        Ok(Ranked {
            by: c.need_by("to rank by")?,
            within: c.find.any(&c.r.group_by, "to rank within")?,
            top: usize::try_from(c.r.top).unwrap_or(0),
        })
    }

    pub fn apply<'a>(&self, cols: &Columns, mut next: Reader<'a>) -> Result<Shaped<'a>, String> {
        let mut held = self.by.hold(&mut next, "ranked list", |_| true)?;
        self.by.sort(&mut held);
        let mut rows: Vec<(usize, _)> = Vec::with_capacity(held.len());
        // Groups go in the order of their best row.
        let mut groups: HashMap<String, usize> = HashMap::new();
        for h in held {
            let n = groups.len();
            let group = match h.row.cell(self.within) {
                "" if self.within.is_none() => 0,
                name => match groups.get(name) {
                    Some(&g) => g,
                    None => *groups.entry(name.to_owned()).or_insert(n),
                },
            };
            rows.push((group, h));
        }
        rows.sort_by_key(|(group, _)| *group);
        let (keep, top) = (Arc::clone(&cols.keep), self.top);
        let (mut rank, mut last) = (0, 0);
        let rows = rows.into_iter().filter_map(move |(group, h)| {
            if group != last {
                (rank, last) = (0, group);
            }
            rank += 1;
            (top == 0 || rank <= top).then(|| keep.after([rank.to_string()], h))
        });
        Ok(Shaped {
            header: cols.header(&[RANK]),
            rows: stream(rows),
            key: cols.kept_key(1),
            notes: None,
        })
    }
}

/// What a rule tests of its column.
#[derive(Clone)]
enum Test {
    Over(f64),
    Under(f64),
    Equal(String),
    Not(String),
}

/// A rule that flags rows, and why. Go's `shapeRule`.
#[derive(Clone)]
struct Rule {
    col: usize,
    test: Test,
    label: String,
}

impl Rule {
    fn new(c: &Checking<'_>, r: &SolutionRule) -> Result<Rule, String> {
        let col = c.find.need(&r.column, "a rule looks at")?;
        if !matches!(r.op.as_str(), "over" | "under" | "equal" | "not") {
            return Err(format!(
                "A rule checks over, under, equal or not equal; {} isn't one of those",
                go_quote(&r.op)
            ));
        }
        if r.label.trim().is_empty() {
            return Err("Say why each rule flags a row".into());
        }
        let limit = || {
            parse_number(&r.value)
                .ok_or_else(|| format!("{} needs a number to compare with", go_quote(&r.label)))
        };
        let test = match r.op.as_str() {
            "over" => Test::Over(limit()?),
            "under" => Test::Under(limit()?),
            "equal" => Test::Equal(r.value.trim().to_owned()),
            _ => Test::Not(r.value.trim().to_owned()),
        };
        Ok(Rule {
            col,
            test,
            label: r.label.clone(),
        })
    }

    fn holds(&self, row: &(impl Cells + ?Sized)) -> bool {
        let v = row.cell(Some(self.col));
        match &self.test {
            Test::Over(n) => number(v).is_some_and(|v| v > *n),
            Test::Under(n) => number(v).is_some_and(|v| v < *n),
            Test::Equal(w) => eq_fold(v, w),
            Test::Not(w) => !eq_fold(v, w),
        }
    }
}

/// Only the rows a rule holds for, saying why.
pub struct Alerts {
    by: By,
    rules: Arc<Vec<Rule>>,
}

/// Why a row is flagged; none when it isn't.
fn why(rules: &[Rule], row: &(impl Cells + ?Sized)) -> Option<String> {
    let mut out: Option<String> = None;
    for r in rules.iter().filter(|r| r.holds(row)) {
        match &mut out {
            Some(why) => {
                why.push_str("; ");
                why.push_str(&r.label);
            }
            None => out = Some(r.label.clone()),
        }
    }
    out
}

impl Alerts {
    pub fn new(c: &Checking<'_>) -> Result<Alerts, String> {
        if c.r.rules.is_empty() {
            return Err("Add a rule that says which rows to flag".into());
        }
        let by = c.by("to sort by")?;
        let rules: Result<_, String> = c.r.rules.iter().map(|r| Rule::new(c, r)).collect();
        Ok(Alerts {
            by,
            rules: Arc::new(rules?),
        })
    }

    pub fn apply<'a>(&self, cols: &Columns, mut next: Reader<'a>) -> Result<Shaped<'a>, String> {
        let mut header = cols.header(&[]);
        header.push(WHY.into());
        let (keep, rules) = (Arc::clone(&cols.keep), Arc::clone(&self.rules));
        let rows: super::Stream<'a> = if self.by.col.is_none() {
            Box::new(move || {
                while let Some(row) = next.next()? {
                    if let Some(why) = why(&rules, row.as_slice()) {
                        let mut out = keep.take(row);
                        out.push(why);
                        return Ok(Some(out));
                    }
                }
                Ok(None)
            })
        } else {
            let flagged = |row: &[String]| rules.iter().any(|r| r.holds(row));
            let mut held = self.by.hold(&mut next, "list of alerts", flagged)?;
            self.by.sort(&mut held);
            stream(held.into_iter().map(move |h| {
                let why = why(&rules, &h.row).unwrap_or_default();
                let mut out = keep.of(h);
                out.push(why);
                out
            }))
        };
        Ok(Shaped {
            header,
            rows,
            key: cols.kept_key(0),
            notes: None,
        })
    }
}
