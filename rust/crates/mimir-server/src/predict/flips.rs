// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Finding what would flip an answer (Go's flips.go). Each column that a
//! person can move (a number, a category or a yes/no) gets a few other
//! values to try: a number across its range from the examples, a category
//! each of its values, a yes/no the other one. Every single change is
//! asked first, and the smallest that gives another answer win. When no
//! single change does, the change that moves the answer most is kept and
//! the search goes on from there, up to [`COLUMNS`] columns together.

use std::rc::Rc;

use kakarot::{Ctx, Result};
use mimir_api::mimir::v1 as pb;
use mimir_arch::registry::output;
use mimir_data::plain::yes_no;
use mimir_data::schema::{encode_row, parse_number, Column, CATEGORY, NUMBER, YES_NO};

use super::explain::{four_digits, put, written, Explainer, Row};
use super::Asks;
use crate::models::service::{caller, invalid};

/// How many steps of its range a number column is tried at.
const STEPS: u8 = 10;
/// The most values a category column is tried at: its most common ones.
const VALUES: usize = 20;
/// The most columns a flip changes together.
const COLUMNS: usize = 3;
/// The most flips answered.
const SHOWN: usize = 3;
/// What changing a category or a yes/no costs, against a number moved
/// across its whole range for 1.
const WHOLE: f64 = 0.5;

/// One cell to try in place of a row's.
#[derive(Clone, Debug, PartialEq)]
struct Change {
    /// Which of the columns it is.
    column: usize,
    to: String,
    cost: f64,
}

/// Changes found to give another answer.
struct Flip {
    changes: Vec<Change>,
    label: usize,
    chance: f64,
    cost: f64,
}

/// The range a number column's values are tried in: its smallest and
/// largest numbers in the examples, or for a model taught before those
/// were kept, a guess around its average. Either way it holds the row's
/// own number f. The web app's whatif.ts guesses the same.
fn range(c: &Column, f: f64) -> (f64, f64) {
    let (mut lo, mut hi) = (c.min, c.max);
    if hi <= lo {
        let span = c.fill.abs().max(f.abs()).max(1.0);
        (lo, hi) = if c.fill >= 0.0 && f >= 0.0 {
            (0.0, (2.0 * c.fill).max(2.0 * f).max(1.0))
        } else {
            (c.fill.min(f) - span, c.fill.max(f) + span)
        };
    }
    (lo.min(f), hi.max(f))
}

/// Whether a number column counts in whole numbers: its range and the
/// row's number are whole and it spans at least 5. The web app's
/// sliderStep reads it the same.
fn whole(lo: f64, hi: f64, f: f64) -> bool {
    [lo, hi, f].iter().all(|v| *v == v.trunc()) && hi - lo >= 5.0
}

/// The numbers worth trying in place of `cell`, and what each costs.
fn numbers(c: &Column, cell: &str) -> Vec<(String, f64)> {
    let f = parse_number(&c.plain(cell)).unwrap_or(c.fill);
    let (lo, hi) = range(c, f);
    let whole = whole(lo, hi, f);
    let mut out: Vec<(String, f64)> = Vec::new();
    for i in 0..=STEPS {
        let mut v = lo + (hi - lo) * f64::from(i) / f64::from(STEPS);
        if whole {
            v = v.round();
        }
        let to = written(c, v);
        let same = parse_number(&to).unwrap_or(0.0) == f;
        if !same && !out.iter().any(|(seen, _)| *seen == to) {
            out.push((to, (v - f).abs() / (hi - lo)));
        }
    }
    out
}

/// The cells worth trying in place of `cell`, and what each costs.
fn others(c: &Column, cell: &str) -> Vec<(String, f64)> {
    match c.kind.as_str() {
        NUMBER => numbers(c, cell),
        CATEGORY => {
            let some = c.values.iter().take(VALUES).filter(|v| *v != cell);
            some.map(|v| (v.clone(), WHOLE)).collect()
        }
        YES_NO => {
            let to = if yes_no(cell) == Some(true) {
                "no"
            } else {
                "yes"
            };
            vec![(to.to_owned(), WHOLE)]
        }
        _ => Vec::new(),
    }
}

/// What an empty cell of column c reads as, in words.
fn empty_as(c: &Column) -> String {
    match c.kind.as_str() {
        NUMBER if !c.blank => four_digits(c.fill),
        YES_NO if !c.blank => "no".to_owned(),
        _ => "empty".to_owned(),
    }
}

impl Explainer {
    /// The changes worth trying to `cells`, but for the columns changed
    /// already.
    fn changes(&self, cells: &Row, base: &[Change]) -> Vec<Change> {
        let mut out = Vec::new();
        for (column, p) in self.parts.iter().enumerate() {
            if base.iter().any(|b| b.column == column) {
                continue;
            }
            let cell = cells.get(&p.column.name).map_or("", String::as_str);
            let each = others(&p.column, cell).into_iter();
            out.extend(each.map(|(to, cost)| Change { column, to, cost }));
        }
        out
    }

    /// The numbers of a row with one more cell changed.
    fn changed(&self, row: &[f32], change: &Change) -> Vec<f32> {
        let mut out = row.to_vec();
        if let Some(p) = self.parts.get(change.column) {
            let mut cell = Vec::new();
            let to = std::slice::from_ref(&change.to);
            encode_row(&mut cell, std::slice::from_ref(&p.column), to, |_| {});
            put(&mut out, &p.at, Some(&cell));
        }
        out
    }

    fn column(&self, c: &Change) -> &str {
        self.parts
            .get(c.column)
            .map_or("", |p| p.column.name.as_str())
    }

    /// Looks for the smallest changes to a row that change the label the
    /// model picks from `was`.
    async fn flips(&self, cells: &Row, mut row: Vec<f32>, was: usize) -> Result<Vec<Flip>> {
        let mut base: Vec<Change> = Vec::new();
        for _ in 0..COLUMNS {
            let changes = self.changes(cells, &base);
            if changes.is_empty() {
                break;
            }
            let rows = changes.iter().map(|c| self.changed(&row, c));
            let answers = self.answers(rows).await?;
            let spent: f64 = base.iter().map(|c| c.cost).sum();
            // The cheapest change of each column that flips the answer,
            // and the change that brings the answer nearest to flipping.
            let mut best: Vec<Flip> = Vec::new();
            let mut nearest: Option<(&Change, f32)> = None;
            for (c, a) in changes.iter().zip(&answers) {
                let Some(at) = a.probability.get(was).copied() else {
                    continue;
                };
                let label = self.top(a);
                if label != was {
                    let flip = Flip {
                        changes: base.iter().chain([c]).cloned().collect(),
                        label,
                        chance: a.probability.get(label).map_or(0.0, |v| f64::from(*v)),
                        cost: spent + c.cost,
                    };
                    let same = |b: &&mut Flip| b.changes.last().map(|l| l.column) == Some(c.column);
                    match best.iter_mut().find(same) {
                        Some(b) if flip.cost < b.cost => *b = flip,
                        Some(_) => {}
                        None => best.push(flip),
                    }
                }
                if nearest.is_none_or(|(_, least)| at < least) {
                    nearest = Some((c, at));
                }
            }
            if !best.is_empty() {
                let last = |f: &Flip| f.changes.last().map(|c| self.column(c).to_owned());
                best.sort_by(|a, b| {
                    a.cost
                        .total_cmp(&b.cost)
                        .then_with(|| last(a).cmp(&last(b)))
                });
                best.truncate(SHOWN);
                return Ok(best);
            }
            let Some((c, _)) = nearest else { break };
            row = self.changed(&row, c);
            base.push(c.clone());
        }
        Ok(Vec::new())
    }

    /// A flip as the API tells it, from the row's own cells.
    fn told(&self, f: Flip, cells: &Row) -> pb::Flip {
        let change = |c: Change| {
            let column = &self.parts.get(c.column)?.column;
            let from = cells.get(&column.name).filter(|v| !v.trim().is_empty());
            Some(pb::CellChange {
                column: column.name.clone(),
                from: from.cloned().unwrap_or_else(|| empty_as(column)),
                to: c.to,
            })
        };
        pb::Flip {
            label: self.label(f.label),
            chance: f.chance,
            changes: f.changes.into_iter().filter_map(change).collect(),
        }
    }
}

impl Asks {
    /// Go's `FindFlips`.
    pub(super) async fn find_flips(
        self: &Rc<Self>,
        ctx: Ctx,
        req: pb::FindFlipsRequest,
    ) -> Result<pb::FindFlipsResponse> {
        let p = caller(&ctx)?;
        let db = self.db().await?;
        let (m, e) = self.explainer(&db, p, &req.model_id).await?;
        if e.m.kind.answers != output::CLASS {
            return Err(invalid(&format!("{} answers with a number, so there is no answer to flip. Move the values to see how the number changes.", m.row.name)));
        }
        self.admit(&ctx, &db, p).await?;
        let cells = e.row(&req.fields);
        let row = e.read(cells.clone()).await?;
        let a = e.answer(row.clone()).await?;
        let was = e.top(&a);
        let found = e.flips(&cells, row, was).await?;
        Ok(pb::FindFlipsResponse {
            label: e.label(was),
            chance: a.probability.get(was).map_or(0.0, |v| f64::from(*v)),
            flips: found.into_iter().map(|f| e.told(f, &cells)).collect(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn number(min: f64, max: f64, fill: f64) -> Column {
        Column {
            name: "n".into(),
            kind: NUMBER.into(),
            min,
            max,
            fill,
            ..Column::default()
        }
    }

    #[test]
    fn numbers_are_tried_across_their_range() {
        let tried = |c: &Column, cell: &str| -> Vec<String> {
            numbers(c, cell).into_iter().map(|(to, _)| to).collect()
        };
        let c = number(0.0, 10.0, 4.0);
        let but_three = ["0", "1", "2", "4", "5", "6", "7", "8", "9", "10"];
        assert_eq!(tried(&c, "3"), but_three);
        // An empty cell stands for the average.
        assert!(!tried(&c, "").contains(&"4".to_owned()));
        let half = tried(&c, "2.5");
        assert_eq!(half.first().map(String::as_str), Some("0"));
        assert_eq!(numbers(&c, "0").last(), Some(&("10".to_owned(), 1.0)));
        // Without a range, one around the average and the number.
        assert_eq!(range(&number(0.0, 0.0, 2.0), 5.0), (0.0, 10.0));
        assert_eq!(range(&number(0.0, 0.0, -2.0), 5.0), (-7.0, 10.0));
    }

    #[test]
    fn a_word_is_tried_at_the_others() {
        let mut c = Column {
            kind: CATEGORY.into(),
            values: vec!["a".into(), "b".into()],
            ..Column::default()
        };
        assert_eq!(others(&c, "a"), [("b".to_owned(), WHOLE)]);
        assert_eq!(empty_as(&c), "empty");
        c.kind = YES_NO.into();
        assert_eq!(others(&c, "yes"), [("no".to_owned(), WHOLE)]);
        assert_eq!(others(&c, ""), [("yes".to_owned(), WHOLE)]);
        assert_eq!(empty_as(&c), "no");
    }
}
