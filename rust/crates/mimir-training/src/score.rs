// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Judging a model on examples, one by one, for the report of its run.

use std::time::Instant;

use ferrostat::data::Targets;
use mimir_arch::kinds::auto;
use mimir_arch::registry::output;
use mimir_arch::{sureness, Architecture, Module};
use mimir_data::gomath;
use mimir_data::gorand::{Pcg, Rand};

use crate::error::{Error, Result};
use crate::examples::{part, Examples};
use crate::report::{
    ClassScore, Curve, Method, MethodPart, MethodTrial, Point, Report, Taught, CURVE_STEPS,
};
use crate::task::{go_on, Follow};

/// The most labels a report keeps a confusion table for, and the most it
/// scores one by one.
const MAX_CONFUSION: usize = 30;
const MAX_CLASSES: usize = 200;
/// How many real answers and guesses a number model's report keeps for its
/// chart, and how many real answers it keeps to score always answering
/// their average.
const MAX_POINTS: usize = 200;
const MAX_REALS: usize = 20_000;
/// How many suggestions a ranked model is scored on when its kind doesn't
/// say.
const DEFAULT_K: usize = 5;
/// The most examples a model is scored on again among those it learned
/// from: past it, the time isn't worth the number.
const MAX_TAUGHT: usize = 200_000;
/// How many standard errors either side of a score hold the real one 95%
/// of the time.
const Z95: f64 = 1.959964;

/// What a model's answers to some examples come to.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Judged {
    /// The average loss, as a network of this kind learns by: how
    /// surprised it was by the right labels, or the squared miss in the
    /// answers' spread.
    pub loss: f64,
    /// The share of right labels, or of numbers close enough (see
    /// [`Closeness`]).
    pub accuracy: f64,
    /// How far numbers are off on average; 0 for labels.
    pub mae: f64,
}

/// Has model answer the examples, a batch at a time, and tells each what
/// they came to.
fn ask(
    model: &dyn Module,
    set: &Examples,
    follow: &dyn Follow,
    mut each: impl FnMut(&[f32], Targets<'_>) -> Result<()>,
) -> Result<()> {
    let mut out = Vec::new();
    let mut pass = set.pass();
    while let Some(b) = pass.batch()? {
        go_on(follow)?;
        if model.width() * b.len() != b.x.len() {
            return Err(Error::other("the model reads other examples"));
        }
        out.clear();
        out.resize(b.len() * model.answers(), 0.0);
        model.run(b.x, &mut out)?;
        each(&out, b.y)?;
    }
    Ok(())
}

/// Judges a model as each pass of a network is judged. spread is that of a
/// number model's answers.
pub fn judge(
    model: &dyn Module,
    set: &Examples,
    spread: f32,
    follow: &dyn Follow,
) -> Result<Judged> {
    let mut sums = Sums::new(spread, &[]);
    ask(model, set, follow, |out, y| {
        sums.add(out, y);
        Ok(())
    })?;
    Ok(sums.judged())
}

/// What to multiply the model's logits by to be as sure as it is right on
/// examples it didn't learn from (see [`sureness`]); None when it picks no
/// category, or is fine as it is.
pub(crate) fn sure(
    model: &dyn Module,
    a: &Architecture,
    held: &Examples,
    follow: &dyn Follow,
) -> Result<Option<f64>> {
    if a.answers != output::CLASS {
        return Ok(None);
    }
    let (mut said, mut real) = (Vec::new(), Vec::new());
    ask(model, held, follow, |out, y| {
        if let Targets::Classes(y) = y {
            said.extend_from_slice(out);
            real.extend_from_slice(y);
        }
        Ok(())
    })?;
    Ok(sureness::fit(&said, model.answers(), &real))
}

/// Adds up what [`Judged`] holds, batch by batch.
#[derive(Clone, Debug)]
pub(crate) struct Sums<'a> {
    close: Closeness,
    /// How much each label counts in the loss; empty when alike.
    weights: &'a [f32],
    loss: f64,
    batches: f64,
    right: f64,
    off: f64,
    n: f64,
}

impl<'a> Sums<'a> {
    pub(crate) fn new(spread: f32, weights: &'a [f32]) -> Sums<'a> {
        Sums {
            close: Closeness::of(spread),
            weights,
            loss: 0.0,
            batches: 0.0,
            right: 0.0,
            off: 0.0,
            n: 0.0,
        }
    }

    /// Adds a batch's answers, one row of them per example.
    pub(crate) fn add(&mut self, out: &[f32], y: Targets<'_>) {
        let mut loss = 0.0;
        let n = match y {
            Targets::Classes(y) => {
                let width = out.len() / y.len().max(1);
                for (row, &real) in out.chunks_exact(width.max(1)).zip(y) {
                    let weight = self.weights.get(real).copied().map_or(1.0, f64::from);
                    loss -= weight * log_softmax(row, real);
                    self.right += f64::from(u8::from(argmax(row) == real));
                }
                y.len()
            }
            Targets::Values(_, y) => {
                let scale = f64::from(1.0 / self.close.spread.max(1e-6));
                for (&guess, &real) in out.iter().zip(y) {
                    let (guess, real) = (f64::from(guess), f64::from(real));
                    let d = (guess - real) * scale;
                    loss += d * d;
                    self.right += f64::from(u8::from(self.close.enough(guess, real)));
                    self.off += (guess - real).abs();
                }
                y.len()
            }
        };
        self.loss += loss / n.max(1) as f64;
        self.batches += 1.0;
        self.n += n as f64;
    }

    pub(crate) fn judged(&self) -> Judged {
        Judged {
            loss: self.loss / self.batches.max(1.0),
            accuracy: self.right / self.n.max(1.0),
            mae: self.off / self.n.max(1.0),
        }
    }
}

/// The log of 1e-12.
const LEAST_LOG: f64 = -27.631_021_115_928_547;

/// When a number counts as right in a pass's "accuracy": within 10% of the
/// real answer, or within a tenth of the answers' spread for ones near
/// zero.
#[derive(Clone, Copy, Debug)]
pub struct Closeness {
    spread: f32,
}

impl Closeness {
    pub fn of(spread: f32) -> Closeness {
        Closeness { spread }
    }

    pub fn enough(self, guess: f64, real: f64) -> bool {
        (guess - real).abs() <= (0.1 * real.abs()).max(0.1 * f64::from(self.spread))
    }
}

/// Scores a model on a set of examples in detail, for its kind of answer.
pub fn score(
    model: &dyn Module,
    set: &Examples,
    a: &Architecture,
    labels: &[String],
    follow: &dyn Follow,
) -> Result<Report> {
    let mut scorer = Scorer::new(a, labels)?;
    let start = Instant::now();
    ask(model, set, follow, |out, y| scorer.add(out, y))?;
    let mut r = scorer.report();
    r.millis_per_example = millis_each(start, r.examples);
    Ok(r)
}

/// How long each of n answers took since start, to the microsecond in all.
fn millis_each(start: Instant, n: usize) -> f64 {
    if n == 0 {
        return 0.0;
    }
    start.elapsed().as_micros() as f64 / 1000.0 / n as f64
}

/// Adds to report, made on examples kept aside, the headline scores on the
/// examples in set, those the model learned from, so people can see
/// whether it learned them by heart. It does nothing when nothing was kept
/// aside, when set is too big, or when they can't be scored.
pub fn score_taught(
    report: &mut Report,
    model: &dyn Module,
    set: &Examples,
    a: &Architecture,
    labels: &[String],
    follow: &dyn Follow,
) {
    if report.on_training || set.len() > MAX_TAUGHT {
        return;
    }
    if let Ok(r) = score(model, set, a, labels, follow) {
        if r.examples > 0 {
            report.taught = Some(Taught {
                examples: r.examples,
                accuracy: r.accuracy,
                balanced_accuracy: r.balanced_accuracy,
                mae: r.mae,
                r2: r.r2,
            });
        }
    }
}

/// What an automatic search kept and tried, read from the shape of the
/// model it made; None for other models.
pub fn method_of(shape: &str) -> Option<Method> {
    let p = auto::pick_of(shape)?;
    Some(Method {
        kind: p.family,
        trees: p.trees,
        metric: p.metric,
        parts: p
            .parts
            .into_iter()
            .map(|p| MethodPart {
                kind: p.family,
                weight: p.weight,
                trees: p.trees,
            })
            .collect(),
        trials: p
            .tried
            .into_iter()
            .map(|t| MethodTrial {
                kind: t.family,
                settings: t.settings,
                score: t.score,
                plain: t.plain,
                millis: i64::try_from(t.ms).unwrap_or(i64::MAX),
                failed: t.failed,
            })
            .collect(),
    })
}

/// Scores a model one answer at a time, as a benchmark asks it each of its
/// examples.
pub struct Tally {
    scorer: Scorer,
    start: Instant,
}

impl Tally {
    /// Starts scoring a model of kind a that answers with labels.
    pub fn new(a: &Architecture, labels: &[String]) -> Result<Tally> {
        Ok(Tally {
            scorer: Scorer::new(a, labels)?,
            start: Instant::now(),
        })
    }

    /// Adds a number model's guess at a real answer.
    pub fn number(&mut self, guess: f64, real: f64) {
        if let Scorer::Numbers(s) = &mut self.scorer {
            s.add(f64::from(guess as f32), f64::from(real as f32));
        }
    }

    /// Adds a label model's scores, one per label, for an example whose
    /// real answer is label. A label the model never learned counts as
    /// wrong.
    pub fn label(&mut self, scores: &[f32], label: &str) -> Result<()> {
        let Scorer::Labels(s) = &mut self.scorer else {
            return Ok(());
        };
        match s.labels.iter().position(|l| l == label) {
            Some(real) => self.scorer.add(scores, Targets::Classes(&[real])),
            None => {
                s.missed += 1;
                Ok(())
            }
        }
    }

    /// Sums the answers up.
    pub fn report(&self) -> Report {
        let mut r = self.scorer.report();
        r.millis_per_example = millis_each(self.start, r.examples);
        r
    }
}

/// Collects a model's answers, then sums them up into a report.
enum Scorer {
    Labels(Labels),
    Numbers(Numbers),
}

impl Scorer {
    fn new(a: &Architecture, labels: &[String]) -> Result<Scorer> {
        let ranked = a.answers == output::RANKED;
        match a.answers.as_str() {
            output::NUMBER => Ok(Scorer::Numbers(Numbers::default())),
            output::CLASS | output::RANKED => {
                let k = match usize::try_from(a.items) {
                    _ if !ranked => 0,
                    Ok(k) if k > 0 => k,
                    _ => DEFAULT_K,
                };
                Ok(Scorer::Labels(Labels::new(labels, ranked, k)))
            }
            other => Err(Error::Other(format!(
                "training: no report for {other} models"
            ))),
        }
    }

    /// Adds a batch's answers, one row of them per example.
    fn add(&mut self, out: &[f32], y: Targets<'_>) -> Result<()> {
        match (self, y) {
            (Scorer::Labels(s), Targets::Classes(y)) => {
                let width = s.labels.len();
                if width == 0 || out.len() != y.len() * width {
                    return Err(Error::Other(format!(
                        "training: {} scores for {} answers of {width} labels",
                        out.len(),
                        y.len()
                    )));
                }
                for (row, &real) in out.chunks_exact(width).zip(y) {
                    s.add(row, real);
                }
                Ok(())
            }
            (Scorer::Numbers(s), Targets::Values(_, y)) if y.len() == out.len() => {
                for (&guess, &real) in out.iter().zip(y) {
                    s.add(f64::from(guess), f64::from(real));
                }
                Ok(())
            }
            (_, y) => {
                let n = match y {
                    Targets::Classes(y) => y.len(),
                    Targets::Values(_, y) => y.len(),
                };
                Err(Error::Other(format!(
                    "training: {} predictions for {n} answers",
                    out.len()
                )))
            }
        }
    }

    fn report(&self) -> Report {
        match self {
            Scorer::Labels(s) => s.report(),
            Scorer::Numbers(s) => s.report(),
        }
    }
}

/// A label or ranked model's answers so far.
struct Labels {
    labels: Vec<String>,
    ranked: bool,
    n: usize,
    /// Examples whose answer is a label the model doesn't know: wrong,
    /// whatever it says.
    missed: usize,
    /// Each real label (row) against each guess, end to end.
    confusion: Vec<i64>,
    log_loss: f64,
    /// How many the right answer was in the first i + 1 suggestions of,
    /// and how near the top it was.
    hits: Vec<f64>,
    rr: f64,
    ndcg: f64,
    /// Per label, the examples by the chance the model gave it (see
    /// [`Curve`]); none with too many labels.
    curves: Vec<Curve>,
}

fn bump<T: std::ops::AddAssign>(v: &mut [T], i: usize, by: T) {
    if let Some(v) = v.get_mut(i) {
        *v += by;
    }
}

impl Labels {
    fn new(labels: &[String], ranked: bool, k: usize) -> Labels {
        let n = labels.len();
        let curve = |l: &String| Curve {
            label: l.clone(),
            real: vec![0; CURVE_STEPS],
            other: vec![0; CURVE_STEPS],
        };
        Labels {
            labels: labels.to_vec(),
            ranked,
            n: 0,
            missed: 0,
            confusion: vec![0; n * n],
            log_loss: 0.0,
            hits: vec![0.0; k.min(n)],
            rr: 0.0,
            ndcg: 0.0,
            curves: if (2..=MAX_CONFUSION).contains(&n) {
                labels.iter().map(curve).collect()
            } else {
                Vec::new()
            },
        }
    }

    /// Adds an example's scores, one per label, and its real label.
    fn add(&mut self, row: &[f32], real: usize) {
        if real >= row.len() {
            return;
        }
        bump(&mut self.confusion, real * row.len() + argmax(row), 1);
        self.log_loss -= log_softmax(row, real);
        self.chances(row, real);
        if !self.hits.is_empty() {
            self.rank(row, real);
        }
        self.n += 1;
    }

    /// Counts where the right label stands among the model's suggestions,
    /// the earlier label first when two have the same score.
    fn rank(&mut self, row: &[f32], real: usize) {
        let score = row.get(real).copied().unwrap_or_default();
        let before = row
            .iter()
            .enumerate()
            .filter(|&(j, &v)| v > score || (v == score && j < real))
            .count();
        self.rr += 1.0 / (before + 1) as f64;
        if before < self.hits.len() {
            self.ndcg += 1.0 / ((before + 2) as f64).log2();
            for h in self.hits.iter_mut().skip(before) {
                *h += 1.0;
            }
        }
    }

    /// Counts an example with each label's chance in the steps of its
    /// curve, as real for the example's answer and other for the rest.
    fn chances(&mut self, row: &[f32], real: usize) {
        if self.curves.is_empty() {
            return;
        }
        let (top, sum) = softmax_sum(row);
        for (j, (curve, &v)) in self.curves.iter_mut().zip(row).enumerate() {
            let chance = gomath::exp(f64::from(v) - top) / sum;
            let step = ((chance * CURVE_STEPS as f64) as usize).min(CURVE_STEPS - 1);
            let count = if j == real {
                &mut curve.real
            } else {
                &mut curve.other
            };
            bump(count, step, 1);
        }
    }

    fn report(&self) -> Report {
        let mut r = Report {
            kind: if self.ranked {
                output::RANKED.into()
            } else {
                output::CLASS.into()
            },
            examples: self.n + self.missed,
            ..Report::default()
        };
        if r.examples == 0 {
            return r;
        }
        let n = r.examples as f64;
        let k = self.labels.len();
        let row = |i: usize| part(&self.confusion, i, k);
        let real: Vec<i64> = (0..k).map(|i| row(i).iter().sum()).collect();
        let (mut right, mut recall, mut f1) = (0.0, 0.0, 0.0);
        let mut labelled = 0;
        for (i, (label, &support)) in self.labels.iter().zip(&real).enumerate() {
            let hit = row(i).get(i).copied().unwrap_or_default() as f64;
            let guessed: i64 = self.confusion.iter().skip(i).step_by(k).sum();
            right += hit;
            let mut c = ClassScore {
                label: label.clone(),
                support,
                ..ClassScore::default()
            };
            if guessed > 0 {
                c.precision = hit / guessed as f64;
            }
            if support > 0 {
                c.recall = hit / support as f64;
                labelled += 1;
            }
            if c.precision + c.recall > 0.0 {
                c.f1 = 2.0 * c.precision * c.recall / (c.precision + c.recall);
            }
            if support > 0 {
                f1 += c.f1;
            }
            if k <= MAX_CLASSES {
                recall += c.recall;
                r.classes.push(c);
            }
        }
        r.accuracy = right / n;
        if labelled > 0 {
            r.balanced_accuracy = recall / f64::from(labelled);
            r.macro_f1 = f1 / f64::from(labelled);
        }
        (r.accuracy_low, r.accuracy_high) = wilson(right, n);
        // The score to beat: always giving the answer most of these have.
        let mut most = 0;
        for (label, &count) in self.labels.iter().zip(&real) {
            if count > most {
                most = count;
                r.baseline_label.clone_from(label);
            }
        }
        r.baseline = most as f64 / n;
        if self.n > 0 {
            r.log_loss = self.log_loss / self.n as f64;
        }
        if k <= MAX_CONFUSION {
            r.confusion = (0..k).map(|i| row(i).to_vec()).collect();
        }
        for (class, curve) in r.classes.iter_mut().zip(&self.curves) {
            class.auc = auc(&curve.real, &curve.other);
        }
        r.curves.clone_from(&self.curves);
        r.auc = overall_auc(&r.classes);
        r.base_log_loss = prior_loss(&real);
        if self.ranked {
            r.k = self.hits.len();
            (r.mrr, r.ndcg) = (self.rr / n, self.ndcg / n);
            r.hit_at = self.hits.iter().map(|h| h / n).collect();
        }
        r
    }
}

/// A number model's answers so far.
#[derive(Default)]
struct Numbers {
    n: usize,
    off: f64,
    off_squared: f64,
    real: f64,
    real_squared: f64,
    within: f64,
    /// Each miss as a share of the real answer; `zero` says a real answer
    /// was 0, so there is no such share.
    shares: f64,
    zero: bool,
    points: Vec<Point>,
    /// Some real answers, picked as points are.
    reals: Vec<f64>,
    /// Chooses which answers are kept, so they are a fair sample of all of
    /// them rather than the first.
    pick: Option<Rand>,
}

impl Numbers {
    /// Where the next answer is kept among up to most: at the end while
    /// there is room, then in place of a random kept one, with the same
    /// chance for every answer.
    fn place(&mut self, kept: usize, most: usize) -> Option<usize> {
        if kept < most {
            return Some(kept);
        }
        let pick = self.pick.get_or_insert_with(|| Rand::new(Pcg::new(1, 2)));
        Some(pick.int_n(self.n + 1)).filter(|&j| j < most)
    }

    fn add(&mut self, guess: f64, real: f64) {
        let d = guess - real;
        self.off += d.abs();
        self.off_squared += d * d;
        self.real += real;
        self.real_squared += real * real;
        if d.abs() <= 0.1 * real.abs() {
            self.within += 1.0;
        }
        if real == 0.0 {
            self.zero = true;
        } else {
            self.shares += (d / real).abs();
        }
        match self.place(self.reals.len(), MAX_REALS) {
            Some(j) if j < self.reals.len() => self.reals.splice(j..=j, [real]).for_each(drop),
            Some(_) => self.reals.push(real),
            None => {}
        }
        let point = Point { real, guess };
        match self.place(self.points.len(), MAX_POINTS) {
            Some(j) if j < self.points.len() => self.points.splice(j..=j, [point]).for_each(drop),
            Some(_) => self.points.push(point),
            None => {}
        }
        self.n += 1;
    }

    fn report(&self) -> Report {
        let mut r = Report {
            kind: output::NUMBER.into(),
            examples: self.n,
            ..Report::default()
        };
        if self.n == 0 {
            return r;
        }
        let n = self.n as f64;
        r.mae = self.off / n;
        r.rmse = (self.off_squared / n).sqrt();
        r.within10 = self.within / n;
        r.points.clone_from(&self.points);
        // R² compares the errors with always answering the average.
        let spread = self.real_squared - self.real * self.real / n;
        if spread > 0.0 {
            r.r2 = 1.0 - self.off_squared / spread;
            r.base_rmse = (spread / n).sqrt();
        }
        if !self.zero {
            r.mape = self.shares / n;
        }
        self.base(&mut r, self.real / n);
        // How far the average miss on new examples may be from this one:
        // the spread of the misses over the square root of how many.
        if n > 1.0 {
            let sd = (self.off_squared / n - r.mae * r.mae).max(0.0).sqrt();
            let half = Z95 * sd / n.sqrt();
            (r.mae_low, r.mae_high) = ((r.mae - half).max(0.0), r.mae + half);
        }
        r
    }

    /// Scores always answering mean on the real answers kept.
    fn base(&self, r: &mut Report, mean: f64) {
        let (mut off, mut shares, mut within) = (0.0, 0.0, 0.0);
        for &t in &self.reals {
            let d = (mean - t).abs();
            off += d;
            if t != 0.0 {
                shares += d / t.abs();
            }
            if d <= 0.1 * t.abs() {
                within += 1.0;
            }
        }
        let k = self.reals.len().max(1) as f64;
        (r.base_mae, r.base_within10) = (off / k, within / k);
        if !self.zero {
            r.base_mape = shares / k;
        }
    }
}

/// The second label's AUC for two labels, as the first's says the same, or
/// the average over labels that have one.
fn overall_auc(classes: &[ClassScore]) -> f64 {
    if let [_, second] = classes {
        return second.auc;
    }
    let some: Vec<f64> = classes.iter().map(|c| c.auc).filter(|&a| a > 0.0).collect();
    some.iter().sum::<f64>() / some.len().max(1) as f64
}

/// The log loss of always giving each label its share of the examples,
/// from how many have each.
fn prior_loss(real: &[i64]) -> f64 {
    let total: i64 = real.iter().sum();
    real.iter()
        .filter(|&&c| c > 0)
        .map(|&c| c as f64 / total as f64)
        .fold(0.0, |loss, p| loss - p * gomath::log(p))
}

/// The chance that, of one example counted in real and one in other, the
/// real one had the higher chance, those in the same step counting half; 0
/// when either is empty.
fn auc(real: &[i64], other: &[i64]) -> f64 {
    let sum = |v: &[i64]| v.iter().map(|&n| n as f64).sum::<f64>();
    let (pos, neg) = (sum(real), sum(other));
    if pos == 0.0 || neg == 0.0 {
        return 0.0;
    }
    let (mut below, mut area) = (0.0, 0.0);
    for (&r, &o) in real.iter().zip(other) {
        let (r, o) = (r as f64, o as f64);
        area += r * (below + o / 2.0);
        below += o;
    }
    area / (pos * neg)
}

/// The range a share of right answers, right out of n, likely falls in on
/// new examples, 95% of the time: the Wilson score interval, which stays
/// inside 0 to 1 and is fair to few examples and to shares near 0 or 1.
pub fn wilson(right: f64, n: f64) -> (f64, f64) {
    if n <= 0.0 {
        return (0.0, 0.0);
    }
    let (p, z2) = (right / n, Z95 * Z95);
    let mid = (p + z2 / (2.0 * n)) / (1.0 + z2 / n);
    let half = Z95 * (p * (1.0 - p) / n + z2 / (4.0 * n * n)).sqrt() / (1.0 + z2 / n);
    ((mid - half).max(0.0), (mid + half).min(1.0))
}

/// The first of the highest scores.
pub(crate) fn argmax(row: &[f32]) -> usize {
    let mut best = (0, row.first().copied().unwrap_or_default());
    for (i, &v) in row.iter().enumerate() {
        if v > best.1 {
            best = (i, v);
        }
    }
    best.0
}

/// The highest score, and the sum of how likely each label is beside it.
fn softmax_sum(row: &[f32]) -> (f64, f64) {
    let top = f64::from(row.get(argmax(row)).copied().unwrap_or_default());
    let sum = row.iter().map(|&v| gomath::exp(f64::from(v) - top)).sum();
    (top, sum)
}

/// The log of the chance the scores give label i. A model that counts, as
/// one of nearest neighbours does, can give a label no chance at all, and
/// that counts as one in a million million here: one such answer would
/// otherwise outweigh thousands of others.
fn log_softmax(row: &[f32], i: usize) -> f64 {
    let (top, sum) = softmax_sum(row);
    let log = f64::from(row.get(i).copied().unwrap_or_default()) - top - gomath::log(sum);
    log.max(LEAST_LOG)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use ferrostat::tensor::Shape;

    use super::*;

    fn near(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-9
    }

    fn kind(answers: &str) -> Architecture {
        Architecture {
            answers: answers.into(),
            items: 2,
            ..Architecture::default()
        }
    }

    fn names(labels: &[&str]) -> Vec<String> {
        labels.iter().map(|l| (*l).into()).collect()
    }

    fn labels(kind_of: &str, labels: &[&str], rows: &[&[f32]], real: &[usize]) -> Report {
        let mut s = Scorer::new(&kind(kind_of), &names(labels)).unwrap();
        s.add(&rows.concat(), Targets::Classes(real)).unwrap();
        s.report()
    }

    fn numbers(guess: &[f32], real: &[f32]) -> Report {
        let mut s = Scorer::new(&kind("number"), &[]).unwrap();
        let shape = Shape::new(&[real.len(), 1]).unwrap();
        s.add(guess, Targets::Values(shape, real)).unwrap();
        s.report()
    }

    #[test]
    fn labels_are_scored_one_by_one() {
        // no said for no, yes for no, yes for yes twice.
        let r = labels(
            "class",
            &["no", "yes"],
            &[&[2.0, 0.0], &[0.0, 1.0], &[0.0, 3.0], &[1.0, 2.0]],
            &[0, 0, 1, 1],
        );
        assert_eq!((r.examples, r.confusion), (4, vec![vec![1, 1], vec![0, 2]]));
        assert!(near(r.accuracy, 0.75) && r.log_loss > 0.0);
        let [no, yes] = r.classes.as_slice() else {
            unreachable!()
        };
        assert!(near(no.precision, 1.0) && near(no.recall, 0.5));
        assert!(near(yes.precision, 2.0 / 3.0) && near(yes.recall, 1.0));
        assert_eq!(yes.support, 2);
        assert!(near(r.macro_f1, (2.0 / 3.0 + 0.8) / 2.0));
    }

    #[test]
    fn suggestions_are_scored_by_their_place() {
        let row: &[f32] = &[3.0, 2.0, 1.0];
        let r = labels("ranked", &["a", "b", "c"], &[row, row, row], &[0, 1, 2]);
        assert_eq!(r.k, 2);
        assert!(near(r.hit_at[0], 1.0 / 3.0) && near(r.hit_at[1], 2.0 / 3.0));
        assert!(near(r.mrr, (1.0 + 0.5 + 1.0 / 3.0) / 3.0));
        assert!(near(r.ndcg, (1.0 + 1.0 / 3f64.log2()) / 3.0));
    }

    #[test]
    fn numbers_are_scored_beside_their_average() {
        let r = numbers(&[10.0, 22.0, 30.0], &[10.0, 20.0, 36.0]);
        assert!(near(r.mae, 8.0 / 3.0) && near(r.rmse, (40.0f64 / 3.0).sqrt()));
        assert!(near(r.within10, 2.0 / 3.0) && near(r.r2, 1.0 - 40.0 / 344.0));
        assert_eq!(r.points.len(), 3);

        let r = numbers(&[11.0, 18.0, 30.0], &[10.0, 20.0, 30.0]);
        assert!(near(r.mape, 0.2 / 3.0));
        assert!(near(r.base_mae, 20.0 / 3.0) && near(r.base_rmse, (200.0f64 / 3.0).sqrt()));
        assert!(near(r.base_mape, (1.0 + 1.0 / 3.0) / 3.0) && near(r.base_within10, 1.0 / 3.0));
        assert!(near(r.rmse / (1.0 - r.r2).sqrt(), r.base_rmse));

        // A real answer of 0 has no share to miss by.
        let r = numbers(&[1.0, 2.0], &[0.0, 2.0]);
        assert_eq!((r.mape, r.base_mape), (0.0, 0.0));
    }

    #[test]
    fn curves_count_the_chances_given() {
        let two = ["no", "yes"];
        let sure: [&[f32]; 4] = [&[3.0, 0.0], &[1.0, 0.0], &[0.0, 1.0], &[0.0, 3.0]];
        let r = labels("class", &two, &sure, &[0, 0, 1, 1]);
        let yes = &r.curves[1];
        assert_eq!((yes.label.as_str(), yes.real.len()), ("yes", 100));
        assert_eq!(yes.real.iter().sum::<i64>(), 2);
        assert_eq!(yes.other.iter().sum::<i64>(), 2);
        assert_eq!(yes.real[95], 1);
        assert!(near(r.classes[0].auc, 1.0) && near(r.classes[1].auc, 1.0));

        let r = labels("class", &two, &sure, &[1, 1, 0, 0]);
        assert!(near(r.classes[1].auc, 0.0));
        let same: [&[f32]; 3] = [&[0.0, 0.0]; 3];
        let r = labels("class", &two, &same, &[0, 1, 1]);
        assert!(near(r.classes[1].auc, 0.5));
        // Only one label was scored: nothing to tell apart.
        let r = labels("class", &two, &sure[..2], &[0, 0]);
        assert_eq!((r.classes[0].auc, r.classes[1].auc), (0.0, 0.0));
        assert_eq!(r.curves.len(), 2);

        let many: Vec<String> = (0..=MAX_CONFUSION).map(|i| i.to_string()).collect();
        let many: Vec<&str> = many.iter().map(String::as_str).collect();
        let r = labels("class", &many, &[&vec![0.0; many.len()]], &[3]);
        assert!(r.curves.is_empty() && r.confusion.is_empty());
    }

    #[test]
    fn labels_are_scored_beside_doing_nothing() {
        let row: &[f32] = &[2.0, 0.0];
        let r = labels("class", &["stays", "leaves"], &[row; 4], &[0, 0, 0, 1]);
        assert!(near(r.accuracy, 0.75) && near(r.balanced_accuracy, 0.5));
        let want = -(0.75 * 0.75f64.ln() + 0.25 * 0.25f64.ln());
        assert!(near(r.base_log_loss, want));
        assert_eq!((r.baseline, r.baseline_label.as_str()), (0.75, "stays"));
    }

    #[test]
    fn the_points_kept_are_a_fair_sample() {
        let n = 5 * MAX_POINTS;
        let v: Vec<f32> = (0..n).map(|i| i as f32).collect();
        let r = numbers(&v, &v);
        assert_eq!(r.points.len(), MAX_POINTS);
        let late = r.points.iter().filter(|p| p.real >= MAX_POINTS as f64);
        assert!(late.count() > MAX_POINTS / 2);
    }

    #[test]
    fn a_tally_scores_one_answer_at_a_time() {
        let mut t = Tally::new(&kind("class"), &names(&["no", "yes"])).unwrap();
        for (scores, label) in [
            ([2.0, 0.0], "no"),
            ([0.0, 2.0], "yes"),
            ([0.0, 2.0], "yes"),
            ([2.0, 0.0], "yes"),
            // A label the model never learned.
            ([2.0, 0.0], "maybe"),
        ] {
            t.label(&scores, label).unwrap();
        }
        let r = t.report();
        assert_eq!(r.examples, 5);
        assert!(near(r.accuracy, 0.6) && r.millis_per_example >= 0.0);
        assert!(Tally::new(&kind("boxes"), &[]).is_err());
    }
}
