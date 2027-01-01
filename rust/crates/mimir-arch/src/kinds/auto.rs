// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The best of several kinds (Go's `auto` learner and mimir's automl):
//! each is scored on rows it didn't learn from, and the best is kept, or a
//! mix of the best three when that does better.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use ferrostat::ml::Weights;
use mimir_data::gorand::{Pcg, Rand};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::fitted::{table, Seen};
use super::straight::SVM_ROWS;
use super::{straight, trees};
use crate::error::{Error, Result};
use crate::learner::{go_on, Data, How, Inputs, Learner, Made, Quiet, Task, Watch};
use crate::module::{questions, Module};
use crate::tensors::Tensors;

/// The most candidates scored, and how long that may take before the best
/// so far wins.
const TRIALS: usize = 10;
const BUDGET: Duration = Duration::from_secs(10 * 60);
/// How many parts the rows are cut into, each held out in turn, and as
/// many rows as that is done for: of more, a fifth is held out once.
const FOLDS: usize = 3;
const MOST_FOLDED: usize = 20_000;
const HELD_OUT: f64 = 0.2;
/// How many of the best may be mixed, how many picks set their shares, and
/// by how much a mix must beat the best alone.
const STACK: usize = 3;
const PICKS: usize = 20;
const MARGIN: f64 = 0.005;
/// The most rows that nearest neighbours are tried on, and a support vector
/// machine on [`SVM_ROWS`]: their work grows fastest with the rows.
const KNN_ROWS: usize = 50_000;
/// What parts the rows and draws the settings.
const SEED: u64 = 1;

const BOOST: &str = "boost";
const FOREST: &str = "forest";
const LINEAR: &str = "linear";
const SVM: &str = "svm";
const KNN: &str = "knn";
const BAYES: &str = "bayes";
/// The family of a mix.
const MIX: &str = "stack";

fn is_zero(v: &f64) -> bool {
    *v == 0.0
}

fn none(v: &usize) -> bool {
    *v == 0
}

/// The shape of a kept model: which kind won, and what the search saw on
/// the way, for people to read.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Shape {
    /// "tree", "linear", "svm", "knn", "bayes" or "stack".
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tree: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub linear: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub svm: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub knn: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bayes: Option<Value>,
    /// The shapes of a mix's parts, and how many categories it picks
    /// between, 0 for a number.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub parts: Vec<Shape>,
    #[serde(skip_serializing_if = "none")]
    pub classes: usize,
    /// The kind kept, by the search's name for it, and a part's share.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub family: String,
    #[serde(skip_serializing_if = "is_zero")]
    pub weight: f64,
    /// Every way it scored, best first, and what the scores are.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tried: Vec<Trial>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub metric: String,
}

/// One way the search tried, and how it scored on rows it didn't learn
/// from.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Trial {
    pub family: String,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub settings: BTreeMap<String, f64>,
    /// Log loss or RMSE: lower is better.
    pub score: f64,
    /// The share right, or R²: higher is better.
    pub plain: f64,
    pub ms: u64,
    /// It couldn't be fit, so it has no score.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub failed: bool,
}

impl Shape {
    /// The shape noted as text; None when it is of a model no search kept.
    pub fn read(shape: &str) -> Option<Shape> {
        let s: Shape = serde_json::from_str(shape).ok()?;
        (!s.kind.is_empty()).then_some(s)
    }

    /// The shape of the one model kept.
    fn model(&self) -> Option<&Value> {
        match self.kind.as_str() {
            "tree" => self.tree.as_ref(),
            "linear" => self.linear.as_ref(),
            "svm" => self.svm.as_ref(),
            "knn" => self.knn.as_ref(),
            "bayes" => self.bayes.as_ref(),
            _ => None,
        }
    }

    /// The shape around that of a model of this family.
    fn around(family: &str, t: &Tensors) -> Result<Shape> {
        let shape: Value = serde_json::from_str(t.shape().unwrap_or_default())?;
        let mut s = Shape {
            family: family.to_owned(),
            ..Shape::default()
        };
        let (kind, slot) = match family {
            LINEAR => ("linear", &mut s.linear),
            SVM => ("svm", &mut s.svm),
            KNN => ("knn", &mut s.knn),
            BAYES => ("bayes", &mut s.bayes),
            _ => ("tree", &mut s.tree),
        };
        *slot = Some(shape);
        s.kind = kind.to_owned();
        Ok(s)
    }
}

/// One kind a search kept, and its share of the answer.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Part {
    pub family: String,
    pub weight: f64,
    pub trees: usize,
}

/// What a search kept and what it tried.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Pick {
    /// The kind kept, "stack" for a mix of the parts.
    pub family: String,
    pub parts: Vec<Part>,
    /// How many trees a tree model kept has.
    pub trees: usize,
    pub tried: Vec<Trial>,
    pub metric: String,
}

/// What a search kept, from a model's shape; None when no search made it,
/// or one from before they noted it.
pub fn pick_of(shape: &str) -> Option<Pick> {
    let s = Shape::read(shape).filter(|s| !s.family.is_empty())?;
    let trees = |s: &Shape| {
        let n = s.tree.as_ref().and_then(|t| t.get("Trees")?.as_u64());
        n.and_then(|n| usize::try_from(n).ok()).unwrap_or(0)
    };
    Some(Pick {
        trees: trees(&s),
        parts: s
            .parts
            .iter()
            .map(|p| Part {
                family: p.family.clone(),
                weight: p.weight,
                trees: trees(p),
            })
            .collect(),
        family: s.family,
        tried: s.tried,
        metric: s.metric,
    })
}

/// A weighted average of a few models' answers: of the numbers, or of the
/// chances.
struct Mix {
    parts: Vec<(Arc<dyn Module>, f32)>,
    classes: usize,
}

impl Module for Mix {
    fn width(&self) -> usize {
        self.parts.first().map_or(0, |(p, _)| p.width())
    }

    fn answers(&self) -> usize {
        self.classes.max(1)
    }

    fn run(&self, rows: &[f32], out: &mut [f32]) -> Result<()> {
        questions(self.width(), rows)?;
        out.fill(0.0);
        for (p, w) in &self.parts {
            let mut y = p.ask(rows)?;
            if self.classes > 0 {
                y.chunks_mut(self.classes).for_each(softmax);
            }
            for (o, v) in out.iter_mut().zip(&y) {
                *o += w * v;
            }
        }
        if self.classes > 0 {
            out.iter_mut()
                .for_each(|p| *p = p.max(f32::from_bits(1)).ln());
        }
        Ok(())
    }
}

/// Turns scores into chances that add up to 1.
pub fn softmax(v: &mut [f32]) {
    let max = v.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    if !max.is_finite() {
        return;
    }
    let mut sum = 0.0;
    for x in v.iter_mut() {
        *x = (*x - max).exp();
        sum += *x;
    }
    v.iter_mut().for_each(|x| *x /= sum);
}

/// Opens the model of shape s that the weights hold.
pub(super) fn open(s: &Shape, t: &Tensors) -> Result<Arc<dyn Module>> {
    if s.kind != MIX {
        let shape = s
            .model()
            .ok_or_else(|| Error::Weights(format!("an automatic model of kind {:?}", s.kind)))?;
        return table(&shape.to_string(), t);
    }
    let weights = t.floats_of("Weights", s.parts.len())?;
    let mut parts = Vec::with_capacity(s.parts.len());
    for (i, (p, w)) in s.parts.iter().zip(weights).enumerate() {
        if p.kind == MIX {
            return Err(Error::Weights("a mix within a mix".into()));
        }
        parts.push((open(p, &t.part(&format!("Parts.{i}")))?, w));
    }
    let same = |m: &(Arc<dyn Module>, f32)| (m.0.width(), m.0.answers());
    let first = parts.first().map(same);
    if first.is_none_or(|(_, a)| a != s.classes.max(1))
        || parts.iter().any(|p| Some(same(p)) != first)
    {
        return Err(Error::Weights("a mix of models that don't fit".into()));
    }
    Ok(Arc::new(Mix {
        parts,
        classes: s.classes,
    }))
}

/// Makes one model of a few: their weights side by side and their shapes
/// in one.
fn mixed(parts: Vec<(Shape, &Tensors, f64)>, classes: usize) -> (Shape, Tensors) {
    let mut t = Tensors::new();
    let mut shape = Shape {
        kind: MIX.into(),
        family: MIX.into(),
        classes,
        ..Shape::default()
    };
    let mut weights = Vec::with_capacity(parts.len());
    for (i, (mut s, part, w)) in parts.into_iter().enumerate() {
        t.put(&format!("Parts.{i}"), part);
        s.weight = w;
        shape.parts.push(s);
        weights.push(w as f32);
    }
    t.put_floats("Weights", &[weights.len()], &weights);
    (shape, t)
}

/// One model that answers with the weighed average of parts that couldn't
/// be made one in a better way.
pub(super) fn blended(parts: &[Tensors], weights: &[f64]) -> Result<Made> {
    let total: f64 = weights.iter().sum();
    let mut all = Vec::with_capacity(parts.len());
    let mut classes = 0;
    for (t, w) in parts.iter().zip(weights) {
        let family = if t.has("Weight") { LINEAR } else { BOOST };
        let s = Shape::around(family, t)?;
        classes = match Seen::noted(t) {
            Some((_, of)) => of,
            None => classes,
        };
        all.push((s, t, if total > 0.0 { w / total } else { 0.0 }));
    }
    let (shape, t) = mixed(all, classes);
    Ok(t.with_shape(serde_json::to_string(&shape)?))
}

/// A kind and its settings, by the names people are shown.
#[derive(Clone, Debug, PartialEq)]
struct Candidate {
    family: &'static str,
    settings: BTreeMap<String, f64>,
}

impl Candidate {
    fn new(family: &'static str, settings: &[(&str, f64)]) -> Candidate {
        let settings = settings.iter().map(|(k, v)| ((*k).to_owned(), *v));
        Candidate {
            family,
            settings: settings.collect(),
        }
    }

    fn get(&self, name: &str, or: f64) -> f64 {
        self.settings.get(name).copied().unwrap_or(or)
    }

    /// Fits it to d's rows, in room bytes for the model it makes.
    fn fit(&self, d: &Data, task: Task, room: usize, w: &dyn Watch) -> Result<Made> {
        let of = Inputs {
            room,
            ..Inputs::default()
        };
        // Only the search as a whole knows how far it is.
        let w = &Quiet(w);
        match self.family {
            FOREST => trees::forested(d, task, &of, w, self.get("MinLeaf", 2.0) as usize),
            LINEAR => straight::straight(d, task, &of, w),
            SVM => {
                let by = (self.get("C", 1.0), self.get("Gamma", 0.0));
                straight::vectors(d, task, &of, w, by)
            }
            KNN => {
                let by = if self.get("Distance", 1.0) == 1.0 {
                    Weights::Distance
                } else {
                    Weights::Uniform
                };
                straight::neighbours(d, task, w, self.get("K", 5.0) as usize, by)
            }
            BAYES => straight::naive_bayes(d, task, &of, w),
            _ => {
                let s = trees::Settings {
                    rate: self.get("LearningRate", 0.05),
                    depth: self.get("MaxDepth", 6.0) as usize,
                    leaf: self.get("MinLeaf", 5.0),
                    l2: self.get("L2", 1.0),
                    rows: self.get("Subsample", 1.0),
                    cols: self.get("ColSample", 1.0),
                    seed: SEED + 7,
                    ..trees::OURS
                };
                trees::boosted(d, task, &of, w, s)
            }
        }
    }
}

/// The candidates for a table of so many rows: each kind as it usually
/// does best, then more with settings drawn at random.
fn candidates(rows: usize, task: Task) -> Vec<Candidate> {
    let (svm, knn) = (rows <= SVM_ROWS, rows <= KNN_ROWS);
    let mut out = vec![
        Candidate::new(
            BOOST,
            &[
                ("LearningRate", 0.05),
                ("MaxDepth", 6.0),
                ("MinLeaf", 5.0),
                ("L2", 1.0),
            ],
        ),
        Candidate::new(FOREST, &[("MinLeaf", 2.0)]),
        Candidate::new(LINEAR, &[]),
    ];
    if svm {
        out.push(Candidate::new(SVM, &[("C", 1.0), ("Gamma", 0.0)]));
    }
    if knn {
        out.push(Candidate::new(KNN, &[("K", 5.0), ("Distance", 1.0)]));
    }
    if task != Task::Regression {
        out.push(Candidate::new(BAYES, &[]));
    }
    let mut r = Rand::new(Pcg::new(SEED, 0x6175_746f));
    let mut pick = |v: &[f64]| {
        let i = r.int_n(v.len());
        v.get(i).copied().unwrap_or_default()
    };
    for tries in 0..10 * TRIALS {
        if out.len() >= TRIALS {
            break;
        }
        let c = if svm && tries % 4 == 3 {
            Candidate::new(
                SVM,
                &[
                    ("C", pick(&[0.3, 3.0, 10.0, 30.0, 100.0])),
                    ("Gamma", pick(&[0.0, 0.03, 0.3, 1.0])),
                ],
            )
        } else if knn && tries % 7 == 5 {
            Candidate::new(
                KNN,
                &[
                    ("K", pick(&[3.0, 10.0, 20.0, 40.0])),
                    ("Distance", pick(&[0.0, 1.0])),
                ],
            )
        } else {
            Candidate::new(
                BOOST,
                &[
                    ("LearningRate", pick(&[0.02, 0.05, 0.1, 0.2])),
                    ("MaxDepth", pick(&[3.0, 4.0, 6.0, 8.0, 10.0])),
                    ("MinLeaf", pick(&[1.0, 5.0, 20.0, 50.0])),
                    ("L2", pick(&[0.0, 1.0, 5.0, 20.0])),
                    ("Subsample", pick(&[0.7, 0.85, 1.0])),
                    ("ColSample", pick(&[0.5, 0.8, 1.0])),
                ],
            )
        };
        if !out.contains(&c) {
            out.push(c);
        }
    }
    out.truncate(TRIALS);
    out
}

/// How far the answers p are from y: log loss, or the root of the mean
/// squared error.
fn score(task: Task, p: &[f32], y: &[f32]) -> f64 {
    let n = y.len().max(1) as f64;
    match task {
        Task::Regression => {
            let sum: f64 = p.iter().zip(y).map(|(p, y)| f64::from(p - y).powi(2)).sum();
            (sum / n).sqrt()
        }
        Task::Classification(k) => {
            let sum: f64 = p
                .chunks(k.max(1))
                .zip(y)
                .map(|(p, y)| {
                    let p = p.get(*y as usize).copied().unwrap_or(0.0);
                    -f64::from(p).max(1e-15).ln()
                })
                .sum();
            sum / n
        }
    }
}

/// The same in terms people read: the share right, or R².
pub(super) fn plain(task: Task, p: &[f32], y: &[f32]) -> f64 {
    let n = y.len().max(1) as f64;
    match task {
        Task::Regression => {
            let mean = y.iter().map(|&v| f64::from(v)).sum::<f64>() / n;
            let all: f64 = y.iter().map(|&v| (f64::from(v) - mean).powi(2)).sum();
            let off: f64 = p.iter().zip(y).map(|(p, y)| f64::from(p - y).powi(2)).sum();
            1.0 - off / all
        }
        Task::Classification(k) => {
            let right = p
                .chunks(k.max(1))
                .zip(y)
                .filter(|(p, y)| best(p) == **y as usize)
                .count();
            right as f64 / n
        }
    }
}

/// The place of the largest; the first of a tie.
pub fn best(p: &[f32]) -> usize {
    let mut at = 0;
    let mut most = f32::NEG_INFINITY;
    for (i, &v) in p.iter().enumerate() {
        if v > most {
            (at, most) = (i, v);
        }
    }
    at
}

/// What the model answers the rows with: numbers, or chances.
fn answers(t: &Tensors, task: Task, x: &[f32]) -> Result<Vec<f32>> {
    let m = table(t.shape().unwrap_or_default(), t)?;
    let mut p = m.ask(x)?;
    if let Task::Classification(k) = task {
        p.chunks_mut(k.max(1)).for_each(softmax);
    }
    Ok(p)
}

/// How a candidate did, and its answers for the rows it was scored on, in
/// their order.
struct Scored {
    score: f64,
    plain: f64,
    answers: Vec<f32>,
}

/// The rows candidates are scored on: each fold's to learn from and those
/// held out, with their places.
struct Exam {
    folds: Vec<(Data, Data, Vec<usize>)>,
    /// The answers to every row scored.
    y: Vec<f32>,
}

impl Exam {
    fn new(d: &Data) -> Result<Exam> {
        let n = d.rows();
        if n > MOST_FOLDED {
            let (train, held) = d.split(HELD_OUT, SEED);
            let y = held.y.clone();
            let places = (0..held.rows()).collect();
            return Ok(Exam {
                folds: vec![(train, held, places)],
                y,
            });
        }
        let k = FOLDS.min(n);
        if k < 2 {
            return Err(Error::Other("too few rows to compare models on".into()));
        }
        let perm = Rand::new(Pcg::new(SEED, 0x6376)).perm(n);
        let folds = (0..k)
            .map(|f| {
                let (lo, hi) = (f * n / k, (f + 1) * n / k);
                let (before, rest) = perm.split_at(lo);
                let (held, after) = rest.split_at(hi - lo);
                (
                    d.take(&[before, after].concat()),
                    d.take(held),
                    held.to_vec(),
                )
            })
            .collect();
        Ok(Exam {
            folds,
            y: d.y.clone(),
        })
    }

    /// Scores c: the mean over the folds, of which one has its model at a time.
    fn score(&self, c: &Candidate, task: Task, room: usize, w: &dyn Watch) -> Result<Scored> {
        let width = task.classes().max(1);
        let mut out = Scored {
            score: 0.0,
            plain: 0.0,
            answers: vec![0.0; self.y.len() * width],
        };
        let k = self.folds.len().max(1) as f64;
        for (train, held, places) in &self.folds {
            let p = answers(&c.fit(train, task, room, w)?, task, &held.x)?;
            let s = score(task, &p, &held.y);
            if s.is_nan() {
                return Err(Error::Other("it answered with no number".into()));
            }
            out.score += s / k;
            let v = plain(task, &p, &held.y);
            if v.is_finite() {
                out.plain += v / k;
            }
            for (&row, p) in places.iter().zip(p.chunks(width)) {
                if let Some(to) = out.answers.get_mut(row * width..(row + 1) * width) {
                    to.copy_from_slice(p);
                }
            }
        }
        Ok(out)
    }
}

/// The shares for answers p to rows whose right ones are y, by picking one
/// of them at a time, whichever helps the average most (Caruana et al.,
/// 2004), starting from the best alone. Returns them and the mix's score.
fn shares(p: &[&[f32]], y: &[f32], task: Task) -> (Vec<f64>, f64) {
    let mut counts = vec![0usize; p.len()];
    let mut sum = vec![0.0f32; p.first().map_or(0, |p| p.len())];
    let mut kept = (vec![0.0; p.len()], f64::INFINITY);
    for round in 0..PICKS {
        let mut pick = (0, f64::INFINITY);
        for (i, p) in p.iter().enumerate() {
            let by = 1.0 / (round + 1) as f32;
            let now: Vec<f32> = sum.iter().zip(*p).map(|(s, v)| (s + v) * by).collect();
            let s = score(task, &now, y);
            if s < pick.1 {
                pick = (i, s);
            }
        }
        if let (Some(c), Some(p)) = (counts.get_mut(pick.0), p.get(pick.0)) {
            *c += 1;
            sum.iter_mut().zip(*p).for_each(|(s, v)| *s += v);
        }
        if pick.1 < kept.1 {
            let all = (round + 1) as f64;
            kept = (counts.iter().map(|&c| c as f64 / all).collect(), pick.1);
        }
    }
    kept
}

/// What JSON can hold of v.
fn finite(v: f64) -> f64 {
    if v.is_finite() {
        v
    } else {
        0.0
    }
}

fn search(d: &Data, task: Task, of: &Inputs<'_>, w: &dyn Watch) -> Result<Made> {
    let room = of.room;
    let exam = Exam::new(d)?;
    let all = candidates(d.rows(), task);
    let start = Instant::now();
    let mut tried: Vec<(Candidate, u64, Result<Scored>)> = Vec::with_capacity(all.len());
    let trials = all.len();
    for (i, c) in all.into_iter().enumerate() {
        go_on(w)?;
        if i > 0 && start.elapsed() > BUDGET {
            break;
        }
        let began = Instant::now();
        // One that can't learn from this table fails alone; the others
        // still run.
        let s = exam.score(&c, task, room, w);
        go_on(w)?;
        let ms = u64::try_from(began.elapsed().as_millis()).unwrap_or(u64::MAX);
        tried.push((c, ms, s));
        w.progress(i + 1, trials);
    }
    let by = |s: &Result<Scored>| s.as_ref().map_or(f64::INFINITY, |s| s.score);
    tried.sort_by(|a, b| by(&a.2).total_cmp(&by(&b.2)));
    let notes: Vec<Trial> = tried
        .iter()
        .map(|(c, ms, s)| Trial {
            family: c.family.to_owned(),
            settings: c.settings.clone(),
            score: s.as_ref().map_or(0.0, |s| finite(s.score)),
            plain: s.as_ref().map_or(0.0, |s| finite(s.plain)),
            ms: *ms,
            failed: s.is_err(),
        })
        .collect();
    let mut good = Vec::with_capacity(tried.len());
    let mut why = None;
    for (c, _, s) in tried {
        match s {
            Ok(s) => good.push((c, s)),
            Err(e) => why = why.or(Some(e)),
        }
    }
    let Some((winner, won)) = good.first() else {
        return Err(why.unwrap_or_else(|| Error::Other("nothing could be fit".into())));
    };

    let p: Vec<&[f32]> = good
        .iter()
        .take(STACK)
        .map(|(_, s)| s.answers.as_slice())
        .collect();
    let (weights, mix) = shares(&p, &exam.y, task);
    drop(exam); // as large as the table, and more
    let used = weights.iter().filter(|w| **w > 0.0).count();
    let (mut shape, t) = if used > 1 && mix < won.score * (1.0 - MARGIN) {
        let mut fitted = Vec::with_capacity(used);
        for ((c, _), share) in good.iter().zip(&weights).filter(|(_, share)| **share > 0.0) {
            go_on(w)?;
            // They are all held until they are one.
            let m = c.fit(d, task, room / used, w)?;
            fitted.push((Shape::around(c.family, &m)?, m, *share));
        }
        let parts = fitted.iter().map(|(s, t, w)| (s.clone(), t, *w)).collect();
        mixed(parts, task.classes())
    } else {
        let best = winner.fit(d, task, room, w)?;
        (Shape::around(winner.family, &best)?, best)
    };
    shape.tried = notes;
    shape.metric = match task {
        Task::Regression => "rmse",
        Task::Classification(_) => "log loss",
    }
    .into();
    Ok(t.with_shape(serde_json::to_string(&shape)?))
}

pub static AUTO: Learner = Learner {
    how: How::Table(search),
    build: table,
    merge: None,
    holds_back: false,
};

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn a_mix_needs_both() {
        // Two models each wrong where the other is right.
        let y = [1.0, 2.0, 3.0, 4.0];
        let (a, b) = ([2.0, 1.0, 4.0, 3.0], [0.0, 3.0, 2.0, 5.0]);
        let (w, s) = shares(&[&a, &b], &y, Task::Regression);
        assert_eq!((w, s), (vec![0.5, 0.5], 0.0));
        assert_eq!(best(&[1.0, 3.0, 3.0]), 1);
    }
}
