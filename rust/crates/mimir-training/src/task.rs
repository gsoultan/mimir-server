// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! One run of teaching, from what was uploaded to a model and its report.

use std::path::Path;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use mimir_arch::registry::output;
use mimir_arch::{starting, sureness, Architecture, How, Learner, Module, Spec, Tensors, Watch};
use mimir_data::schema::Column;
use mimir_runtime::Map;

use crate::error::{Error, Result};
use crate::group::Group;
use crate::load::{load, load_together, Loaded, Source};
use crate::report::Report;
use crate::settings::{DatasetKind, Epoch, Settings};
use crate::{cells, closely, either, elsewhere, learn, network, study};

/// The seed the examples are parted and shuffled by, the same for every
/// run, so two kinds of model are scored on the same rows.
pub const SEED: u64 = 42;

/// One run of teaching, described without the store, so a worker elsewhere
/// can do it too.
#[derive(Clone)]
pub struct Task<'a> {
    pub arch: &'a Architecture,
    pub source: &'a Source,
    pub settings: Settings,
    /// What earlier attempts finished, for a run carried on.
    pub history: Vec<Epoch>,
    /// Where the network is saved after every epoch, and carried on from.
    /// None for no checkpoints.
    pub checkpoints: Option<&'a Path>,
    /// A model to go on learning from.
    pub base: Option<&'a Base>,
    /// The file of the ready-made network a kind starts from (see
    /// [`starting::of`](mimir_arch::starting::of)), fetched and checked by
    /// whoever asks for the run; None for a kind that starts from nothing.
    pub ready: Option<&'a Path>,
    /// The workers that teach the run together, when it has more than one.
    /// They keep no checkpoints: a run that loses one starts again.
    pub group: Option<&'a dyn Group>,
}

/// A model to go on learning from. If the examples no longer fit it, as a
/// new column or answer appeared, the run starts fresh and says so (see
/// [`Outcome::fresh`]).
#[derive(Clone, Debug)]
pub struct Base {
    /// Its file, shared rather than copied: a language model's is big.
    pub weights: Map,
    /// What it answers and reads. Its weights only carry over when both
    /// still match, so an answer never silently changes meaning.
    pub labels: Vec<String>,
    pub features: Vec<String>,
    /// For a fine-tune of a language model, what the fine-tune it goes on
    /// from learned; the weights are then the language model's file.
    pub adapter: Vec<u8>,
}

/// Who follows a run: they are told how far it is, and may stop it.
pub trait Follow: Sync {
    /// This many epochs are done and, of the next, this many of its steps.
    /// history holds every epoch so far.
    fn progress(&self, _epoch: usize, _step: usize, _steps: usize, _history: &[Epoch]) {}
    /// Whether to stop. It is asked often.
    fn stopped(&self) -> bool {
        false
    }
    /// The most bytes the numbers of one step of a network may take, asked
    /// before each epoch, so that a run can go on in smaller pieces while
    /// memory is short: a batch too big for it is taken in parts that add
    /// up to the same step. None for no bound.
    fn room(&self) -> Option<usize> {
        None
    }
}

/// Nobody does.
pub struct Nobody;

impl Follow for Nobody {}

/// What a finished run made.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Outcome {
    /// The model, as the file that is stored. Empty for a study, and for a
    /// worker whose group handed its model to member 0.
    pub weights: Vec<u8>,
    pub history: Vec<Epoch>,
    pub spec: Spec,
    /// The numbers a table row becomes.
    pub features: Vec<String>,
    /// The input columns, for a table.
    pub columns: Vec<Column>,
    /// There was a model to go on from, but it didn't fit.
    pub fresh: bool,
    /// How the model did on the examples kept aside, in detail; None when
    /// it couldn't be scored.
    pub report: Option<Report>,
    /// How many graphics cards a worker taught it on at once; 0 here.
    pub devices: usize,
}

impl Outcome {
    /// The share the model got right of the examples kept aside, or of those it
    /// learned from when none were; None before its first pass.
    pub fn right(&self) -> Option<f64> {
        let kept = self.report.as_ref().and_then(|r| r.right);
        kept.or_else(|| Some(self.history.last()?.accuracy))
    }
}

/// Is told a model after each pass over the examples, with the number of
/// the pass from 1, so a study can score it then.
pub(crate) type Passed<'a> = Option<&'a mut dyn FnMut(&dyn Module, usize) -> Result<()>>;

/// Passes a learner's own progress on, at most once a second, as a part of
/// the run's one epoch.
pub(crate) struct Ticks<'a> {
    follow: &'a dyn Follow,
    last: Mutex<Option<Instant>>,
}

impl<'a> Ticks<'a> {
    pub(crate) fn new(follow: &'a dyn Follow) -> Ticks<'a> {
        Ticks {
            follow,
            last: Mutex::new(None),
        }
    }

    /// Whether a second has passed since this last said so.
    pub(crate) fn due(&self) -> bool {
        let mut last = self.last.lock().unwrap_or_else(PoisonError::into_inner);
        let due = last.is_none_or(|t| t.elapsed() > Duration::from_secs(1));
        if due {
            *last = Some(Instant::now());
        }
        due
    }
}

impl Watch for Ticks<'_> {
    fn progress(&self, done: usize, total: usize) {
        if self.due() {
            self.follow.progress(0, done, total, &[]);
        }
    }

    fn stopped(&self) -> bool {
        self.follow.stopped()
    }
}

/// Fails when whoever follows a run stopped it.
pub(crate) fn go_on(follow: &dyn Follow) -> Result<()> {
    if follow.stopped() {
        return Err(Error::Stopped);
    }
    Ok(())
}

pub(crate) fn millis(since: Instant) -> i64 {
    i64::try_from(since.elapsed().as_millis()).unwrap_or(i64::MAX)
}

impl Task<'_> {
    /// What the ready-made network that its kind starts from knows; None for a
    /// kind that starts from nothing.
    pub(crate) fn knows(&self) -> Result<Option<Tensors>> {
        let Some(known) = starting::of(&self.arch.name) else {
            return Ok(None);
        };
        let couldnt = |e: &dyn std::fmt::Display| {
            Error::Other(format!("couldn't start from {}: {e}", known.name))
        };
        let file = self.ready.ok_or_else(|| couldnt(&"its file isn't here"))?;
        let file = std::fs::read(file).map_err(|e| couldnt(&e))?;
        Ok(Some(starting::read(&file).map_err(|e| couldnt(&e))?))
    }

    /// The group, when more than one worker teaches the run.
    pub(crate) fn together(&self) -> Option<&dyn Group> {
        self.group.filter(|g| g.size() > 1)
    }

    /// The spec of the model it teaches: its kind's own, or that of the
    /// examples.
    pub(crate) fn spec(&self, l: &Loaded) -> Spec {
        resolve(self.arch, &l.spec)
    }

    pub(crate) fn number(&self) -> bool {
        self.arch.answers == output::NUMBER
    }
}

/// What a kind of model reads and answers: its own where that is built in, or
/// else what spec says.
pub(crate) fn resolve(a: &Architecture, spec: &Spec) -> Spec {
    if a.fixed() {
        return Spec {
            input_shape: a.input_shape.clone(),
            labels: a.labels.clone(),
            ..Spec::default()
        };
    }
    spec.clone()
}

/// Teaches a run to the end, or until whoever follows it stops it.
pub fn fit(t: &Task<'_>, follow: &dyn Follow) -> Result<Outcome> {
    let a = t.arch;
    if t.settings.study {
        return study::study(t, follow);
    }
    if a.teach {
        return elsewhere::file(t, follow);
    }
    if a.from_folders {
        return elsewhere::folders(t, follow);
    }
    if a.answers == output::WRITTEN {
        return elsewhere::written(t, follow);
    }
    if a.answers == output::BOXES || a.answers == output::OUTLINE {
        return elsewhere::boxes(t, follow);
    }
    let learner = Learner::of(&a.name);
    if a.learned && learner.is_none() {
        return Err(Error::Other(format!("{} can't be taught here yet", a.name)));
    }
    if let Some(How::Cells(by)) = learner.map(|l| &l.how) {
        return cells::learn(t, by, follow);
    }
    let ticks = Ticks::new(follow);
    let l = load_together(t.source, a, &t.settings, SEED, &ticks, t.together())?;
    let (mut out, network) = if either::has_rival(t, &l) {
        either::either(t, &l, follow)?
    } else {
        match learner {
            Some(learner) => (learn::evenly(t, learner, &l, follow)?, None),
            None => {
                let made = network::teach(t, &l, follow, None)?;
                let passes = kept_pass(&made, &t.settings);
                (made, Some(passes))
            }
        }
    };
    if let Some(r) = &mut out.report {
        (r.left, r.last_ticket) = (l.left, l.last_ticket());
        r.kept_by.clone_from(&l.held_out_by);
        if l.last_ticket() > 0 {
            r.kept_together.clone_from(&t.settings.keep_together);
        }
    }
    let piece = l.piece;
    if learns_all(t, &l) {
        // It reads the table once more: twice is more than it planned with.
        drop(l);
        out = learn_all(t, network, out, follow)?;
    }
    if piece > 0 && !out.weights.is_empty() {
        out.weights = closely::noted(&out.weights, piece)?;
    }
    Ok(out)
}

/// Teaches a kind's model on examples already loaded: its learner's, or a
/// network.
pub(crate) fn teach(
    t: &Task<'_>,
    l: &Loaded,
    follow: &dyn Follow,
    passed: Passed<'_>,
) -> Result<Outcome> {
    match Learner::of(&t.arch.name) {
        Some(learner) => learn::learn(t, learner, l, None, follow, passed),
        None => network::teach(t, l, follow, passed),
    }
}

/// Whether a run asked to learn once more from every row after it is
/// scored, and can: a table, with rows kept aside, on one machine.
fn learns_all(t: &Task<'_>, l: &Loaded) -> bool {
    t.settings.learn_all
        && t.source.kind == DatasetKind::Table
        && l.test.is_some()
        && t.together().is_none()
}

/// How many passes the model a network's run kept took: up to the one that did
/// best on the rows it held back, or else all.
fn kept_pass(made: &Outcome, s: &Settings) -> usize {
    // Only passes judged on rows held back leave the run's own share right.
    let chose = made.report.as_ref().is_some_and(|r| r.right.is_some());
    let best = either::best(&made.history).filter(|_| chose);
    best.map_or(s.epochs, |e| e.epoch)
}

/// Says a run may stop, but not how far it is.
pub(crate) struct Quiet<'a>(pub(crate) &'a dyn Follow);

impl Follow for Quiet<'_> {
    fn stopped(&self) -> bool {
        self.0.stopped()
    }

    fn room(&self) -> Option<usize> {
        self.0.room()
    }
}

/// Teaches t's model once more from every row, those kept aside for
/// scoring too, and returns scored with that model in place of its own.
/// The scores stay those on the rows kept aside: with none left over,
/// there is nothing new to score on. network is how many passes the model that
/// was scored took, when it is a network: this one takes as many, as nothing
/// is left that could tell it when to stop.
fn learn_all(
    t: &Task<'_>,
    network: Option<usize>,
    mut scored: Outcome,
    follow: &dyn Follow,
) -> Result<Outcome> {
    scored.weights = Vec::new();
    let mut all = Task {
        // The checkpoints are of the model that was scored.
        checkpoints: None,
        ..t.clone()
    };
    all.settings.hold_out = 0.0;
    let l = load(t.source, t.arch, &all.settings, SEED, &Ticks::new(follow))?;
    let quiet = Quiet(follow);
    // It is as sure of itself as the one that could be checked.
    let even = scored.report.as_ref().and_then(|r| r.sureness);
    let (made, learner) = if let Some(passes) = network {
        let mut net = if t.arch.rival {
            either::rival(&all)
        } else {
            all
        };
        net.settings.epochs = passes;
        let mut made = network::teach(&net, &l, &quiet, None)?;
        if let Some(by) = even {
            let mut file = Tensors::read(&made.weights)?;
            sureness::note(&mut file, by);
            made.weights = file.write()?;
        }
        (made, None)
    } else if let Some(learner) = Learner::of(&t.arch.name) {
        let made = learn::learn(&all, learner, &l, even, &quiet, None)?;
        (made, Some(learner))
    } else {
        (network::teach(&all, &l, &quiet, None)?, None)
    };
    let report = scored.report.map(|r| {
        let (taught_rows, held_back) = rows_taught(&l, learner);
        Report {
            learned_all: true,
            left: l.left,
            taught_rows,
            held_back,
            ..r
        }
    });
    Ok(Outcome {
        report,
        history: scored.history,
        ..made
    })
}

/// How many real rows l's examples to learn from are, and how many of them
/// a learner keeps back to know when to stop.
pub(crate) fn rows_taught(l: &Loaded, learner: Option<&Learner>) -> (usize, usize) {
    let kept = learner.map_or(0, |k| k.held_back(l.train.len()));
    (l.train.len() - l.train.made(), kept)
}
