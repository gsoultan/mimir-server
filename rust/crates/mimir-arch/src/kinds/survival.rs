// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! How likely something is to happen within a time, such as a customer's next
//! order or its leaving, learned also from the rows where it hasn't happened
//! yet (time-to-event).
//!
//! The time axis is cut into bins; boosted trees learn the chance it
//! happens in each bin given that it hadn't before, and those chances
//! multiply into the chance it happens within any number of days.

use std::sync::Arc;

use mimir_data::gorand::{Pcg, Rand};
use mimir_data::schema::{parse_number, Column, NUMBER};
use mimir_data::text::go_quote;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::cells::{is_yes, numbers, table_error, yes_no, yes_no_labels};
use super::rows::{answer, aside, cell, named, only, part, shares, with, Described, Trees};
use super::trees::{Folded, Settings, OURS};
use crate::error::{Error, Result};
use crate::learner::{ByCells, Cells, Data, How, Inputs, Learned, Learner, Makes, Task, Watch};
use crate::module::{questions, Module};
use crate::tensors::Tensors;

/// The question's time, in the unit of the column of how long each row was
/// watched.
pub const WITHIN: &str = "within_days";

/// What the column of how long each row was watched may be called, and,
/// when none is, one that may be it.
const WATCHED: &[&str] = &[
    "watched", "observed", "duration", "time_to", "time to", "tenure", "elapsed", "followed",
];
const DURATION: &[&str] = &["days", "weeks", "months", "age"];
/// The most bins the time axis is cut into.
const BINS: usize = 20;
/// The most rows learned from, as each becomes up to [`BINS`] of them.
const MOST_ROWS: usize = 30_000;
/// The fewest rows where it happened.
const FEWEST: usize = 20;
/// The surest it can be that it happens in one bin.
const SUREST: f32 = 0.999;
/// The most pairs of rows an order of events is checked on.
const PAIRS: usize = 200_000;

/// The model's shape, as its file notes it.
#[derive(Serialize, Deserialize)]
struct Shape {
    tree: Value,
    /// How many numbers describe a row, without the time asked.
    features: usize,
    /// The bins' bounds, from 0 to the longest time seen.
    edges: Vec<f64>,
}

/// Answers how likely the event is within a time: a row, then the time, to
/// the log of the chance it happens and of the chance it doesn't.
struct Survival {
    trees: Arc<dyn Module>,
    /// Each bin's start and end.
    bins: Vec<(f32, f32)>,
}

impl Survival {
    /// The chance it hasn't happened yet in each row after the time it
    /// ends with: every bin's chance of not happening up to there,
    /// multiplied. A bin the time ends inside counts in proportion.
    fn not_yet(&self, rows: &[f32]) -> Result<Vec<f32>> {
        let width = self.width();
        let mut x = rows.to_vec();
        let within: Vec<f32> = rows
            .chunks_exact(width)
            .map(|r| r.last().copied().filter(|t| !t.is_nan()).unwrap_or(0.0))
            .collect();
        let longest = within.iter().copied().fold(0.0, f32::max);
        let mut log = vec![0f32; within.len()];
        for (lo, hi) in &self.bins {
            if *lo >= longest {
                break; // no row asks about this one or a later one
            }
            // The trees read a bin by its start.
            x.iter_mut()
                .skip(width - 1)
                .step_by(width)
                .for_each(|t| *t = *lo);
            let happens = self.trees.ask(&x)?;
            for ((log, h), t) in log.iter_mut().zip(happens).zip(&within) {
                let part = ((t - lo) / (hi - lo)).clamp(0.0, 1.0);
                *log += (1.0 - h.clamp(0.0, SUREST) * part).ln();
            }
        }
        log.iter_mut().for_each(|l| *l = l.exp());
        Ok(log)
    }
}

impl Module for Survival {
    fn width(&self) -> usize {
        self.trees.width()
    }

    fn answers(&self) -> usize {
        2
    }

    fn run(&self, rows: &[f32], out: &mut [f32]) -> Result<()> {
        questions(self.width(), rows)?;
        let not_yet = self.not_yet(rows)?;
        for (out, p) in out.as_chunks_mut::<2>().0.iter_mut().zip(not_yet) {
            *out = [(1.0 - p + 1e-6).ln(), (p + 1e-6).ln()];
        }
        Ok(())
    }
}

/// The rows of a table that say how long they were watched.
struct Watched {
    rows: Vec<usize>,
    time: Vec<f64>,
    happened: Vec<bool>,
}

impl Watched {
    /// Those of c, which says how long in column dur and whether it happened
    /// in column ans: [`MOST_ROWS`] at most, picked by rng.
    fn read(c: &Cells, ans: usize, dur: usize, rng: &mut Rand) -> Watched {
        let mut of = Watched {
            rows: Vec::new(),
            time: Vec::new(),
            happened: Vec::new(),
        };
        for (i, r) in c.rows.iter().enumerate() {
            let said = cell(r, ans);
            let time = parse_number(cell(r, dur)).filter(|t| *t > 0.0);
            if let (Some(t), false) = (time, said.is_empty()) {
                of.rows.push(i);
                of.time.push(t);
                of.happened.push(is_yes(said));
            }
        }
        if of.rows.len() > MOST_ROWS {
            let mut some = rng.perm(of.rows.len());
            some.truncate(MOST_ROWS);
            some.sort_unstable();
            of = of.take(&some);
        }
        of
    }

    /// How long row i was watched, and whether it happened.
    fn at(&self, i: usize) -> (f64, bool) {
        let time = self.time.get(i).copied().unwrap_or_default();
        (time, self.happened.get(i).copied().unwrap_or(false))
    }

    /// The rows at these places.
    fn take(&self, at: &[usize]) -> Watched {
        let (time, happened) = at.iter().map(|&i| self.at(i)).unzip();
        Watched {
            rows: at
                .iter()
                .filter_map(|&i| self.rows.get(i).copied())
                .collect(),
            time,
            happened,
        }
    }

    /// The times it happened at, soonest first.
    fn seen(&self) -> Vec<f64> {
        let all = self.time.iter().zip(&self.happened);
        let mut out: Vec<f64> = all.filter(|(_, h)| **h).map(|(t, _)| *t).collect();
        out.sort_by(f64::total_cmp);
        out
    }

    /// The bounds of bins that hold about as many events each. seen are
    /// the times of those.
    fn edges(&self, seen: &[f64]) -> Vec<f64> {
        let mut out = vec![0.0];
        let mut last = 0.0;
        let ends = (1..BINS).filter_map(|k| seen.get(k * seen.len() / BINS));
        let longest = self.time.iter().copied().fold(0.0, f64::max);
        for &e in ends.chain([&longest]) {
            if e > last {
                out.push(e);
                last = e;
            }
        }
        out
    }

    /// The bins row i was watched in: where each starts, and whether it
    /// happened in it, which is then the last. A bin it left part way
    /// through counts when it was watched for at least half of it.
    fn bins<'a>(&self, i: usize, edges: &'a [f64]) -> impl Iterator<Item = (f64, bool)> + 'a {
        let (time, happened) = self.at(i);
        let mut over = false;
        edges.windows(2).map_while(move |bin| {
            let &[lo, hi] = bin else { return None };
            if over || time <= lo {
                return None;
            }
            let now = happened && time <= hi;
            if !now && time < hi && time - lo < (hi - lo) / 2.0 {
                return None;
            }
            over = now;
            Some((lo, now))
        })
    }

    /// One row for each bin a row was watched in: its numbers and the
    /// bin's start, and 1 if it happened in that bin.
    fn by_bin(&self, d: &Described, rows: &[usize], edges: &[f64]) -> Data {
        let many = rows.iter().map(|&i| self.bins(i, edges).count()).sum();
        let mut out = Data {
            x: Vec::with_capacity(many * (d.width + 1)),
            features: d.width + 1,
            y: Vec::with_capacity(many),
        };
        for &i in rows {
            for (start, now) in self.bins(i, edges) {
                out.x.extend_from_slice(d.row(i));
                out.x.push(start as f32);
                out.y.push(f32::from(u8::from(now)));
            }
        }
        out
    }
}

/// The share of pairs of rows whose order of events the risks get right:
/// 0.5 is guessing and 1 is always right.
fn concordance(risk: &[f32], of: &Watched, r: &mut Rand) -> f64 {
    let n = risk.len();
    let (mut right, mut pairs) = (0.0, 0usize);
    for _ in 0..PAIRS.min(n.saturating_mul(n)) {
        let (i, j) = (r.int_n(n), r.int_n(n));
        let ((sooner, happened), (later, _)) = (of.at(i), of.at(j));
        if !happened || sooner >= later {
            continue; // only a pair whose first event is seen can be ordered
        }
        pairs += 1;
        let (a, b) = (risk.get(i), risk.get(j));
        if a > b {
            right += 1.0;
        } else if a == b {
            right += 0.5;
        }
    }
    right / pairs.max(1) as f64
}

/// The column that says how long each row was watched.
fn watched_column(c: &Cells, ans: usize) -> Option<usize> {
    [WATCHED, DURATION].iter().find_map(|words| {
        (0..c.header.len()).find(|&j| j != ans && named(c, j, words) && numbers(&c.column(j)))
    })
}

/// The columns that describe a row, beside whether it happened and how long
/// it was watched.
fn others(c: &Cells, ans: usize, dur: usize) -> Vec<usize> {
    let all = 0..c.header.len();
    all.filter(|j| *j != ans && *j != dur).collect()
}

/// What draws the rows learned from, and those kept aside.
fn draw() -> Rand {
    Rand::new(Pcg::new(19, 23))
}

/// What [`time_to_event`] makes of a table: a row for each bin of each.
fn makes(c: &Cells) -> Makes {
    let at = answer(c)
        .ok()
        .and_then(|ans| Some((ans, watched_column(c, ans)?)));
    let Some((ans, dur)) = at else {
        return Makes::default();
    };
    let of = Watched::read(c, ans, dur, &mut draw());
    let edges = of.edges(&of.seen());
    let rows = (0..of.rows.len()).map(|i| of.bins(i, &edges).count());
    let read = only(c, &of.rows).read(&others(c, ans, dur));
    Makes {
        rows: rows.sum(),
        width: read.width() + 1,
        folded: Folded::of(&read.columns),
        beside: 0,
    }
}

/// Learns the time until the yes of a yes-or-no answer column from a
/// column of how long each row was watched: until it happened when the
/// answer is yes, or until now when it is no.
fn time_to_event(c: &Cells, w: &dyn Watch) -> Result<Learned> {
    let ans = answer(c)?;
    let events = c.column(ans);
    if !yes_no(&events) {
        return table_error(format!(
            "the {} column needs yes or no: yes when it happened, no when it hasn't yet",
            go_quote(&c.target)
        ));
    }
    let Some(dur) = watched_column(c, ans) else {
        return table_error("no column says how long each row was watched; name one like days_watched, in days: until it happened, or until now if it hasn't");
    };
    let mut rng = draw();
    let of = Watched::read(c, ans, dur, &mut rng);
    let n = of.rows.len();
    let seen = of.seen();
    if seen.len() < FEWEST || n == seen.len() && seen.len() < 50 {
        return table_error(format!(
            "only {} rows say it happened; at least {FEWEST} are needed",
            seen.len()
        ));
    }
    let edges = of.edges(&seen);
    if edges.len() < 2 {
        return table_error("every row has the same time, so there is nothing to learn about when");
    }

    let d = Described::by(&only(c, &of.rows), &others(c, ans, dur));
    let order = rng.perm(n);
    let (held, train) = aside(&order, 5);
    let beside = Some(of.by_bin(&d, held, &edges)).filter(|h| h.rows() > 0);
    let settings = Settings { leaf: 20.0, ..OURS };
    let train = of.by_bin(&d, train, &edges);
    let read = with(&d.columns, NUMBER, Vec::new());
    let known = Inputs {
        columns: &read,
        ..Inputs::default()
    };
    let trees = Trees::beside(train, beside, Task::Regression, &known, w, settings)?;
    let shape = Shape {
        tree: trees.shape()?,
        features: d.width,
        edges,
    };
    let mut t = Tensors::new();
    t.put("Trees", &trees.made);

    // Scored by who it happens to first: how likely it is by the usual
    // time.
    let usual = seen.get(seen.len() / 2).copied().unwrap_or_default();
    let model = opened(&shape, &t)?;
    let mut asked = Vec::with_capacity(held.len() * (d.width + 1));
    for &i in held {
        asked.extend_from_slice(d.row(i));
        asked.push(usual as f32);
    }
    let mut risk = model.not_yet(&asked)?;
    risk.iter_mut().for_each(|p| *p = 1.0 - *p);
    let accuracy = concordance(&risk, &of.take(held), &mut rng);

    let mut columns = d.columns;
    columns.push(Column {
        name: WITHIN.into(),
        kind: NUMBER.into(),
        fill: usual.round(),
        ..Column::default()
    });
    let (yes, no) = yes_no_labels(&events);
    Ok(Learned {
        model: t.with_shape(serde_json::to_string(&shape)?),
        columns,
        labels: vec![yes, no],
        accuracy,
        ..Learned::default()
    })
}

fn opened(s: &Shape, t: &Tensors) -> Result<Survival> {
    let bins: Vec<(f32, f32)> = s
        .edges
        .windows(2)
        .filter_map(|e| Some((*e.first()? as f32, *e.get(1)? as f32)))
        .collect();
    if bins.is_empty() || !bins.iter().all(|(lo, hi)| lo < hi) {
        return Err(Error::Weights(
            "a survival model whose times don't rise".into(),
        ));
    }
    Ok(Survival {
        trees: part(&s.tree, t, "Trees", s.features.saturating_add(1), 1)?,
        bins,
    })
}

fn open(shape: &str, t: &Tensors) -> Result<Arc<dyn Module>> {
    let s: Shape = serde_json::from_str(shape)
        .map_err(|e| Error::Weights(format!("a survival model's shape: {e}")))?;
    Ok(Arc::new(opened(&s, t)?))
}

pub static TIME_TO_EVENT: Learner = Learner {
    how: How::Cells(ByCells {
        learn: time_to_event,
        makes,
        keeps: shares,
    }),
    build: open,
    merge: None,
    holds_back: false,
};

#[cfg(test)]
mod tests {
    use super::*;

    fn watched(all: &[(f64, bool)]) -> Watched {
        Watched {
            rows: (0..all.len()).collect(),
            time: all.iter().map(|(t, _)| *t).collect(),
            happened: all.iter().map(|(_, h)| *h).collect(),
        }
    }

    #[test]
    fn a_row_becomes_one_for_each_bin() {
        let of = watched(&[(15.0, true), (15.0, false), (14.0, false), (30.0, false)]);
        let d = Described {
            columns: Vec::new(),
            x: vec![1.0, 2.0, 3.0, 4.0],
            width: 1,
        };
        let edges = [0.0, 10.0, 20.0, 30.0];
        let by = |i: usize| of.by_bin(&d, &[i], &edges);
        assert_eq!(by(0).x, [1.0, 0.0, 1.0, 10.0]);
        assert_eq!(by(0).y, [0.0, 1.0]);
        // Watched for half of the second bin, and for less.
        assert_eq!(by(1).y, [0.0, 0.0]);
        assert_eq!(by(2).y, [0.0]);
        assert_eq!(by(3).x, [4.0, 0.0, 4.0, 10.0, 4.0, 20.0]);
    }

    #[test]
    fn bins_hold_as_many_events_each() {
        let all: Vec<(f64, bool)> = (1..=40).map(|t| (f64::from(t), t <= 20)).collect();
        let of = watched(&all);
        let edges = of.edges(&of.seen());
        assert_eq!(edges.first(), Some(&0.0));
        assert_eq!(edges.last(), Some(&40.0));
        assert_eq!(edges.len(), 21);
        assert!(edges.is_sorted_by(|a, b| a < b));
    }

    #[test]
    fn scores_who_goes_first() {
        let of = watched(&[(1.0, true), (2.0, true), (3.0, false)]);
        let mut r = Rand::new(Pcg::new(1, 2));
        assert_eq!(concordance(&[0.9, 0.5, 0.1], &of, &mut r), 1.0);
        assert_eq!(concordance(&[0.1, 0.5, 0.9], &of, &mut r), 0.0);
        assert_eq!(concordance(&[0.5; 3], &of, &mut r), 0.5);
        assert_eq!(concordance(&[], &watched(&[]), &mut r), 0.0);
    }
}
