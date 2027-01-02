// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Which action turns out best in a situation, such as the next step with a
//! customer (best-action).

use std::sync::Arc;

use mimir_data::schema::{parse_number, CATEGORY};
use mimir_data::text::go_quote;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::cells::{distinct, index, is_yes, numbers, table_error, yes_no};
use super::rows::{
    answer, ask_even_nothing, cell, named, only, part, shares, with, Described, Trees,
};
use super::trees::{Folded, OURS};
use crate::error::{Error, Result};
use crate::learner::{ByCells, Cells, Data, How, Inputs, Learned, Learner, Makes, Task, Watch};
use crate::module::Module;
use crate::tensors::Tensors;

/// The most actions compared.
pub const MOST_ACTIONS: usize = 100;
/// How many actions an answer lists.
pub const LISTED: usize = 5;

/// What a column that says how well an action turned out may be called.
const REWARD: &[&str] = &[
    "reward",
    "revenue",
    "profit",
    "return",
    "gain",
    "converted",
    "conversion",
    "bought",
    "purchased",
    "clicked",
    "click",
    "accepted",
    "success",
    "outcome",
    "result",
    "won",
    "sales",
    "spend",
    "value",
    "score",
];
/// The fewest rows to learn from.
const FEWEST: usize = 20;

/// The model's shape, as its file notes it.
#[derive(Serialize, Deserialize)]
struct Shape {
    tree: Value,
    /// How many numbers describe a situation.
    features: usize,
    actions: usize,
}

/// Answers how well each action is expected to turn out in a situation:
/// the trees are asked about each in turn.
struct Decide {
    trees: Arc<dyn Module>,
    features: usize,
    actions: usize,
}

impl Module for Decide {
    fn width(&self) -> usize {
        self.features
    }

    fn answers(&self) -> usize {
        self.actions
    }

    fn ask(&self, rows: &[f32]) -> Result<Vec<f32>> {
        ask_even_nothing(self, rows)
    }

    fn run(&self, rows: &[f32], out: &mut [f32]) -> Result<()> {
        // Each situation with an action after it: 1 for the one asked
        // about and 0 for the others.
        let wide = self.features + self.actions;
        let mut x = vec![0.0; out.len() / self.actions.max(1) * wide];
        for (i, to) in x.chunks_exact_mut(wide).enumerate() {
            if let Some(row) = rows.get(i * self.features..(i + 1) * self.features) {
                to.iter_mut().zip(row).for_each(|(t, v)| *t = *v);
            }
        }
        for a in 0..self.actions {
            for row in x.chunks_exact_mut(wide) {
                for (k, v) in row.iter_mut().skip(self.features).enumerate() {
                    *v = f32::from(u8::from(k == a));
                }
            }
            let y = self.trees.ask(&x)?;
            let to = out.iter_mut().skip(a).step_by(self.actions);
            to.zip(y).for_each(|(o, v)| *o = v);
        }
        Ok(())
    }
}

/// How well an action turned out: a number, or yes for 1 and no for 0.
fn reward(v: &str) -> Option<f64> {
    let known = yes_no(&[v]) && !v.is_empty();
    parse_number(v).or_else(|| known.then(|| f64::from(u8::from(is_yes(v)))))
}

/// The column that says how each action turned out.
fn outcome(c: &Cells, act: usize) -> Option<usize> {
    let scored = |j: usize| {
        let cells = c.column(j);
        numbers(&cells) || yes_no(&cells)
    };
    (0..c.header.len()).find(|&j| j != act && named(c, j, REWARD) && scored(j))
}

/// The rows with an action and a reward, and those rewards.
fn log(c: &Cells, act: usize, rewarded: usize) -> (Vec<usize>, Vec<f32>) {
    let rows = c.rows.iter().enumerate();
    rows.filter(|(_, r)| !cell(*r, act).is_empty())
        .filter_map(|(i, r)| Some((i, reward(cell(r, rewarded))? as f32)))
        .unzip()
}

/// The columns that describe a situation.
fn situation(c: &Cells, act: usize, rewarded: usize) -> Vec<usize> {
    let all = 0..c.header.len();
    all.filter(|j| *j != act && *j != rewarded).collect()
}

/// What [`best_action`] makes of a table: each row with a number for every
/// action.
fn makes(c: &Cells) -> Makes {
    let at = answer(c).ok();
    let Some((act, rewarded)) = at.and_then(|act| Some((act, outcome(c, act)?))) else {
        return Makes::default();
    };
    let (rows, _) = log(c, act, rewarded);
    let sub = only(c, &rows);
    let actions = distinct(&sub.column(act));
    if actions > MOST_ACTIONS {
        return Makes::default();
    }
    let read = sub.read(&situation(c, act, rewarded));
    Makes {
        rows: rows.len(),
        width: read.width() + actions,
        folded: Folded::of(&read.columns).and(actions),
        beside: 0,
    }
}

/// Learns, from a log of what was done in each situation and how it
/// turned out, which action turns out best in a new one: a contextual
/// bandit, by the direct method. One model of boosted trees learns the
/// reward of each situation and action together, and scores every action
/// for a question.
fn best_action(c: &Cells, w: &dyn Watch) -> Result<Learned> {
    let act = answer(c)?;
    let Some(rewarded) = outcome(c, act) else {
        return table_error("no column says how each action turned out; name one reward, revenue, converted or outcome, holding numbers or yes and no");
    };
    let (rows, rewards) = log(c, act, rewarded);
    let sub = only(c, &rows);
    let done = sub.column(act);
    let actions = index(&done);
    let target = go_quote(&c.target);
    if actions.len() < 2 {
        return table_error(format!(
            "the {target} column names only one action, so there is nothing to choose between"
        ));
    }
    if actions.len() > MOST_ACTIONS {
        return table_error(format!(
            "the {target} column names {} actions; at most {MOST_ACTIONS} can be compared",
            actions.len()
        ));
    }
    if rows.len() < FEWEST {
        return table_error(format!(
            "only {} rows have both an action and how it turned out; at least {FEWEST} are needed",
            rows.len()
        ));
    }
    let d = Described::by(&sub, &situation(c, act, rewarded));
    let wide = d.width + actions.len();
    let mut data = Data {
        x: Vec::with_capacity(rows.len() * wide),
        features: wide,
        y: rewards,
    };
    for (i, a) in done.iter().enumerate() {
        data.x.extend_from_slice(d.row(i));
        data.x
            .extend(actions.iter().map(|b| f32::from(u8::from(a == b))));
    }
    let (train, held) = data.split(0.2, 17);
    let of = Inputs {
        columns: &with(&d.columns, CATEGORY, actions.clone()),
        ..Inputs::default()
    };
    let trees = Trees::beside(train, Some(held.clone()), Task::Regression, &of, w, OURS)?;
    let said = trees.ask(&held.x)?;
    let off: f64 = said
        .iter()
        .zip(&held.y)
        .map(|(p, y)| f64::from((p - y).abs()))
        .sum();
    let shape = Shape {
        tree: trees.shape()?,
        features: d.width,
        actions: actions.len(),
    };
    let mut t = Tensors::new();
    t.put("Trees", &trees.made);
    Ok(Learned {
        model: t.with_shape(serde_json::to_string(&shape)?),
        columns: d.columns,
        labels: actions,
        mae: off / held.rows().max(1) as f64,
        ..Learned::default()
    })
}

fn open(shape: &str, t: &Tensors) -> Result<Arc<dyn Module>> {
    let bad = |e: String| Error::Weights(format!("a decision model's shape: {e}"));
    let s: Shape = serde_json::from_str(shape).map_err(|e| bad(e.to_string()))?;
    if !(1..=MOST_ACTIONS).contains(&s.actions) {
        return Err(bad(format!("{} actions", s.actions)));
    }
    let wide = s.features.saturating_add(s.actions);
    Ok(Arc::new(Decide {
        trees: part(&s.tree, t, "Trees", wide, 1)?,
        features: s.features,
        actions: s.actions,
    }))
}

pub static BEST_ACTION: Learner = Learner {
    how: How::Cells(ByCells {
        learn: best_action,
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

    #[test]
    fn reads_a_reward() {
        assert_eq!(reward("1,250"), Some(1250.0));
        assert_eq!((reward("Yes"), reward("n")), (Some(1.0), Some(0.0)));
        assert_eq!((reward(""), reward("maybe")), (None, None));
    }
}
