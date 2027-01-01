// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! A category learned from a table where only some rows have an answer
//! (few-answers).

use std::collections::HashMap;

use mimir_data::gorand::{Pcg, Rand};
use mimir_data::text::go_quote;

use super::auto::best;
use super::cells::table_error;
use super::decide::MOST_ACTIONS;
use super::fitted::table;
use super::rows::{answer, answered, aside, cell, shares, Described, Trees};
use super::trees::{Settings, OURS};
use crate::error::Result;
use crate::learner::{
    ByCells, Cells, Data, How, Inputs, Learned, Learner, Makes, Stage, Task, Watch,
};

/// The most rounds of self-training.
const ROUNDS: usize = 5;
/// How sure the model must be of a row it labels itself.
const SURE: f32 = 0.9;
/// The fewest answered rows each answer needs.
const EACH_ANSWER: usize = 5;
/// The fewest answered rows kept aside that a score means something on.
const FEWEST_SCORED: usize = 10;
/// The most rounds of trees.
pub const TREES: usize = 300;

/// A table where some rows have an answer.
struct Few<'a> {
    d: Described,
    /// Each row's answer, as its place among the labels; None when it has
    /// none.
    said: Vec<Option<usize>>,
    /// How many labels there are.
    labels: usize,
    /// The rows without an answer.
    open: Vec<usize>,
    /// How many bytes a model may take; 0 for no bound.
    room: usize,
    watch: &'a dyn Watch,
}

impl Few<'_> {
    /// Learns from rows, each with its answer.
    fn fit(&self, rows: &[(usize, usize)], w: &dyn Watch) -> Result<Trees> {
        let at: Vec<usize> = rows.iter().map(|(i, _)| *i).collect();
        let data = Data {
            x: self.d.take(&at),
            features: self.d.width,
            y: rows.iter().map(|(_, l)| *l as f32).collect(),
        };
        let settings = Settings {
            trees: TREES,
            ..OURS
        };
        let task = Task::Classification(self.labels);
        let of = Inputs {
            columns: &self.d.columns,
            room: self.room,
            ..Inputs::default()
        };
        Trees::beside(data, None, task, &of, w, settings)
    }

    /// The rows among pool that m is surest of, and what it says of them:
    /// at most as many of each answer as there are answered rows of it, so
    /// a common answer doesn't crowd out the others.
    fn sure(&self, m: &Trees, pool: &[usize], each: &[usize]) -> Result<Vec<(usize, usize)>> {
        if pool.is_empty() {
            return Ok(Vec::new());
        }
        let y = m.ask(&self.d.take(pool))?;
        let mut sure: Vec<(f32, usize, usize)> = pool
            .iter()
            .zip(y.chunks_exact(self.labels))
            .map(|(&i, scores)| {
                let label = best(scores);
                (chance(scores, label), i, label)
            })
            .filter(|(p, _, _)| *p >= SURE)
            .collect();
        sure.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
        let mut left: Vec<usize> = each.iter().map(|n| (*n).max(1)).collect();
        Ok(sure
            .into_iter()
            .filter(|(_, _, label)| match left.get_mut(*label) {
                Some(n) if *n > 0 => {
                    *n -= 1;
                    true
                }
                _ => false,
            })
            .map(|(_, i, label)| (i, label))
            .collect())
    }

    /// Learns from answered rows and then from the open ones too, round by
    /// round, telling after of each round's model. Its first fit is step
    /// at of the whole.
    fn teach(
        &self,
        answered: &[usize],
        rounds: usize,
        mut after: impl FnMut(usize, &Trees) -> Result<()>,
        at: usize,
    ) -> Result<Trees> {
        let mut rows: Vec<(usize, usize)> = answered
            .iter()
            .filter_map(|&i| Some((i, (*self.said.get(i)?)?)))
            .collect();
        let mut each = vec![0; self.labels];
        for (_, l) in &rows {
            if let Some(n) = each.get_mut(*l) {
                *n += 1;
            }
        }
        let mut pool = self.open.clone();
        let mut m = self.fit(&rows, &self.stage(at))?;
        after(0, &m)?;
        for round in 1..=rounds {
            let more = self.sure(&m, &pool, &each)?;
            if more.is_empty() {
                break;
            }
            let mut taken = vec![false; self.said.len()];
            for (i, _) in &more {
                if let Some(t) = taken.get_mut(*i) {
                    *t = true;
                }
            }
            pool.retain(|&i| !taken.get(i).copied().unwrap_or(false));
            rows.extend(more);
            rows.sort_unstable();
            m = self.fit(&rows, &self.stage(at + round))?;
            after(round, &m)?;
        }
        Ok(m)
    }

    /// The share of held m gets right.
    fn right(&self, m: &Trees, held: &[usize]) -> Result<f64> {
        let y = m.ask(&self.d.take(held))?;
        let right = held
            .iter()
            .zip(y.chunks_exact(self.labels))
            .filter(|(i, scores)| self.said.get(**i) == Some(&Some(best(scores))))
            .count();
        Ok(right as f64 / held.len().max(1) as f64)
    }

    /// How many rounds of labelling open rows help, and how well that does
    /// on answered rows kept aside.
    fn rounds(&self, answered: &[usize]) -> Result<(usize, f64)> {
        let order = Rand::new(Pcg::new(53, 59)).perm(answered.len());
        let shuffled: Vec<usize> = order
            .iter()
            .filter_map(|&o| answered.get(o).copied())
            .collect();
        let (held, train) = aside(&shuffled, 5);
        if held.len() < FEWEST_SCORED {
            return Ok((0, 0.0));
        }
        let mut found = (0, -1.0);
        let after = |round, m: &Trees| {
            // A round must do better to count; a tie keeps fewer.
            let right = self.right(m, held)?;
            if right > found.1 {
                found = (round, right);
            }
            Ok(())
        };
        self.teach(train, ROUNDS, after, 0)?;
        Ok(found)
    }

    /// One fit of the most there may be: one, then the rounds, twice.
    fn stage(&self, at: usize) -> Stage<'_> {
        Stage {
            of: 2 * (ROUNDS + 1),
            at,
            whole: self.watch,
        }
    }
}

/// The chance of the label at place l that scores say.
fn chance(scores: &[f32], l: usize) -> f32 {
    let at = scores.get(l).copied().unwrap_or(f32::NEG_INFINITY);
    1.0 / scores.iter().map(|s| (s - at).exp()).sum::<f32>()
}

/// The answers that enough rows say to be learned.
fn learnable<'a>(said: &[&'a str]) -> Vec<&'a str> {
    let mut count: HashMap<&str, usize> = HashMap::new();
    for v in said.iter().filter(|v| !v.is_empty()) {
        *count.entry(v).or_default() += 1;
    }
    let mut labels: Vec<&str> = count
        .into_iter()
        .filter(|(_, n)| *n >= EACH_ANSWER)
        .map(|(v, _)| v)
        .collect();
    labels.sort_unstable();
    labels
}

/// What [`few_answers`] makes of a table, and a score of each answer for each
/// row.
fn makes(c: &Cells) -> Makes {
    let made = answered(c, |_| true);
    let labels = c
        .find(&c.target)
        .map_or(0, |j| learnable(&c.column(j)).len());
    if labels > MOST_ACTIONS {
        return Makes::default();
    }
    Makes {
        beside: made.rows * labels,
        ..made
    }
}

/// Learns to pick a category from a table where only some rows have an
/// answer, by self-training: boosted trees learn from the answered rows,
/// label the unanswered rows they are surest of, and learn again with
/// them, for a few rounds. Rows it kept aside, which always have a real
/// answer, decide how many rounds help; when none do, it keeps what it
/// learned from the answered rows alone.
fn few_answers(c: &Cells, w: &dyn Watch) -> Result<Learned> {
    let ans = answer(c)?;
    let said: Vec<&str> = c.rows.iter().map(|r| cell(r, ans)).collect();
    let labels = learnable(&said);
    let target = go_quote(&c.target);
    if labels.len() < 2 {
        return table_error(format!("the {target} column needs at least 2 answers that each show up in {EACH_ANSWER} rows or more; leave the cell empty in rows that have no answer yet"));
    }
    if labels.len() > MOST_ACTIONS {
        return table_error(format!(
            "the {target} column has {} different answers; at most {MOST_ACTIONS} can be learned",
            labels.len()
        ));
    }
    let d = Described::by(c, &c.situation(&[ans]));
    if d.width == 0 {
        return table_error(
            "no column describes the rows; add some, like amount, category or a description",
        );
    }
    let few = Few {
        d,
        open: (0..said.len())
            .filter(|&i| said.get(i).is_some_and(|v| v.is_empty()))
            .collect(),
        // Rows whose answer is too rare to learn are left out.
        said: said.iter().map(|v| labels.binary_search(v).ok()).collect(),
        labels: labels.len(),
        // One is held while the next is made of what it said.
        room: c.room / 2,
        watch: w,
    };
    let answered: Vec<usize> = (0..said.len())
        .filter(|&i| few.said.get(i).copied().flatten().is_some())
        .collect();
    let (rounds, accuracy) = few.rounds(&answered)?;
    let last = few.teach(&answered, rounds, |_, _| Ok(()), ROUNDS + 1)?;
    w.progress(1, 1);
    Ok(Learned {
        model: last.made,
        columns: few.d.columns,
        labels: labels.into_iter().map(str::to_owned).collect(),
        accuracy,
        ..Learned::default()
    })
}

pub static FEW_ANSWERS: Learner = Learner {
    how: How::Cells(ByCells {
        learn: few_answers,
        makes,
        keeps: shares,
    }),
    build: table,
    merge: None,
    holds_back: false,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scores_say_a_chance() {
        let scores = [0.1f32.ln(), 0.7f32.ln(), 0.2f32.ln()];
        assert!((chance(&scores, 1) - 0.7).abs() < 1e-6);
        assert_eq!(chance(&[0.0, 0.0], 0), 0.5);
    }
}
