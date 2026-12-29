// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Learning from a log of journeys which action leads to the most in
//! total, now and in the steps after it: offline reinforcement learning by
//! fitted Q-iteration with boosted trees (Ernst, Geurts and Wehenkel,
//! 2005), as mimir's rl package does. ferrostat has it too, but keeps the
//! trees it learned to itself, so they can't be saved.

use std::ops::Range;
use std::sync::Arc;

use ferrostat::linalg::Matrix;
use ferrostat::ml::{
    FittedGradientBoostingRegressor, GradientBoostingClassifier, GradientBoostingRegressor, Predict,
};
use ferrostat::random::Rng;
use mimir_data::gorand::{Pcg, Rand};
use serde::{Deserialize, Serialize};

use super::super::auto::best;
use super::super::fitted::{keep, table};
use super::varying::Varying;
use crate::error::{Error, Result};
use crate::learner::{go_on, tended, Quiet, Stage, Watch};
use crate::module::Module;
use crate::tensors::Tensors;

/// How much a step's result counts against the one before: 0.9 looks about
/// ten steps ahead.
const GAMMA: f64 = 0.9;
/// The most rounds of looking one step further ahead.
const ROUNDS: usize = 40;
/// How often, against the usual action there, an action must have been
/// taken in situations like one to be counted on in it. Below it, an
/// action is never valued above the worst one that was taken often, since
/// the log can't say how it would go.
const SUPPORT: f64 = 0.1;
/// The most situations asked about at once, which bounds the memory each
/// with every action takes.
const TOGETHER: usize = 512;

/// One journey: where its decisions are in a log, and whether it ended for
/// good after them, as with a customer leaving. Otherwise the log stops
/// while it goes on.
#[derive(Clone, Debug, PartialEq)]
pub struct Journey {
    pub steps: Range<usize>,
    pub ended: bool,
}

/// What was done on some journeys, decision after decision.
#[derive(Clone, Debug, Default)]
pub struct Log {
    /// How many numbers a situation is, and how many actions there are.
    pub features: usize,
    pub actions: usize,
    /// The situation before each decision, one after another.
    pub situations: Vec<f32>,
    /// The action taken at each, and what it brought before the next.
    pub taken: Vec<usize>,
    pub reward: Vec<f64>,
    pub journeys: Vec<Journey>,
}

impl Log {
    /// An empty log of the same situations and actions.
    fn like(&self) -> Log {
        Log {
            features: self.features,
            actions: self.actions,
            ..Log::default()
        }
    }

    /// Adds a journey of another log like this one.
    fn add(&mut self, from: &Log, j: &Journey) {
        let f = self.features;
        let start = self.taken.len();
        let numbers = from.situations.get(j.steps.start * f..j.steps.end * f);
        self.situations.extend(numbers.unwrap_or_default());
        self.taken
            .extend(from.taken.get(j.steps.clone()).unwrap_or_default());
        self.reward
            .extend(from.reward.get(j.steps.clone()).unwrap_or_default());
        self.journeys.push(Journey {
            steps: start..self.taken.len(),
            ended: j.ended,
        });
    }

    /// Parts the journeys at random into those to learn from and about the
    /// share kept aside, at least one each. A journey never sits on both
    /// sides.
    pub fn split(&self, aside: f64, seed: u64) -> (Log, Log) {
        let n = self.journeys.len();
        let order = Rand::new(Pcg::new(seed, 0x73_706c_6974)).perm(n);
        let k = (aside * n as f64).round() as usize;
        let k = k.max(1).min(n.saturating_sub(1));
        let (mut train, mut held) = (self.like(), self.like());
        for (i, at) in order.into_iter().enumerate() {
            if let Some(j) = self.journeys.get(at) {
                let to = if i < k { &mut held } else { &mut train };
                to.add(self, j);
            }
        }
        (train, held)
    }

    /// How many decisions the longest journey has.
    pub fn longest(&self) -> usize {
        self.journeys
            .iter()
            .map(|j| j.steps.len())
            .max()
            .unwrap_or(0)
    }

    /// The situation before each decision.
    fn situation(&self, i: usize) -> &[f32] {
        let f = self.features;
        self.situations.get(i * f..(i + 1) * f).unwrap_or_default()
    }

    /// The decision after each of its journey; none after the last.
    fn next(&self) -> Vec<Option<usize>> {
        let after = |j: &Journey| {
            let last = j.steps.end;
            j.steps
                .clone()
                .map(move |i| (i + 1 < last).then_some(i + 1))
        };
        self.journeys.iter().flat_map(after).collect()
    }

    /// Each decision's situation, but for what is the same in all, with a
    /// number for each action that is 1 for the one taken.
    fn rows(&self, varying: &Varying) -> Result<Matrix> {
        let width = varying.count() + self.actions;
        let mut x = Vec::with_capacity(self.taken.len() * width);
        for (i, taken) in self.taken.iter().enumerate() {
            x.extend(varying.pick(self.situation(i)));
            x.extend(one_of(self.actions, *taken));
        }
        Ok(Matrix::from_vec(self.taken.len(), width, x)?)
    }
}

/// A number for each of k actions: 1 for this one, 0 for the others.
fn one_of(k: usize, this: usize) -> impl Iterator<Item = f64> {
    (0..k).map(move |a| if a == this { 1.0 } else { 0.0 })
}

/// What each action is worth in a situation, by trees that read the
/// situation and the action.
pub struct Worth {
    trees: FittedGradientBoostingRegressor,
    varying: Varying,
    actions: usize,
}

impl Worth {
    /// That of every action in each of a log's situations.
    pub fn of(&self, log: &Log) -> Result<Vec<f64>> {
        let (n, k) = (log.taken.len(), self.actions);
        let width = self.varying.count() + k;
        let mut out = vec![0.0; n * k];
        let mut x = Vec::new();
        for (b, out) in out.chunks_mut(TOGETHER * k).enumerate() {
            x.clear();
            let rows = out.len();
            for i in (b * TOGETHER..).take(rows / k) {
                for a in 0..k {
                    x.extend(self.varying.pick(log.situation(i)));
                    x.extend(one_of(k, a));
                }
            }
            let m = Matrix::from_vec(rows, width, x)?;
            self.trees.predict_into(&m, out)?;
            x = m.into_vec();
        }
        Ok(out)
    }

    /// Its weights, as those of trees that read whole situations.
    fn keep(&self) -> Result<Tensors> {
        self.varying.widen(keep(&self.trees)?)
    }
}

/// Learns what each action leads to in total: the first round learns what
/// each decision brought at once, and each round after that adds what the
/// next situation is then worth, so that every round looks one step
/// further ahead. It stops once that settles. `then` says what a situation
/// is worth, from its place in the log and what each action is worth in
/// it.
pub fn look_ahead(
    log: &Log,
    rounds: usize,
    then: impl Fn(usize, &[f64]) -> f64,
    w: &dyn Watch,
) -> Result<Worth> {
    let varying = Varying::of(&log.situations, log.features);
    let (x, next) = (log.rows(&varying)?, log.next());
    let k = log.actions;
    let mut total = log.reward.clone();
    let fit = |total: &[f64], at: usize| -> Result<Worth> {
        let trees = GradientBoostingRegressor::new(100)
            .learning_rate(0.1)
            .max_depth(6)
            .min_child_weight(5.0)
            .max_bins(bins(x.cols()))
            .lambda(1.0);
        let round = Stage {
            of: rounds,
            at,
            whole: w,
        };
        Ok(Worth {
            trees: tended(&round, || {
                Ok(trees.fit(&x, total, &mut Rng::seed_from_u64(1))?)
            })?,
            varying: varying.clone(),
            actions: k,
        })
    };
    let mut worth = fit(&total, 0)?;
    w.progress(1, rounds);
    for round in 1..rounds {
        go_on(w)?;
        let all = worth.of(log)?;
        let (mut moved, mut size) = (0.0, 0.0);
        for ((total, reward), next) in total.iter_mut().zip(&log.reward).zip(&next) {
            let later = next.and_then(|j| Some(then(j, all.get(j * k..(j + 1) * k)?)));
            let now = reward + later.unwrap_or(0.0);
            moved += (now - *total).abs();
            size += now.abs();
            *total = now;
        }
        worth = fit(&total, round)?;
        w.progress(round + 1, rounds);
        // Settled: the totals moved by under a thousandth of their size.
        if round > 1 && moved <= 1e-3 * f64::max(size, 1e-9) {
            break;
        }
    }
    w.progress(rounds, rounds);
    Ok(worth)
}

/// How finely trees part the values of each of so many columns. Every one
/// costs as much as the finest, so wide tables make do with fewer.
fn bins(columns: usize) -> usize {
    (1usize << 14)
        .checked_div(columns)
        .unwrap_or(256)
        .clamp(32, 256)
}

/// The shape of a [`Plan`], as the file notes it.
#[derive(Clone, Serialize, Deserialize)]
struct Shape {
    values: serde_json::Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    behavior: Option<serde_json::Value>,
    features: usize,
    actions: usize,
    /// As [`SUPPORT`]; 0 or less counts on every action.
    support: f64,
    gamma: f64,
    /// Each action's share of the log, when there is no situation to tell
    /// apart and so no behavior.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    shares: Vec<f64>,
}

/// What was learned: the total each action is expected to lead to from a
/// situation, now and later.
pub struct Plan {
    shape: Shape,
    /// What each action is worth, from a situation and a number for each
    /// action that is 1 for the one asked about.
    values: Arc<dyn Module>,
    /// How likely each action was to be taken in a situation.
    behavior: Option<Arc<dyn Module>>,
}

/// Turns logits into chances that add up to 1.
fn softmax(row: &mut [f32]) {
    let top = row.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    row.iter_mut().for_each(|v| *v = (*v - top).exp());
    let sum: f32 = row.iter().sum();
    row.iter_mut().for_each(|v| *v /= sum);
}

impl Plan {
    /// Learns from a log.
    pub fn learn(log: &Log, w: &dyn Watch) -> Result<Tensors> {
        let mut t = Tensors::new();
        let k = log.actions;
        let mut shares = Vec::new();
        let mut behavior = None;
        // How likely each action was in each situation.
        if log.features > 0 {
            let made = habits(log, &Quiet(w))?;
            t.put("Behavior", &made);
            behavior = Some(shape_of(&made)?);
        } else {
            shares = vec![0.0; k];
            for a in &log.taken {
                if let Some(s) = shares.get_mut(*a) {
                    *s += 1.0 / log.taken.len() as f64;
                }
            }
        }
        let counted = match &behavior {
            Some(shape) => {
                let m = table(&shape.to_string(), &t.part("Behavior"))?;
                counted(&chances(m.as_ref(), &log.situations)?, k, SUPPORT)
            }
            None => vec![true; log.taken.len() * k],
        };
        // The next situation's best counts only actions taken there often
        // enough, so that it never builds on what the log can't vouch for
        // (Fujimoto, Meger and Precup, 2019).
        let best = |j: usize, worth: &[f64]| {
            let own = counted.iter().skip(j * k);
            let some = worth.iter().zip(own).filter(|(_, c)| **c);
            GAMMA * some.map(|(v, _)| *v).fold(f64::NEG_INFINITY, f64::max)
        };
        let made = look_ahead(log, ROUNDS, best, w)?.keep()?;
        t.put("Values", &made);
        let shape = Shape {
            values: shape_of(&made)?,
            behavior,
            features: log.features,
            actions: k,
            support: SUPPORT,
            gamma: GAMMA,
            shares,
        };
        Ok(t.with_shape(serde_json::to_string(&shape)?))
    }

    /// Opens a saved one.
    pub fn open(shape: &str, t: &Tensors) -> Result<Plan> {
        let s: Shape = serde_json::from_str(shape)
            .map_err(|e| Error::Weights(format!("a plan's shape: {e}")))?;
        let values = table(&s.values.to_string(), &t.part("Values"))?;
        let behavior = match &s.behavior {
            Some(b) => Some(table(&b.to_string(), &t.part("Behavior"))?),
            None => None,
        };
        let reads = s.features.checked_add(s.actions);
        let fits = reads == Some(values.width()) && values.answers() == 1;
        let known = behavior
            .as_ref()
            .is_none_or(|b| b.width() == s.features && b.answers() == s.actions);
        if s.actions == 0 || !fits || !known {
            return Err(Error::Weights(format!(
                "a plan's trees don't fit {} features and {} actions",
                s.features, s.actions
            )));
        }
        Ok(Plan {
            shape: s,
            values,
            behavior,
        })
    }

    /// How likely each action was in each of a log's situations.
    pub fn habits(&self, log: &Log) -> Result<Vec<f32>> {
        if let Some(b) = &self.behavior {
            return chances(b.as_ref(), &log.situations);
        }
        let k = self.shape.actions;
        let even = 1.0 / k as f64;
        let share = |a| self.shape.shares.get(a).copied().unwrap_or(even) as f32;
        let one = (0..k).map(share);
        Ok(one.cycle().take(log.taken.len() * k).collect())
    }

    /// Of actions with these chances, those it counts on.
    pub fn counted(&self, chances: &[f32]) -> Vec<bool> {
        let told = self.behavior.is_some();
        let support = if told { self.shape.support } else { 0.0 };
        counted(chances, self.shape.actions, support)
    }

    /// The action worth the most in each of a log's situations.
    pub fn picks(&self, log: &Log) -> Result<Vec<usize>> {
        let k = self.shape.actions;
        let mut worth = vec![0.0; log.taken.len() * k];
        self.run(&log.situations, &mut worth)?;
        Ok(worth.chunks_exact(k).map(best).collect())
    }

    /// Answers a few situations, using x for the rows the trees read.
    fn some(&self, situations: &[f32], out: &mut [f32], x: &mut Vec<f32>) -> Result<()> {
        let (f, k) = (self.shape.features, self.shape.actions);
        x.clear();
        for i in 0..out.len() / k {
            for a in 0..k {
                x.extend(situations.get(i * f..(i + 1) * f).unwrap_or_default());
                x.extend((0..k).map(|c| if a == c { 1.0 } else { 0.0 }));
            }
        }
        self.values.run(x, out)?;
        let Some(b) = self.behavior.as_ref().filter(|_| self.shape.support > 0.0) else {
            return Ok(());
        };
        let counted = counted(&chances(b.as_ref(), situations)?, k, self.shape.support);
        for (out, counted) in out.chunks_exact_mut(k).zip(counted.chunks_exact(k)) {
            let sure = out.iter().zip(counted).filter(|(_, c)| **c);
            let worst = sure.map(|(v, _)| *v).fold(f32::INFINITY, f32::min);
            let unsure = out.iter_mut().zip(counted).filter(|(_, c)| !**c);
            unsure.for_each(|(v, _)| *v = v.min(worst));
        }
        Ok(())
    }
}

/// Answers a situation with what each action is worth in it. One taken too
/// seldom there next to the usual one is never valued above the worst one
/// taken often.
impl Module for Plan {
    fn width(&self) -> usize {
        self.shape.features
    }

    fn answers(&self) -> usize {
        self.shape.actions
    }

    fn run(&self, rows: &[f32], out: &mut [f32]) -> Result<()> {
        let (f, k) = (self.shape.features, self.shape.actions);
        if !out.len().is_multiple_of(k) || rows.len() != out.len() / k * f {
            return Err(Error::Input(format!(
                "{} numbers for situations of {f}",
                rows.len()
            )));
        }
        let mut x = Vec::new();
        for (b, out) in out.chunks_mut(TOGETHER * k).enumerate() {
            let from = b * TOGETHER * f;
            let some = rows.get(from..from + out.len() / k * f);
            self.some(some.unwrap_or_default(), out, &mut x)?;
        }
        Ok(())
    }

    fn ask(&self, rows: &[f32]) -> Result<Vec<f32>> {
        // Without a situation to tell, there is only one question.
        let n = rows.len().checked_div(self.shape.features).unwrap_or(1);
        let mut out = vec![0.0; n * self.shape.actions];
        self.run(rows, &mut out)?;
        Ok(out)
    }
}

/// The shape of a model of trees, as JSON.
fn shape_of(made: &Tensors) -> Result<serde_json::Value> {
    Ok(serde_json::from_str(made.shape().unwrap_or_default())?)
}

/// Learns how likely each action was to be taken in a situation.
fn habits(log: &Log, w: &dyn Watch) -> Result<Tensors> {
    let varying = Varying::of(&log.situations, log.features);
    let rows = (0..log.taken.len()).flat_map(|i| varying.pick(log.situation(i)));
    let x = Matrix::from_vec(log.taken.len(), varying.count(), rows.collect())?;
    let trees = GradientBoostingClassifier::new(100)
        .learning_rate(0.1)
        .max_depth(4)
        // Ten rows a leaf, each weighing a quarter at most.
        .min_child_weight(2.0)
        .max_bins(bins(x.cols()))
        .lambda(1.0)
        .n_classes(log.actions);
    let mut rng = Rng::seed_from_u64(1);
    let fitted = tended(w, || Ok(trees.fit(&x, &log.taken, &mut rng)?))?;
    varying.widen(keep(&fitted)?)
}

/// The chances m gives each of its answers.
fn chances(m: &dyn Module, situations: &[f32]) -> Result<Vec<f32>> {
    let mut p = m.ask(situations)?;
    p.chunks_mut(m.answers().max(1)).for_each(softmax);
    Ok(p)
}

/// Of k actions each with these chances, those taken often enough next to
/// the usual one.
fn counted(chances: &[f32], k: usize, support: f64) -> Vec<bool> {
    let often = |row: &[f32]| {
        let top = row.iter().copied().fold(0.0, f32::max);
        let least = f64::from(top) * support;
        row.iter()
            .map(|p| f64::from(*p) >= least)
            .collect::<Vec<_>>()
    };
    chances.chunks(k.max(1)).flat_map(often).collect()
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::learner::Unwatched;

    /// Journeys of three steps in a world where waiting (1) brings nothing
    /// at once but 10 at the next step, and selling (0) brings 1.
    fn patience(journeys: usize) -> Log {
        let mut r = Rand::new(Pcg::new(3, 5));
        let mut log = Log {
            features: 1,
            actions: 2,
            ..Log::default()
        };
        for _ in 0..journeys {
            let from = log.taken.len();
            let mut ripe = 0.0;
            for _ in 0..3 {
                let a = r.int_n(2);
                log.situations.push(ripe);
                log.taken.push(a);
                let brings = if a == 1 {
                    0.0
                } else {
                    1.0 + 10.0 * f64::from(ripe)
                };
                log.reward.push(brings);
                ripe = if a == 1 { 1.0 } else { 0.0 };
            }
            log.journeys.push(Journey {
                steps: from..log.taken.len(),
                ended: false,
            });
        }
        log
    }

    #[test]
    fn learns_to_wait() {
        let log = patience(300);
        let t = Plan::learn(&log, &Unwatched).unwrap();
        let p = Plan::open(t.shape().unwrap(), &t).unwrap();
        let worth = p.ask(&[0.0, 1.0]).unwrap();
        assert!(worth[1] > worth[0], "not ripe: wait, {worth:?}");
        assert!(worth[2] > worth[3], "ripe: sell, {worth:?}");
        assert!(p.ask(&[]).unwrap().is_empty());
    }

    #[test]
    fn plans_without_a_situation() {
        let mut log = patience(60);
        log.features = 0;
        log.situations.clear();
        let t = Plan::learn(&log, &Unwatched).unwrap();
        let p = Plan::open(t.shape().unwrap(), &t).unwrap();
        assert_eq!((p.width(), p.ask(&[]).unwrap().len()), (0, 2));
        let all = p.habits(&log).unwrap();
        assert_eq!(all.len(), log.taken.len() * 2);
        assert!((all[0] + all[1] - 1.0).abs() < 1e-6);
    }

    #[test]
    fn an_action_never_taken_is_not_picked() {
        let mut log = patience(80);
        log.actions = 3;
        // A number that is the same everywhere tells nothing.
        log.features = 2;
        log.situations = log.situations.iter().flat_map(|v| [7.0, *v]).collect();
        let t = Plan::learn(&log, &Unwatched).unwrap();
        let p = Plan::open(t.shape().unwrap(), &t).unwrap();
        let worth = p.ask(&[7.0, 0.0, 7.0, 1.0]).unwrap();
        assert!(worth.iter().all(|v| v.is_finite()), "{worth:?}");
        assert_eq!(p.picks(&log).unwrap().iter().max(), Some(&1));
        assert!(worth[1] > worth[0] && worth[3] > worth[4], "{worth:?}");
    }

    #[test]
    fn a_split_keeps_journeys_whole() {
        let log = patience(25);
        let (train, held) = log.split(0.2, 17);
        assert_eq!((train.journeys.len(), held.journeys.len()), (20, 5));
        assert_eq!((train.taken.len(), held.taken.len()), (60, 15));
        assert_eq!(held.next()[..4], [Some(1), Some(2), None, Some(4)]);
    }

    #[test]
    fn counts_on_what_was_done_often() {
        assert_eq!(
            counted(&[0.9, 0.05, 0.05, 0.5, 0.4, 0.1], 3, 0.1),
            [true, false, false, true, true, true]
        );
        assert_eq!(counted(&[1.0, 0.0], 2, 0.0), [true, true]);
    }
}
