// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! How much an action changes the outcome for a row: who buys because of the
//! coupon rather than anyway (who-to-target).

use std::sync::Arc;

use ferrostat::ml::Loss;
use mimir_data::gorand::{Pcg, Rand};
use mimir_data::schema::{go_lower, parse_number};
use mimir_data::text::go_quote;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::cells::{index, is_yes, numbers, table_error, yes_no};
use super::rows::{
    answer, cell, chances, made_from, named, only, part, quantile, shares, Described, Trees,
    YES_OR_NO,
};
use super::trees::{Settings, SHALLOW};
use crate::error::{Error, Result};
use crate::learner::{ByCells, Cells, How, Learned, Learner, Makes, Stage, Task, Watch};
use crate::module::{questions, Module};
use crate::sheet::Row;
use crate::tensors::Tensors;

/// What the column of who got the action may be called: the offer, the
/// call, the coupon.
const ACTION: &[&str] = &[
    "treat",
    "offer",
    "coupon",
    "voucher",
    "promo",
    "campaign",
    "contacted",
    "called",
    "emailed",
    "mailed",
    "sent",
    "received",
    "exposed",
    "targeted",
    "variant",
    "group",
    "arm",
    "discounted",
    "got_",
    "given",
];
/// The value of a two-valued column that means no action: the control
/// group. The first two may be a part of it.
const CONTROL_IN: [&str; 2] = ["control", "holdout"];
const CONTROL: &[&str] = &[
    "hold-out",
    "hold out",
    "none",
    "no offer",
    "no_offer",
    "untreated",
    "baseline",
    "kontrol",
    "tidak",
];
/// The fewest rows each group, with and without the action, needs.
const EACH_GROUP: usize = 30;
/// The fewest rows of which some are kept aside to score.
const FEWEST_PARTED: usize = 200;
/// The most trees that learn one group's outcome.
const TREES: usize = 300;

/// The model's shape, as its file notes it.
#[derive(Serialize, Deserialize)]
struct Shape {
    with: Value,
    without: Value,
    features: usize,
    /// The outcome is yes or no, so each half answers its chance;
    /// otherwise a number.
    chance: bool,
}

/// Answers the difference the action makes, the outcome with it and the
/// outcome without it.
struct Uplift {
    with: Arc<dyn Module>,
    without: Arc<dyn Module>,
    chance: bool,
}

impl Module for Uplift {
    fn width(&self) -> usize {
        self.with.width()
    }

    fn answers(&self) -> usize {
        3
    }

    fn run(&self, rows: &[f32], out: &mut [f32]) -> Result<()> {
        questions(self.width(), rows)?;
        let (mut with, mut without) = (self.with.ask(rows)?, self.without.ask(rows)?);
        if self.chance {
            with = chances(&with).collect();
            without = chances(&without).collect();
        }
        let out = out.as_chunks_mut::<3>().0.iter_mut();
        for ((out, a), b) in out.zip(with).zip(without) {
            *out = [a - b, a, b];
        }
        Ok(())
    }
}

/// Which column says who got the action, and what it says of those who
/// did.
struct Action {
    column: usize,
    /// None when it says yes or no.
    got: Option<String>,
}

impl Action {
    /// Finds it among all columns but the outcome's.
    fn find(c: &Cells, outcome: usize) -> Result<Action> {
        let found = (0..c.header.len())
            .filter(|&j| j != outcome && named(c, j, ACTION))
            .map(|j| (j, index(&c.column(j))))
            .find(|(_, values)| values.len() == 2);
        let Some((column, values)) = found else {
            return table_error("no column says who got the action; add a yes or no column named like got_offer, contacted or treated, or a group column of test and control");
        };
        if yes_no(&values) {
            return Ok(Action { column, got: None });
        }
        let is_control = |v: &String| {
            let v = go_lower(v);
            CONTROL_IN.iter().any(|w| v.contains(w)) || CONTROL.contains(&v.as_str())
        };
        let name = go_quote(c.header.get(column).map_or("", String::as_str));
        let mut values = values.into_iter();
        let (Some(a), Some(b)) = (values.next(), values.next()) else {
            return table_error(format!("the {name} column says too little"));
        };
        let got = if is_control(&b) {
            a
        } else if is_control(&a) {
            b
        } else {
            return table_error(format!("the {name} column holds {a} and {b}; say which is no action by naming it control, or use yes and no"));
        };
        Ok(Action {
            column,
            got: Some(got),
        })
    }

    /// Whether a row got it; None when it doesn't say.
    fn took(&self, r: Row<'_>) -> Option<bool> {
        let v = cell(r, self.column);
        (!v.is_empty()).then(|| match &self.got {
            Some(got) => v == got,
            None => is_yes(v),
        })
    }
}

/// The chance a random row with pos scores above a random one without,
/// each row counting its weight.
fn weighted_auc(rows: &mut [(f64, f64, bool)]) -> f64 {
    rows.sort_by(|a, b| a.0.total_cmp(&b.0));
    // The weights so far: of the negatives below, and of all of each.
    let (mut below, mut yes, mut sum) = (0.0, 0.0, 0.0);
    for same in rows.chunk_by(|a, b| a.0 == b.0) {
        let of = |pos: bool| -> f64 {
            let those = same.iter().filter(|(_, _, p)| *p == pos);
            those.map(|(_, w, _)| w).sum()
        };
        let (tp, tn) = (of(true), of(false));
        sum += tp * (below + tn / 2.0);
        below += tn;
        yes += tp;
    }
    if yes == 0.0 || below == 0.0 {
        return 0.0;
    }
    sum / (yes * below)
}

/// The rows that say who got the action and how they turned out.
struct Log {
    treated: Vec<bool>,
    y: Vec<f32>,
    /// The outcome is yes or no.
    chance: bool,
}

/// The models of the outcome with the action and without it.
struct Halves {
    with: Trees,
    without: Trees,
}

impl Log {
    fn got(&self, i: usize) -> bool {
        self.treated.get(i).copied().unwrap_or(false)
    }

    fn outcome(&self, i: usize) -> f32 {
        self.y.get(i).copied().unwrap_or_default()
    }

    /// Learns the outcome of those of rows that got the action, or that
    /// didn't.
    fn fit(&self, d: &Described, rows: &[usize], got: bool, w: &dyn Watch) -> Result<Trees> {
        let rows: Vec<usize> = rows
            .iter()
            .copied()
            .filter(|&i| self.got(i) == got)
            .collect();
        let data = d.data(&rows, |i| self.outcome(i));
        if self.chance && !(data.y.contains(&1.0) && data.y.contains(&0.0)) {
            let with = if got { "with" } else { "without" };
            return table_error(format!(
                "every row {with} the action turned out the same, so there is nothing to compare"
            ));
        }
        let task = if self.chance {
            YES_OR_NO
        } else {
            Task::Regression
        };
        let settings = Settings {
            trees: TREES,
            ..SHALLOW
        };
        let loss = Loss::SquaredError;
        Trees::grow(&data, task, &d.columns, w, settings, loss)
    }

    /// Learns both. The first of them is step at of four.
    fn halves(&self, d: &Described, rows: &[usize], at: usize, w: &dyn Watch) -> Result<Halves> {
        let stage = |at| Stage {
            of: 4,
            at,
            whole: w,
        };
        Ok(Halves {
            with: self.fit(d, rows, true, &stage(at))?,
            without: self.fit(d, rows, false, &stage(at + 1))?,
        })
    }

    /// Scores halves on rows kept aside. No row shows both outcomes, so it
    /// is by the transformed outcome: a row that got the action and turned
    /// out well, or one that didn't and turned out badly, weighed so both
    /// groups count alike.
    fn score(&self, d: &Described, m: &Halves, held: &[usize]) -> Result<f64> {
        let x = d.take(held);
        let ask = |m: &Trees| {
            if self.chance {
                m.chances(&x)
            } else {
                m.ask(&x)
            }
        };
        let (with, without) = (ask(&m.with)?, ask(&m.without)?);
        let well = if self.chance {
            0.5
        } else {
            let mut all: Vec<f64> = held.iter().map(|&i| self.outcome(i).into()).collect();
            all.sort_by(f64::total_cmp);
            quantile(&all, 0.5) as f32
        };
        let treated = self.treated.iter().filter(|t| **t).count();
        let share = treated as f64 / self.treated.len().max(1) as f64;
        let mut rows: Vec<(f64, f64, bool)> = held
            .iter()
            .zip(with.iter().zip(&without))
            .map(|(&i, (a, b))| {
                let (difference, well) = (f64::from(a - b), self.outcome(i) > well);
                if self.got(i) {
                    (difference, 1.0 / share, well)
                } else {
                    (difference, 1.0 / (1.0 - share), !well)
                }
            })
            .collect();
        Ok(weighted_auc(&mut rows))
    }
}

/// What [`who_to_target`] makes of a table.
fn makes(c: &Cells) -> Makes {
    let found = answer(c).and_then(|out| Ok((out, Action::find(c, out)?)));
    let Ok((out, action)) = found else {
        return Makes::default();
    };
    made_from(c, &[out, action.column], |r| {
        !cell(r, out).is_empty() && action.took(r).is_some()
    })
}

/// Learns, from rows of who got an action and how each turned out, how
/// much the action changes the outcome for each row. One set of boosted
/// trees learns the outcome with the action and another without (a
/// T-learner), and the answer is their difference.
fn who_to_target(c: &Cells, w: &dyn Watch) -> Result<Learned> {
    let out = answer(c)?;
    let cells = c.column(out);
    let chance = yes_no(&cells);
    if !chance && !numbers(&cells) {
        return table_error(format!("the {} column says how each row turned out; it needs yes and no, like bought, or a number, like spend", go_quote(&c.target)));
    }
    let action = Action::find(c, out)?;
    let mut log = Log {
        treated: Vec::new(),
        y: Vec::new(),
        chance,
    };
    let mut rows = Vec::new();
    for (i, r) in c.rows.iter().enumerate() {
        let said = cell(r, out);
        let y = if said.is_empty() {
            None
        } else if chance {
            Some(f32::from(u8::from(is_yes(said))))
        } else {
            parse_number(said).map(|v| v as f32)
        };
        if let (Some(t), Some(y)) = (action.took(r), y) {
            rows.push(i);
            log.treated.push(t);
            log.y.push(y);
        }
    }
    let n = rows.len();
    let treated = log.treated.iter().filter(|t| **t).count();
    if treated < EACH_GROUP || n - treated < EACH_GROUP {
        return table_error(format!("{treated} rows got the action and {} didn't; each group needs at least {EACH_GROUP} rows to compare", n - treated));
    }
    let sub = only(c, &rows);
    let d = Described::by(&sub, &sub.situation(&[out, action.column]));
    if d.width == 0 {
        return table_error(
            "no column describes the rows; add some, like age, plan or past orders",
        );
    }
    let mut accuracy = 0.0;
    if n >= FEWEST_PARTED {
        let order = Rand::new(Pcg::new(61, 67)).perm(n);
        let (held, train) = order.split_at(n * 3 / 10);
        accuracy = log.score(&d, &log.halves(&d, train, 0, w)?, held)?;
    }
    let all: Vec<usize> = (0..n).collect();
    let halves = log.halves(&d, &all, 2, w)?;
    let shape = Shape {
        with: halves.with.shape()?,
        without: halves.without.shape()?,
        features: d.width,
        chance,
    };
    let mut t = Tensors::new();
    t.put("With", &halves.with.made);
    t.put("Without", &halves.without.made);
    let action = c.header.get(action.column).map_or("", String::as_str);
    let of = if chance { "chance of " } else { "" };
    let target = &c.target;
    Ok(Learned {
        model: t.with_shape(serde_json::to_string(&shape)?),
        columns: d.columns,
        labels: vec![
            format!("extra {of}{target} from {action}"),
            format!("{of}{target} with {action}"),
            format!("{of}{target} without {action}"),
        ],
        accuracy,
        ..Learned::default()
    })
}

fn open(shape: &str, t: &Tensors) -> Result<Arc<dyn Module>> {
    let s: Shape = serde_json::from_str(shape)
        .map_err(|e| Error::Weights(format!("an uplift model's shape: {e}")))?;
    let answers = if s.chance { 2 } else { 1 };
    let half = |shape: &Value, name: &str| part(shape, t, name, s.features, answers);
    Ok(Arc::new(Uplift {
        with: half(&s.with, "With")?,
        without: half(&s.without, "Without")?,
        chance: s.chance,
    }))
}

pub static WHO_TO_TARGET: Learner = Learner {
    how: How::Cells(ByCells {
        learn: who_to_target,
        makes,
        keeps: shares,
    }),
    build: open,
    merge: None,
    holds_back: false,
};

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn weighs_a_ranking() {
        let mut rows = [(0.9, 2.0, true), (0.1, 1.0, false), (0.5, 1.0, false)];
        assert_eq!(weighted_auc(&mut rows), 1.0);
        let mut rows = [(0.5, 2.0, true), (0.5, 1.0, false)];
        assert_eq!(weighted_auc(&mut rows), 0.5);
        let mut rows = [(0.3, 1.0, true), (0.1, 1.0, false), (0.5, 3.0, false)];
        assert_eq!(weighted_auc(&mut rows), 0.25);
        assert_eq!(weighted_auc(&mut []), 0.0);
    }

    #[test]
    fn finds_who_got_the_action() {
        let table = |values: [&str; 2]| Cells {
            header: vec!["bought".into(), "Group".into()],
            rows: values.iter().map(|v| ["yes", *v]).collect(),
            ..Cells::default()
        };
        let took = |values: [&str; 2]| {
            let c = table(values);
            let a = Action::find(&c, 0).unwrap();
            c.rows.iter().map(|r| a.took(r)).collect::<Vec<_>>()
        };
        assert_eq!(took(["yes", "no"]), [Some(true), Some(false)]);
        assert_eq!(took(["Control group", "test"]), [Some(false), Some(true)]);
        assert_eq!(took(["mail", "None"]), [Some(true), Some(false)]);
        assert!(Action::find(&table(["red", "blue"]), 0).is_err());
        assert!(Action::find(&table(["red", "red"]), 0).is_err());
    }
}
