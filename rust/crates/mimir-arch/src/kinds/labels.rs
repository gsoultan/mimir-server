// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Which of several answers apply to a row, such as every product line a
//! customer will buy (multi-label), and a few numbers about it at once, such
//! as a parcel's cost and days on the road (several-numbers): boosted trees
//! for each answer, side by side.

use std::collections::HashMap;
use std::sync::Arc;

use ferrostat::ml::Loss;
use mimir_data::gorand::{Pcg, Rand};
use mimir_data::schema::parse_number;
use mimir_data::text::go_quote;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::cells::{auc, numbers, table_error};
use super::rows::{
    answer, answered, aside, cell, chances, made_from, no_column, only, part, shares, Described,
    Trees, YES_OR_NO,
};
use super::trees::{Settings, SHALLOW};
use crate::error::{Error, Result};
use crate::learner::{ByCells, Cells, How, Keeps, Learned, Learner, Makes, Stage, Task, Watch};
use crate::module::{questions, Module};
use crate::sheet::Row;
use crate::tensors::Tensors;

/// The most answers a multi-label model learns.
const MOST_LABELS: usize = 25;
/// The fewest rows an answer needs to be learned.
const LABEL_ROWS: usize = 10;
/// The most trees that learn one of them.
const LABEL_TREES: usize = 300;
/// The fewest rows kept aside that a score means something on.
const FEWEST_SCORED: usize = 20;

/// The most columns a model answers beside its answer column.
pub const MOST_ALSO: usize = 8;
/// The fewest rows with a value each answered column needs.
const EACH_ANSWER: usize = 20;
/// The fewest rows of which some are kept aside to score several numbers.
const FEWEST_PARTED: usize = 50;

/// The shape of trees side by side, as the file notes it.
#[derive(Serialize, Deserialize)]
struct Shape {
    trees: Vec<Value>,
    /// How many numbers a question has. Several numbers don't note it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    features: Option<usize>,
}

/// Trees side by side, one set for each answer.
struct Side {
    trees: Vec<Arc<dyn Module>>,
    width: usize,
    /// They say how likely each answer is, from 0 to 1, rather than a
    /// number.
    chances: bool,
}

impl Module for Side {
    fn width(&self) -> usize {
        self.width
    }

    fn answers(&self) -> usize {
        self.trees.len()
    }

    fn run(&self, rows: &[f32], out: &mut [f32]) -> Result<()> {
        questions(self.width, rows)?;
        let k = self.trees.len().max(1);
        for (j, trees) in self.trees.iter().enumerate() {
            let y = trees.ask(rows)?;
            let to = out.iter_mut().skip(j).step_by(k);
            if self.chances {
                to.zip(chances(&y)).for_each(|(o, p)| *o = p);
            } else {
                to.zip(y).for_each(|(o, v)| *o = v);
            }
        }
        Ok(())
    }
}

/// Puts trees side by side in one model.
fn side_by_side(trees: &[Trees], features: Option<usize>) -> Result<Tensors> {
    let mut t = Tensors::new();
    let mut shape = Shape {
        trees: Vec::with_capacity(trees.len()),
        features,
    };
    for (i, m) in trees.iter().enumerate() {
        t.put(&format!("Trees.{i}"), &m.made);
        shape.trees.push(m.shape()?);
    }
    Ok(t.with_shape(serde_json::to_string(&shape)?))
}

/// What parts the answers a cell lists.
const BETWEEN: [char; 3] = [';', ',', '|'];

/// The answers a cell lists, such as "snacks; drinks", each once.
fn listed(cell: &str) -> Vec<&str> {
    let mut out: Vec<&str> = Vec::new();
    for v in cell.split(BETWEEN) {
        let v = v.trim_matches(['\t', '\n', '\u{c}', '\r', ' ']);
        if !v.is_empty() && !out.contains(&v) {
            out.push(v);
        }
    }
    out
}

/// Learns which of several answers apply to a row, from a column that
/// lists them, such as "snacks; drinks": one set of boosted trees for
/// each.
fn multi_label(c: &Cells, w: &dyn Watch) -> Result<Learned> {
    let ans = answer(c)?;
    let sets: Vec<Vec<&str>> = c.rows.iter().map(|r| listed(cell(r, ans))).collect();
    let mut count: HashMap<&str, usize> = HashMap::new();
    for v in sets.iter().flatten() {
        *count.entry(v).or_default() += 1;
    }
    let n = c.rows.len();
    let mut found: Vec<(&str, usize)> = count
        .into_iter()
        .filter(|(_, k)| (LABEL_ROWS..=n.saturating_sub(LABEL_ROWS)).contains(k))
        .collect();
    found.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
    found.truncate(MOST_LABELS);
    if found.len() < 2 {
        return table_error(format!("the {} column needs at least 2 answers that each show up in {LABEL_ROWS} rows or more, and not in every row; list a row's answers like snacks; drinks", go_quote(&c.target)));
    }
    let mut labels: Vec<&str> = found.into_iter().map(|(v, _)| v).collect();
    labels.sort_unstable();
    let d = Described::by(c, &c.situation(&[ans]));
    if d.width == 0 {
        return table_error(
            "no column describes the rows; add some, like segment, region or past orders",
        );
    }
    let order = Rand::new(Pcg::new(37, 41)).perm(n);
    let (held, train) = aside(&order, 5);
    let all: Vec<usize> = train.iter().chain(held).copied().collect();
    let settings = Settings {
        trees: LABEL_TREES,
        ..SHALLOW
    };
    let asked = d.take(held);
    let mut trees = Vec::with_capacity(labels.len());
    let mut scores = Vec::with_capacity(labels.len());
    for (li, l) in labels.iter().enumerate() {
        let has = |i: usize| sets.get(i).is_some_and(|s| s.contains(l));
        let fit = |rows: &[usize], half: usize| {
            let stage = Stage {
                of: 2 * labels.len(),
                at: 2 * li + half,
                whole: w,
            };
            let data = d.data(rows, |i| f32::from(u8::from(has(i))));
            let loss = Loss::SquaredError;
            Trees::grow(&data, YES_OR_NO, &d.columns, &stage, settings, loss)
        };
        if held.len() >= FEWEST_SCORED {
            let p = fit(train, 0)?.chances(&asked)?;
            let p: Vec<f64> = p.into_iter().map(f64::from).collect();
            let pos: Vec<bool> = held.iter().map(|&i| has(i)).collect();
            scores.push(auc(&p, &pos));
        }
        trees.push(fit(&all, 1)?);
    }
    // One that every row kept aside has, or none, can't be scored.
    scores.retain(|a| *a > 0.0);
    Ok(Learned {
        model: side_by_side(&trees, Some(d.width))?,
        columns: d.columns,
        labels: labels.into_iter().map(str::to_owned).collect(),
        accuracy: scores.iter().sum::<f64>() / scores.len().max(1) as f64,
        ..Learned::default()
    })
}

/// What [`multi_label`] makes of a table, and how many answers it lists.
fn makes_labels(c: &Cells) -> Makes {
    let made = answered(c, |_| true);
    let many = |ans| {
        let cells = c.rows.iter().map(|r| cell(r, ans));
        cells.map(|v| v.split(BETWEEN).count()).sum()
    };
    Makes {
        beside: c.find(&c.target).map_or(0, many),
        ..made
    }
}

fn open_labels(shape: &str, t: &Tensors) -> Result<Arc<dyn Module>> {
    open(shape, t, true)
        .map_err(|e| Error::Weights(format!("a multi-label model's shape: {}", e.message())))
}

fn open_numbers(shape: &str, t: &Tensors) -> Result<Arc<dyn Module>> {
    open(shape, t, false)
        .map_err(|e| Error::Weights(format!("a several-numbers model's shape: {}", e.message())))
}

fn open(shape: &str, t: &Tensors, chances: bool) -> Result<Arc<dyn Module>> {
    let s: Shape = serde_json::from_str(shape)?;
    let features = |t: &Value| usize::try_from(t.get("Features")?.as_u64()?).ok();
    let Some(width) = s.features.or_else(|| features(s.trees.first()?)) else {
        return Err(Error::Weights("it answers no column".into()));
    };
    let answers = if chances { 2 } else { 1 };
    let trees: Result<Vec<_>> = s
        .trees
        .iter()
        .enumerate()
        .map(|(i, shape)| part(shape, t, &format!("Trees.{i}"), width, answers))
        .collect();
    Ok(Arc::new(Side {
        trees: trees?,
        width,
        chances,
    }))
}

/// The standard deviation of values.
fn spread(values: &[f32]) -> f64 {
    let n = values.len().max(1) as f64;
    let mean = values.iter().map(|v| f64::from(*v)).sum::<f64>() / n;
    let sq: f64 = values.iter().map(|v| (f64::from(*v) - mean).powi(2)).sum();
    (sq / n).sqrt()
}

/// One column to answer: the rows with a value in it, and those values.
struct Answered {
    rows: Vec<usize>,
    y: Vec<f32>,
}

impl Answered {
    /// The rows some says of, and their values.
    fn those(&self, some: impl Fn(usize) -> bool) -> Answered {
        let (rows, y) = self
            .rows
            .iter()
            .zip(&self.y)
            .filter(|(i, _)| some(**i))
            .map(|(i, y)| (*i, *y))
            .unzip();
        Answered { rows, y }
    }

    fn fit(&self, d: &Described, w: &dyn Watch) -> Result<Trees> {
        let data = crate::learner::Data {
            x: d.take(&self.rows),
            features: d.width,
            y: self.y.clone(),
        };
        let loss = Loss::SquaredError;
        Trees::grow(&data, Task::Regression, &d.columns, w, SHALLOW, loss)
    }
}

/// The columns picked to answer, in order.
fn picked(c: &Cells) -> Result<Vec<usize>> {
    if c.also.is_empty() {
        return table_error(format!(
            "pick at least one more number column to answer beside {}; for one number, pick A number",
            go_quote(&c.target)
        ));
    }
    if c.also.len() > MOST_ALSO {
        return table_error(format!(
            "at most {MOST_ALSO} columns can be answered beside {}",
            go_quote(&c.target)
        ));
    }
    let mut out = Vec::with_capacity(1 + c.also.len());
    for name in std::iter::once(&c.target).chain(&c.also) {
        let Some(j) = c.find(name) else {
            return no_column(name);
        };
        let name = go_quote(name);
        if out.contains(&j) {
            return table_error(format!("{name} is picked twice"));
        }
        if !numbers(&c.column(j)) {
            return table_error(format!(
                "the {name} column needs numbers, like 12 or 3.5, to be answered"
            ));
        }
        out.push(j);
    }
    Ok(out)
}

/// Whether a row has a value in some of the columns at idx.
fn says_some(r: Row<'_>, idx: &[usize]) -> bool {
    idx.iter().any(|&j| !cell(r, j).is_empty())
}

/// What [`several`] makes of a table, and how many values it has to answer.
fn makes_numbers(c: &Cells) -> Makes {
    let Ok(idx) = picked(c) else {
        return Makes::default();
    };
    let made = made_from(c, &idx, |r| says_some(r, &idx));
    Makes {
        beside: made.rows * idx.len(),
        ..made
    }
}

/// Learns several numbers about each row at once, like a parcel's cost,
/// weight and days on the road, or a house's price and rent. Each column
/// gets boosted trees of its own, all reading the same columns, and none
/// reads another answer, so a question needs none of them.
fn several(c: &Cells, w: &dyn Watch) -> Result<Learned> {
    let idx = picked(c)?;
    // A row with a value in some answered columns teaches those.
    let rows: Vec<usize> = (0..c.rows.len())
        .filter(|&i| c.rows.get(i).is_some_and(|r| says_some(r, &idx)))
        .collect();
    let sub = only(c, &rows);
    let d = Described::by(&sub, &sub.situation(&idx));
    if d.width == 0 {
        return table_error("no column is left to read once the answers are taken out; add some, like size, distance or category");
    }
    let names: Vec<&String> = std::iter::once(&c.target).chain(&c.also).collect();
    let mut answers = Vec::with_capacity(idx.len());
    for (&j, name) in idx.iter().zip(&names) {
        let (rows, y): (Vec<usize>, Vec<f32>) = sub
            .rows
            .iter()
            .enumerate()
            .filter_map(|(i, r)| Some((i, parse_number(cell(r, j))? as f32)))
            .unzip();
        if rows.len() < EACH_ANSWER {
            return table_error(format!("only {} rows have a value in {}; each answered column needs at least {EACH_ANSWER}", rows.len(), go_quote(name)));
        }
        answers.push(Answered { rows, y });
    }
    let stage = |at: usize| Stage {
        of: 2 * answers.len(),
        at,
        whole: w,
    };
    let score = score(&d, &answers, rows.len(), &stage)?;
    let trees: Result<Vec<Trees>> = answers
        .iter()
        .enumerate()
        .map(|(k, a)| a.fit(&d, &stage(answers.len() + k)))
        .collect();
    Ok(Learned {
        model: side_by_side(&trees?, None)?,
        columns: d.columns,
        labels: names.into_iter().cloned().collect(),
        accuracy: score.close,
        mae: score.off,
        ..Learned::default()
    })
}

/// How well several numbers were answered.
#[derive(Default)]
struct Score {
    /// The share of answers close to the true one.
    close: f64,
    /// How far off the first column's usually are.
    off: f64,
}

/// Scores a first fit on rows kept aside: a number is close when it is
/// within a tenth of the true one or a tenth of the column's spread, as a
/// number model is scored.
fn score<'a>(
    d: &Described,
    answers: &[Answered],
    n: usize,
    stage: &impl Fn(usize) -> Stage<'a>,
) -> Result<Score> {
    if n < FEWEST_PARTED {
        return Ok(Score::default());
    }
    let mut held = vec![false; n];
    let order = Rand::new(Pcg::new(79, 83)).perm(n);
    for &i in aside(&order, 5).0 {
        if let Some(h) = held.get_mut(i) {
            *h = true;
        }
    }
    let is_held = |i: usize| held.get(i).copied().unwrap_or(false);
    let (mut hits, mut count, mut off) = (0usize, 0usize, 0.0);
    for (k, a) in answers.iter().enumerate() {
        let (test, train) = (a.those(is_held), a.those(|i| !is_held(i)));
        if test.rows.is_empty() || train.rows.len() < EACH_ANSWER {
            continue;
        }
        let y = train.fit(d, &stage(k))?.ask(&d.take(&test.rows))?;
        let near = 0.1 * spread(&a.y);
        let mut sum = 0.0;
        for (p, want) in y.iter().zip(&test.y) {
            let want = f64::from(*want);
            let d = (f64::from(*p) - want).abs();
            hits += usize::from(d <= (0.1 * want.abs()).max(near));
            sum += d;
        }
        count += test.y.len();
        if k == 0 {
            off = sum / test.y.len() as f64;
        }
    }
    Ok(Score {
        close: hits as f64 / count.max(1) as f64,
        off,
    })
}

pub static MULTI_LABEL: Learner = Learner {
    how: How::Cells(ByCells {
        learn: multi_label,
        makes: makes_labels,
        keeps: shares,
    }),
    build: open_labels,
    merge: None,
    holds_back: false,
};

pub static SEVERAL_NUMBERS: Learner = Learner {
    how: How::Cells(ByCells {
        learn: several,
        makes: makes_numbers,
        keeps: |_| Keeps::Any,
    }),
    build: open_numbers,
    merge: None,
    holds_back: false,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_a_list_of_answers() {
        assert_eq!(listed("snacks; drinks"), ["snacks", "drinks"]);
        assert_eq!(listed("a ,b|a;; c "), ["a", "b", "c"]);
        assert!(listed("").is_empty() && listed(" ; ").is_empty());
    }
}
