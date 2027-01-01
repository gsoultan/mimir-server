// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Teaching a run's model again on parts of its examples, to show whether more
//! examples would help, how steady its score is, and, for a network, how many
//! passes over the examples do best. The run's own model is left alone.

use mimir_arch::{Architecture, How, Learner, Module};
use mimir_data::gorand::{Pcg, Rand};
use mimir_data::table::MIN_ROWS;

use crate::error::{Error, Result};
use crate::examples::Examples;
use crate::load::{load, Loaded};
use crate::report::{Report, Study, StudyPass, StudyPoint};
use crate::score::judge;
use crate::settings::{DatasetKind, Epoch};
use crate::task::{go_on, teach, Follow, Outcome, Passed, Task, Ticks, SEED};

/// How many parts the examples are split into to see how steady the score
/// is: each part is kept aside once.
pub const FOLDS: usize = 5;
/// The fewest examples a study works with: a few for every part kept
/// aside.
pub const LEAST_ROWS: usize = 25;
/// The most examples a model is scored on to say how it does on what it
/// learned from.
const SAMPLE: usize = 2000;
/// The most passes the study of passes makes.
const MOST_PASSES: usize = 200;
/// The shares of a run's examples the learning curve learns from.
const SHARES: [f64; 5] = [0.1, 0.25, 0.5, 0.75, 1.0];

/// Whether runs of kind a on a dataset of kind k can be studied: those
/// that learn from a table, photos or sounds, a share at a time.
pub fn studyable(a: &Architecture, k: DatasetKind) -> bool {
    !a.custom && a.studyable.contains(&(k as i32))
}

/// How many times a study of a run of kind a teaches it.
pub fn fits(a: &Architecture) -> usize {
    SHARES.len() + FOLDS + usize::from(!a.learned)
}

/// Shows one fit of a study as its part of the whole, in thousandths.
struct Fit<'a> {
    follow: &'a dyn Follow,
    done: usize,
    of: usize,
    epochs: usize,
}

impl Follow for Fit<'_> {
    fn progress(&self, epoch: usize, step: usize, steps: usize, _: &[Epoch]) {
        let part = if steps == 0 {
            0.0
        } else {
            let done = epoch as f64 + step as f64 / steps as f64;
            (done / self.epochs.max(epoch).max(1) as f64).min(1.0)
        };
        let whole = 1000.0 * (self.done as f64 + part) / self.of.max(1) as f64;
        self.follow.progress(0, whole as usize, 1000, &[]);
    }

    fn stopped(&self) -> bool {
        self.follow.stopped()
    }

    fn room(&self) -> Option<usize> {
        self.follow.room()
    }
}

/// What a study teaches, and how far it is.
struct Parts<'a> {
    t: Task<'a>,
    l: &'a Loaded,
    follow: &'a dyn Follow,
    network: bool,
    spread: f32,
    done: usize,
}

/// Is told a network after each pass, which pass it was, and its score on
/// what it learned from.
type Each<'a> = dyn FnMut(&dyn Module, usize, f64) -> Result<()> + 'a;

impl Parts<'_> {
    /// The share right on set.
    fn score(&self, model: &dyn Module, set: &Examples) -> Result<f64> {
        Ok(judge(model, set, self.spread, self.follow)?.accuracy)
    }

    /// Teaches one part and gives its score on the examples kept aside
    /// and, after the last pass, on those it learned from. each is told
    /// that of every pass. A part too small to learn from gives None and
    /// is left off the picture; the study stops only when it is told to.
    fn fit(
        &mut self,
        learn: Examples,
        test: Examples,
        epochs: usize,
        mut each: Option<&mut Each<'_>>,
    ) -> Result<Option<(f64, f64)>> {
        let last = if self.network { epochs } else { 1 };
        let part = Loaded {
            test: Some(test),
            spec: self.l.spec.clone(),
            features: self.l.features.clone(),
            columns: self.l.columns.clone(),
            train: learn,
            skipped: 0,
            held_out_by: String::new(),
            made: 0,
            left: 0,
            piece: self.l.piece,
        };
        let known = sample(&part.train, SAMPLE);
        let mut learned = 0.0;
        let mut passed = |m: &dyn Module, epoch: usize| {
            if each.is_none() && epoch != last {
                return Ok(());
            }
            learned = self.score(m, &known)?;
            match &mut each {
                Some(each) => each(m, epoch, learned),
                None => Ok(()),
            }
        };
        let mut t = self.t.clone();
        t.settings.epochs = epochs;
        let shown = Fit {
            follow: self.follow,
            done: self.done,
            of: fits(self.t.arch),
            epochs: last,
        };
        let passed: Passed<'_> = Some(&mut passed);
        let taught = teach(&t, &part, &shown, passed);
        self.done += 1;
        go_on(self.follow)?;
        let score = taught.ok().and_then(|o| o.right());
        Ok(score.map(|s| (s, learned)))
    }
}

/// Teaches t's model again on parts of its examples. It makes no model,
/// only a report of kind "study".
pub(crate) fn study(t: &Task<'_>, follow: &dyn Follow) -> Result<Outcome> {
    let cells = Learner::of(&t.arch.name).is_some_and(|l| matches!(l.how, How::Cells(_)));
    if cells || !studyable(t.arch, t.source.kind) {
        return Err(Error::NoStudy(t.arch.title.clone()));
    }
    let mut settings = t.settings.clone();
    // Made-up rows come from every real one; a part must learn from its
    // own. Photos and sounds have none: how much each counts goes by its part.
    let made_up = settings.balance && t.source.kind == DatasetKind::Table;
    settings.balance &= !made_up;
    let l = load(t.source, t.arch, &settings, SEED, &Ticks::new(follow))?;
    let rows = l.train.len() + l.test.as_ref().map_or(0, Examples::len);
    if rows < LEAST_ROWS {
        return Err(Error::Table(format!(
            "finding out needs at least {LEAST_ROWS} examples, and there are {rows}"
        )));
    }
    let all = &l.train;
    let part = |rows: &[usize]| all.at(rows.to_vec(), all.batch());
    let (learn, test) = match &l.test {
        Some(test) => (part(all.rows()), part(test.rows())),
        None => {
            // Nothing was kept aside: keep a fifth aside here, so the
            // curve is scored on examples it never saw.
            let cut = all.len() - all.len() / FOLDS;
            let (learn, test) = all.rows().split_at(cut);
            (part(learn), part(test))
        }
    };
    let ran = settings.epochs.max(1);
    let network = Learner::of(&t.arch.name).is_none();
    let mut parts = Parts {
        t: Task {
            settings,
            history: Vec::new(),
            checkpoints: None,
            base: None,
            group: None,
            ..t.clone()
        },
        l: &l,
        follow,
        network,
        spread: if t.number() { l.spec.target_std } else { 0.0 },
        done: 0,
    };
    let mut out = Study {
        unbalanced: made_up && all.labelled(),
        by_date: l.held_out_by.clone(),
        ..Study::default()
    };
    curve(&mut parts, &learn, &test, ran, &mut out)?;
    splits(&mut parts, ran, &mut out)?;
    if network {
        passes(&mut parts, &learn, &test, ran, &mut out)?;
    }
    out.fits = parts.done;
    follow.progress(0, 1000, 1000, &[]);
    if out.curve.is_empty() && out.splits.is_empty() {
        return Err(Error::table(
            "none of the parts could be learned from; the examples may be too few or too alike",
        ));
    }
    Ok(Outcome {
        spec: t.spec(&l),
        report: Some(Report {
            kind: "study".into(),
            examples: test.len(),
            study: Some(out),
            ..Report::default()
        }),
        features: l.features,
        columns: l.columns,
        ..Outcome::default()
    })
}

/// Teaches growing shares of the examples and scores each on those kept
/// aside.
fn curve(
    parts: &mut Parts<'_>,
    learn: &Examples,
    test: &Examples,
    epochs: usize,
    out: &mut Study,
) -> Result<()> {
    for share in SHARES {
        let n = (learn.len() as f64 * share) as usize;
        let known = out.curve.last().is_some_and(|p| n <= p.rows);
        if share < 1.0 && (n < MIN_ROWS || known) {
            parts.done += 1;
            continue;
        }
        let few = learn.rows().iter().take(n).copied().collect();
        let part = learn.at(few, learn.batch());
        if let Some((test, learned)) = parts.fit(part, test.clone(), epochs, None)? {
            out.curve.push(StudyPoint {
                rows: n,
                test,
                learned,
            });
        }
    }
    Ok(())
}

/// Splits every example, in a fixed shuffled order, into parts, and keeps
/// each aside once.
fn splits(parts: &mut Parts<'_>, epochs: usize, out: &mut Study) -> Result<()> {
    let all = &parts.l.train;
    let mut every = all.rows().to_vec();
    every.extend(parts.l.test.iter().flat_map(|t| t.rows()));
    Rand::new(Pcg::new(7, 7)).shuffle(&mut every);
    for k in 0..FOLDS {
        let place = |k: usize| k * every.len() / FOLDS;
        let (before, rest) = every.split_at(place(k));
        let (own, after) = rest.split_at(place(k + 1) - place(k));
        let learn = all.at([before, after].concat(), all.batch());
        let test = all.at(own.to_vec(), all.batch());
        if let Some((score, _)) = parts.fit(learn, test, epochs, None)? {
            out.splits.push(score);
        }
    }
    Ok(())
}

/// Teaches a network for twice the passes and scores it after each.
fn passes(
    parts: &mut Parts<'_>,
    learn: &Examples,
    test: &Examples,
    ran: usize,
    out: &mut Study,
) -> Result<()> {
    let more = (2 * ran).max(ran + 2).min(MOST_PASSES.max(ran));
    let mut all = Vec::new();
    let (spread, follow) = (parts.spread, parts.follow);
    let mut each = |m: &dyn Module, pass: usize, learned: f64| {
        let test = judge(m, test, spread, follow)?.accuracy;
        all.push(StudyPass {
            pass,
            test,
            learned,
        });
        Ok(())
    };
    let fit = parts.fit(learn.clone(), test.clone(), more, Some(&mut each))?;
    if fit.is_some() {
        (out.passes, out.ran) = (all, ran);
    }
    Ok(())
}

/// These examples, or at most n of them picked evenly.
fn sample(e: &Examples, n: usize) -> Examples {
    let rows = e.rows();
    let some = if rows.len() <= n {
        rows.to_vec()
    } else {
        (0..n)
            .filter_map(|i| rows.get(i * rows.len() / n).copied())
            .collect()
    };
    e.at(some, e.batch())
}
