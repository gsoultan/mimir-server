// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! A step of a scale, like 1 to 5 stars or low, medium and high
//! (rating-scale).

use std::sync::Arc;

use ferrostat::ml::Loss;
use mimir_data::gorand::{Pcg, Rand};
use mimir_data::schema::{go_lower, parse_number};
use mimir_data::text::go_quote;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::cells::{index, numbers, table_error};
use super::rows::{answer, answered, aside, cell, only, part, shares, Described, Trees};
use super::trees::SHALLOW;
use crate::error::{Error, Result};
use crate::learner::{ByCells, Cells, How, Learned, Learner, Stage, Task, Watch};
use crate::module::{questions, Module};
use crate::tensors::Tensors;

/// Answers that come in an order, lowest first, in English and
/// Indonesian. A column's answers must all be on one of them.
const SCALES: &[&[&str]] = &[
    &["very low", "low", "medium", "high", "very high"],
    &["very low", "low", "moderate", "high", "very high"],
    &["none", "low", "medium", "high", "critical"],
    &[
        "very poor",
        "poor",
        "fair",
        "good",
        "very good",
        "excellent",
    ],
    &["terrible", "bad", "ok", "good", "great"],
    &["very bad", "bad", "neutral", "good", "very good"],
    &[
        "very dissatisfied",
        "dissatisfied",
        "neutral",
        "satisfied",
        "very satisfied",
    ],
    &[
        "strongly disagree",
        "disagree",
        "neutral",
        "agree",
        "strongly agree",
    ],
    &["never", "rarely", "sometimes", "often", "always"],
    &["xxs", "xs", "s", "m", "l", "xl", "xxl", "xxxl"],
    &["extra small", "small", "medium", "large", "extra large"],
    &["cold", "cool", "warm", "hot"],
    &["bronze", "silver", "gold", "platinum"],
    &[
        "sangat rendah",
        "rendah",
        "sedang",
        "tinggi",
        "sangat tinggi",
    ],
    &["sangat buruk", "buruk", "cukup", "baik", "sangat baik"],
    &[
        "sangat tidak puas",
        "tidak puas",
        "netral",
        "puas",
        "sangat puas",
    ],
    &[
        "sangat tidak setuju",
        "tidak setuju",
        "netral",
        "setuju",
        "sangat setuju",
    ],
    &["kecil", "sedang", "besar"],
];

/// The fewest and the most steps a scale can have.
const FEWEST_STEPS: usize = 3;
const MOST_STEPS: usize = 20;
/// The fewest rows of which some are kept aside to score.
const FEWEST_PARTED: usize = 50;

/// The answers in their order, lowest first; None when they are not a scale a
/// rating model can learn.
pub fn scale(answers: &[String]) -> Option<Vec<String>> {
    (FEWEST_STEPS..=MOST_STEPS)
        .contains(&answers.len())
        .then(|| ordered(answers))
        .flatten()
}

/// The answers in their order, lowest first, or None when they have none
/// it knows: numbers, or words on one of [`SCALES`].
fn ordered(answers: &[String]) -> Option<Vec<String>> {
    let by = |place: &dyn Fn(&String) -> Option<f64>| {
        let mut placed: Vec<(f64, &String)> = answers
            .iter()
            .map(|a| Some((place(a)?, a)))
            .collect::<Option<_>>()?;
        placed.sort_by(|a, b| a.0.total_cmp(&b.0));
        Some(placed.into_iter().map(|(_, a)| a.clone()).collect())
    };
    if numbers(answers) {
        return by(&|a| parse_number(a));
    }
    SCALES.iter().find_map(|words| {
        by(&|a| {
            let a = go_lower(&a.replace('_', " "));
            let a = a.split_whitespace().collect::<Vec<_>>().join(" ");
            words.iter().position(|w| *w == a).map(|k| k as f64)
        })
    })
}

/// The model's shape, as its file notes it.
#[derive(Serialize, Deserialize)]
struct Shape {
    tree: Value,
    steps: usize,
    /// How far, in steps, the answers usually fall from the trees' number,
    /// as a logistic's scale.
    spread: f64,
}

/// Answers the log of each step's chance. The trees answer a number on the
/// scale, and the chance of each step is how much of a logistic curve
/// around it falls between the step's halfway marks, so near steps are
/// likelier than far ones.
struct Rating {
    trees: Arc<dyn Module>,
    steps: usize,
    spread: f32,
}

impl Module for Rating {
    fn width(&self) -> usize {
        self.trees.width()
    }

    fn answers(&self) -> usize {
        self.steps
    }

    fn run(&self, rows: &[f32], out: &mut [f32]) -> Result<()> {
        questions(self.width(), rows)?;
        let at = self.trees.ask(rows)?;
        for (out, at) in out.chunks_exact_mut(self.steps).zip(at) {
            let mut below = 0.0;
            for (k, o) in out.iter_mut().enumerate() {
                let to = if k + 1 == self.steps {
                    1.0
                } else {
                    let mark = k as f32 + 0.5;
                    1.0 / (1.0 + (-(mark - at) / self.spread).exp())
                };
                *o = (to - below).max(1e-6).ln();
                below = to;
            }
        }
        Ok(())
    }
}

/// How well steps were picked for rows kept aside.
struct Score {
    /// See [`Shape::spread`].
    spread: f64,
    right: f64,
    /// How many steps off they usually are.
    off: f64,
}

impl Score {
    /// Of answers on the scale to rows whose steps are want.
    fn of(answers: &[f32], want: &[f32], steps: usize) -> Score {
        let n = want.len().max(1) as f64;
        let (mut sq, mut right, mut off) = (0.0, 0usize, 0.0);
        for (p, want) in answers.iter().zip(want) {
            let (p, want) = (f64::from(*p), f64::from(*want));
            sq += (p - want) * (p - want);
            let step = p.clamp(0.0, (steps - 1) as f64).round();
            right += usize::from(step == want);
            off += (step - want).abs();
        }
        let spread = (sq / n).sqrt() * 3f64.sqrt() / std::f64::consts::PI;
        Score {
            spread: spread.max(0.15),
            right: right as f64 / n,
            off: off / n,
        }
    }
}

/// Learns to pick a step of a scale by boosted trees on the step's place
/// in it, so that answering 4 for a 5 counts as nearly right and 1 as far
/// off.
fn rating_scale(c: &Cells, w: &dyn Watch) -> Result<Learned> {
    let ans = answer(c)?;
    let rows: Vec<usize> = (0..c.rows.len())
        .filter(|&i| c.rows.get(i).is_some_and(|r| !cell(r, ans).is_empty()))
        .collect();
    let sub = only(c, &rows);
    let said = sub.column(ans);
    let target = go_quote(&c.target);
    let Some(steps) = ordered(&index(&said)) else {
        return table_error(format!("the answers of {target} don't come in an order it knows; use numbers, like 1 to 5, or words like low, medium and high"));
    };
    if steps.len() < FEWEST_STEPS {
        return table_error(format!("the {target} column has {} answers; a scale needs at least 3, and for 2 pick Yes or no", steps.len()));
    }
    if steps.len() > MOST_STEPS {
        return table_error(format!("the {target} column has {} different answers; a scale has at most {MOST_STEPS} steps, so pick A number instead", steps.len()));
    }
    let d = Described::by(&sub, &sub.situation(&[ans]));
    if d.width == 0 {
        return table_error(
            "no column describes the rows; add some, like price, delivery days or category",
        );
    }
    let place = |v: &&str| steps.iter().position(|s| s == v).unwrap_or(0) as f32;
    let y: Vec<f32> = said.iter().map(place).collect();
    let of = |i: usize| y.get(i).copied().unwrap_or_default();
    let fit = |rows: &[usize], at: usize| {
        let stage = Stage {
            of: 2,
            at,
            whole: w,
        };
        let loss = Loss::SquaredError;
        let data = d.data(rows, of);
        Trees::grow(&data, Task::Regression, &d.columns, &stage, SHALLOW, loss)
    };
    // The spread and the score come from rows kept aside.
    let n = rows.len();
    let mut score = Score {
        spread: 0.5,
        right: 0.0,
        off: 0.0,
    };
    if n >= FEWEST_PARTED {
        let order = Rand::new(Pcg::new(71, 73)).perm(n);
        let (held, train) = aside(&order, 5);
        let want: Vec<f32> = held.iter().map(|&i| of(i)).collect();
        score = Score::of(&fit(train, 0)?.ask(&d.take(held))?, &want, steps.len());
    }
    let all: Vec<usize> = (0..n).collect();
    let trees = fit(&all, 1)?;
    let shape = Shape {
        tree: trees.shape()?,
        steps: steps.len(),
        spread: score.spread,
    };
    let mut t = Tensors::new();
    t.put("Tree", &trees.made);
    Ok(Learned {
        model: t.with_shape(serde_json::to_string(&shape)?),
        columns: d.columns,
        labels: steps,
        accuracy: score.right,
        mae: score.off,
        ..Learned::default()
    })
}

fn open(shape: &str, t: &Tensors) -> Result<Arc<dyn Module>> {
    let bad = |e: String| Error::Weights(format!("a rating model's shape: {e}"));
    let s: Shape = serde_json::from_str(shape).map_err(|e| bad(e.to_string()))?;
    let spread = s.spread as f32;
    if !(1..=MOST_STEPS).contains(&s.steps) || spread.is_nan() || spread <= 0.0 {
        return Err(bad(format!("{} steps {spread} apart", s.steps)));
    }
    let width = s.tree.get("Features").and_then(Value::as_u64);
    let width = width.and_then(|w| usize::try_from(w).ok()).unwrap_or(0);
    Ok(Arc::new(Rating {
        trees: part(&s.tree, t, "Tree", width, 1)?,
        steps: s.steps,
        spread,
    }))
}

pub static RATING_SCALE: Learner = Learner {
    how: How::Cells(ByCells {
        learn: rating_scale,
        makes: |c| answered(c, |v| !v.is_empty()),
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

    fn put(v: &[&str]) -> Option<Vec<String>> {
        let v: Vec<String> = v.iter().map(|v| (*v).to_owned()).collect();
        scale(&v)
    }

    #[test]
    fn puts_answers_in_order() {
        assert_eq!(put(&["10", "2", "5"]).unwrap(), ["2", "5", "10"]);
        assert_eq!(
            put(&["High", "low", "very_low", " Medium"]).unwrap(),
            ["very_low", "low", " Medium", "High"]
        );
        assert_eq!(
            put(&["Puas", "netral", "tidak  puas"]).unwrap(),
            ["tidak  puas", "netral", "Puas"]
        );
        assert!(put(&["red", "green", "blue"]).is_none());
        assert!(put(&["1", "2"]).is_none());
        assert!(put(&["low", "2", "high"]).is_none());
    }

    #[test]
    fn scores_steps() {
        let s = Score::of(&[-3.0, 1.4, 2.0], &[0.0, 1.0, 4.0], 5);
        assert!((s.right - 2.0 / 3.0).abs() < 1e-12 && (s.off - 2.0 / 3.0).abs() < 1e-12);
        assert!(Score::of(&[1.0], &[1.0], 5).spread == 0.15);
    }
}
