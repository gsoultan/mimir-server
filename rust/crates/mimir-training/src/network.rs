// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Teaching a neural network, a batch at a time.

use std::fs::{self, File};
use std::io::{BufWriter, ErrorKind, IntoInnerError};
use std::ops::ControlFlow;
use std::path::Path;

use ferrostat::data::{Batch, Dataset, Targets};
use ferrostat::nn::optim::{schedule, Optimizer};
use ferrostat::nn::Module as _;
use ferrostat::random::Rng;
use ferrostat::tensor::{Tape, Var};
use ferrostat::train::{cross_entropy, Trainer};
use mimir_arch::kinds::network::{self, Net};
use mimir_arch::layers::{self, Layer};
use mimir_arch::registry::{input, output};
use mimir_arch::starting::{self, Starting};
use mimir_arch::{sureness, Architecture, Learner, Spec, Tensors};

use crate::either;
use crate::error::{Error, Result};
use crate::examples::{fnv1a, Examples, Pass};
use crate::group::{Group, SYNC_STEPS};
use crate::load::Loaded;
use crate::room::{beside, Limit};
use crate::score::{judge, score, score_taught, sure, Judged, Sums};
use crate::settings::{DatasetKind, Epoch, Settings};
use crate::task::{go_on, rows_taught, Base, Follow, Nobody, Outcome, Passed, Task, Ticks, SEED};

/// How many epochs a table's network goes on without doing better on the
/// rows held back before it stops.
pub const STOP_AFTER: usize = 8;

/// The most examples a table's network learns from once more, those held back
/// to choose by included. A few hundred rows are missed if they stay out, above
/// all the latest of a table with dates; in a large table the rest say the same.
pub(crate) const LEARNS_AGAIN: usize = 20_000;

/// Up to this many photos or sounds to learn from, the network goes over them
/// all a little longer once those held back have chosen. Of more of them only a
/// tenth is held back.
const SEES_AGAIN: usize = 500;

/// A network tells examples held back apart when its loss on them is below this
/// share of that of guessing by how common each answer is.
const TELLS: f64 = 0.9;

/// A table's network halves its learning rate each time the rows held
/// back go this many epochs without doing better. The cosine schedule
/// over all epochs still caps it, so a run that never stalls ends on a low
/// rate as before; alone, the cosine can't know when an early stop comes,
/// and would stop with the rate still high.
pub const PLATEAU_AFTER: usize = 3;

/// From how many batches the averages of a network's batch norms are
/// worked out again after every epoch. Those kept while it learns trail
/// weights that are still moving, most after the few steps a small dataset
/// makes, so a photo or sound network could answer every question alike.
const PRECISE_BATCHES: usize = 50;

/// Weights that take less than this, in bytes, aren't made smaller.
const SMALL: usize = 1 << 20;

/// The share of the examples that may come out wrong, when they came out right
/// before, for a network to be kept in 8 bits.
const FEWER: f64 = 0.005;

/// How much its loss may grow for that: by this share of it, and this much.
const SURE: (f64, f64) = (0.02, 0.002);

/// How much AdamW pulls weights towards 0.
const WEIGHT_DECAY: f64 = 0.01;

/// The file beside a run's checkpoint with the weights of its best epoch,
/// and the note in it that says which that was.
const BEST_FILE: &str = "best.mim";
const EPOCH_NOTE: &str = "mimir.epoch";
/// The file ferrostat's trainer keeps its checkpoint in.
const CHECKPOINT_FILE: &str = "checkpoint.fst";
/// The file beside them that says what they learned from.
const LESSON_FILE: &str = "learns-from";

/// Teaches a network on examples already loaded.
///
/// The epoch that did best on some examples held back from those it learns
/// from is the one kept: on a small table later epochs can learn the rows by
/// heart and grow surer of wrong answers. On a tie the later epoch is kept. A
/// run in a group, one being studied, or one with too few examples to hold any
/// back keeps its last. Of a small set none go unused: a table's network then
/// learns once more, for as many epochs, from the examples held back too, and
/// one of photos or sounds goes on with them for a while.
///
/// The examples kept aside for scoring choose nothing, so the score is the one
/// to expect of examples nobody has seen.
pub(crate) fn teach(
    t: &Task<'_>,
    l: &Loaded,
    follow: &dyn Follow,
    mut passed: Passed<'_>,
) -> Result<Outcome> {
    let group = t.together();
    // Member 0 scores the model and says how it goes.
    let lead = group.is_none_or(|g| g.rank() == 0);
    let shown: &dyn Follow = if lead { follow } else { &Nobody };
    let test = l.test.as_ref().filter(|_| lead);
    let mut spec = t.spec(l);
    if t.arch.designable || t.arch.rival {
        spec.layers = layers::parse(&t.settings.layers)?;
        if spec.layers.is_empty() {
            spec.layers = usual_layers(t.base);
        }
    }
    let chooses = test.is_some() && group.is_none() && passed.is_none();
    let parts = chooses.then(|| l.train.hold_back()).flatten();
    let (train, held) = match &parts {
        Some((train, held)) => (train, Some(held)),
        None => (&l.train, None),
    };
    let limit = match beside(&t.settings, t.source.file.len()) {
        Some(room) => {
            let (batch, held) = (l.train.batch(), l.train.bytes());
            Some(Limit::of(t.arch, &spec, batch, room, held)?)
        }
        None => None,
    };
    let mut run = Run::start(t, l, train, &spec, limit, (follow, shown))?;
    let fresh = run.fresh;
    let steady = held.is_some();
    let mut course = (steady && t.source.kind == DatasetKind::Table)
        .then(|| Course::of(t.settings.learning_rate, &run.history));
    run.say(run.history.len());
    while !course.is_some_and(|c| c.since >= STOP_AFTER) {
        let Some(mut e) = run.epoch(course.map(|c| c.rate))? else {
            break;
        };
        if let Some(set) = held.or(test) {
            let j = run.judge(set)?;
            (e.val_loss, e.accuracy, e.mae) = (j.loss, j.accuracy, j.mae);
        }
        run.keep(e, steady)?;
        if let Some(c) = &mut course {
            c.add(e.val_loss);
        }
        run.say(e.epoch);
        if let Some(passed) = &mut passed {
            let now = run.net.save(&run.tape)?;
            passed(&*network::build(t.arch, &spec, &now)?, e.epoch)?;
        }
        if e.epoch >= t.settings.epochs {
            break;
        }
    }
    if lead && test.is_none() && !run.history.is_empty() {
        // Nothing was held out, so score on what it learned from; better
        // than no number at all, and the page says so.
        let j = run.judge(&l.train)?;
        if let Some(last) = run.history.last_mut() {
            (last.accuracy, last.mae) = (j.accuracy, j.mae);
        }
        run.say(t.settings.epochs);
    }
    let (mut made, history) = run.finish()?;
    // The rows held back also say how sure it may be.
    let even = match held {
        Some(held) => sure(
            &*network::build(t.arch, &spec, &made)?,
            t.arch,
            held,
            follow,
        )?,
        None => None,
    };
    // Once they have chosen, it learns from them too.
    let again = steady && small(t, l) && tells(t, l, &history, spec.labels.len());
    if again {
        made = match t.source.kind {
            DatasetKind::Table => {
                drop(made);
                same_again(t, l, &spec, limit, passes_kept(&history), follow)?
            }
            _ => on_with_all(t, l, &spec, limit, made, follow)?,
        };
    }
    if let Some(by) = even {
        sureness::note(&mut made, by);
    }
    network::note_design(&mut made, &spec.layers);
    let real = l.train.real_only();
    if lead {
        made = smaller(t, &spec, made, held.unwrap_or(&real), follow)?;
    }
    let weights = made
        .write()
        .map_err(|e| Error::from(e).during("couldn't save the model"))?;
    let report = if lead {
        // A report that can't be made leaves the run without one; the
        // model is still good.
        let model = mimir_arch::module::build(t.arch, &spec, &made)?;
        let set = test.unwrap_or(&real);
        let report = score(&*model, set, t.arch, &spec.labels, follow);
        go_on(follow)?;
        report.ok().map(|mut r| {
            r.on_training = test.is_none();
            (r.made, r.copies) = (l.made, l.train.copies());
            (r.taught_rows, _) = rows_taught(l, None);
            r.sureness = even;
            r.held_back = held.filter(|_| !again).map_or(0, Examples::len);
            if steady {
                let spread = if t.number() { spec.target_std } else { 0.0 };
                r.right = judge(&*model, set, spread, follow).ok().map(|j| j.accuracy);
            }
            if !r.curves.is_empty() {
                r.learned = l.train.label_counts(spec.labels.len());
            }
            score_taught(&mut r, &*model, &real, t.arch, &spec.labels, follow);
            r.size_bytes = i64::try_from(weights.len()).unwrap_or(i64::MAX);
            r
        })
    } else {
        None
    };
    go_on(follow)?;
    Ok(Outcome {
        weights,
        history,
        spec,
        features: l.features.clone(),
        columns: l.columns.clone(),
        fresh,
        report,
        devices: 0,
    })
}

/// The weights made in 8 bits (see [`Tensors::in_eight_bits`]), a quarter of
/// their size, when they answer as well so. That is when of these examples no
/// more than half a point fewer come out right, or one, and it is as sure of the
/// right answers as it was. Weights that are small anyway stay as they are.
///
/// A ready-made network taught to tell photos apart takes 45 MB as it is and 11
/// in 8 bits. It is then sooner on someone's phone, and each version of a model
/// takes less room here.
fn smaller(
    t: &Task<'_>,
    spec: &Spec,
    made: Tensors,
    examples: &Examples,
    follow: &dyn Follow,
) -> Result<Tensors> {
    if made.bytes() < SMALL {
        return Ok(made);
    }
    let small = made.in_eight_bits();
    let spread = if t.number() { spec.target_std } else { 0.0 };
    let judged = |made: &Tensors| {
        let model = network::build(t.arch, spec, made)?;
        judge(&*model, examples, spread, follow)
    };
    let (was, now) = (judged(&made)?, judged(&small)?);
    let all = examples.len() as f64;
    let as_many = (was.accuracy - now.accuracy) * all <= (all * FEWER).max(1.0) + 1e-6;
    let as_sure = now.loss <= was.loss * SURE.0 + SURE.1;
    Ok(if as_many && as_sure { small } else { made })
}

/// Whether runs of kind a on photos or sounds can learn the rarer answers as
/// well as the common ones (see [`Settings::balance`]): the networks that pick
/// one of a few.
pub fn counts_rarer(a: &Architecture) -> bool {
    let media = [input::IMAGE, input::SOUND, input::PHOTO_TABLE].contains(&a.input.as_str());
    let taught = a.trainable && !a.teach && !a.from_folders && Learner::of(&a.name).is_none();
    media && taught && a.answers == output::CLASS
}

/// How much each of n labels counts when a run is to learn the rarer ones as
/// well as the common ones (see [`Settings::balance`]). Empty when they count
/// alike, as those of a table do: that gets made-up rows instead.
///
/// Of 290 satellite photos of rivers and 15 of highways, a ready-made network
/// taught without this took 1 highway in 100 for one, and with it 53; of the
/// rivers it knew 100 and 90 in 100. Weights by the square root of how many
/// there are, which are milder, changed next to nothing.
fn weights(t: &Task<'_>, l: &Loaded, n: usize) -> Vec<f32> {
    if !t.settings.balance || t.source.kind == DatasetKind::Table {
        return Vec::new();
    }
    weights_of(&l.train.label_counts(n))
}

/// How much each label counts that has so many examples: the fewer these are,
/// the more each of them, so that all the labels count the same together. An
/// example counts 1 on average.
fn weights_of(counts: &[i64]) -> Vec<f32> {
    let labels = counts.iter().filter(|&&n| n > 0).count().max(1);
    let each = counts.iter().sum::<i64>() as f64 / labels as f64;
    let weight = |&n: &i64| if n > 0 { (each / n as f64) as f32 } else { 0.0 };
    counts.iter().map(weight).collect()
}

/// Whether a run has so few examples that those held back of it are missed, and
/// is over quickly enough to learn from them too.
fn small(t: &Task<'_>, l: &Loaded) -> bool {
    let most = match t.source.kind {
        DatasetKind::Table => LEARNS_AGAIN,
        _ => SEES_AGAIN,
    };
    l.train.len() <= most
}

/// Whether a run's network tells the examples held back apart. A photo or sound
/// network that doesn't has found nothing that holds for others: going on, it
/// would learn the rest by heart and be sure of wrong answers.
fn tells(t: &Task<'_>, l: &Loaded, history: &[Epoch], labels: usize) -> bool {
    if t.source.kind == DatasetKind::Table {
        return true; // it starts over, for as many epochs as did best
    }
    let counts = l.train.label_counts(labels);
    let all = counts.iter().sum::<i64>().max(1) as f64;
    let weights = weights(t, l, labels);
    let weight = |c: usize| weights.get(c).map_or(1.0, |&w| f64::from(w));
    let shares = counts.iter().enumerate();
    let shares = shares
        .map(|(c, &n)| weight(c) * n as f64 / all)
        .filter(|&p| p > 0.0);
    let guess: f64 = shares.map(|p| -p * p.ln()).sum();
    either::best(history).is_some_and(|e| e.val_loss < TELLS * guess)
}

/// The epochs of a run that kept its best up to that one.
fn passes_kept(history: &[Epoch]) -> &[Epoch] {
    let kept = either::best(history).map_or(0, |e| e.epoch);
    let end = history.iter().take_while(|e| e.epoch <= kept).count();
    history.get(..end).unwrap_or_default()
}

/// Teaches a network from the start on all of l's examples to learn from, in
/// as many epochs as these and at the rates those went at, and gives its
/// weights. Nothing is left to tell it when to stop, but these do.
fn same_again(
    t: &Task<'_>,
    l: &Loaded,
    spec: &Spec,
    limit: Option<Limit>,
    passes: &[Epoch],
    follow: &dyn Follow,
) -> Result<Tensors> {
    let t = &Task {
        checkpoints: None,
        ..t.clone()
    };
    let mut run = Run::start(t, l, &l.train, spec, limit, (follow, &Nobody))?;
    for taken in 0..passes.len() {
        let before = passes.get(..taken).unwrap_or_default();
        let rate = (t.source.kind == DatasetKind::Table)
            .then(|| Course::of(t.settings.learning_rate, before).rate);
        let Some(e) = run.epoch(rate)? else {
            break;
        };
        run.keep(e, false)?;
    }
    Ok(run.finish()?.0)
}

/// Goes on teaching the network with these weights, now from all of l's
/// examples to learn from, and gives its weights then: for three epochs to every
/// ten, from half the rate down.
///
/// Taught with 100 photos of stripes it then told 86% of new ones, and 81%
/// without this; with 200 photos 91% and 89%. Once more from the start, as a
/// table's network learns from them, did worse: one in six found nothing the
/// second time, where the first had.
fn on_with_all(
    t: &Task<'_>,
    l: &Loaded,
    spec: &Spec,
    limit: Option<Limit>,
    from: Tensors,
    follow: &dyn Follow,
) -> Result<Tensors> {
    let s = &t.settings;
    let t = &Task {
        checkpoints: None,
        base: None,
        settings: Settings {
            epochs: (s.epochs * 3).div_ceil(10),
            learning_rate: s.learning_rate / 2.0,
            ..s.clone()
        },
        ..t.clone()
    };
    let mut run = Run::start(t, l, &l.train, spec, limit, (follow, &Nobody))?;
    run.net.load(&mut run.tape, &from)?;
    drop(from);
    while run.history.len() < t.settings.epochs {
        let Some(e) = run.epoch(None)? else {
            break;
        };
        run.keep(e, false)?;
    }
    Ok(run.finish()?.0)
}

/// The hidden layers of a table's network nobody designed: those of the
/// model it goes on from, so its weights still fit, and otherwise the
/// usual ones. A model from before those has none noted, and keeps none.
fn usual_layers(base: Option<&Base>) -> Vec<Layer> {
    let of_base = |b: &Base| {
        let t = Tensors::read(b.weights.bytes()).ok()?;
        let noted = t.notes.get(mimir_arch::tensors::LAYERS);
        layers::parse(noted.map_or("", String::as_str)).ok()
    };
    base.filter(|b| !b.weights.is_empty())
        .and_then(of_base)
        .unwrap_or_else(|| layers::DEFAULT.to_vec())
}

/// How a table's network does on the rows held back, epoch by epoch.
#[derive(Clone, Copy, Debug)]
struct Course {
    rate: f64,
    /// The lowest loss, and for how many epochs it wasn't matched.
    kept: Option<f64>,
    stalled: usize,
    /// The same, for epochs that were no better than it.
    best: Option<f64>,
    since: usize,
}

impl Course {
    /// Where a run with this history is.
    fn of(rate: f64, history: &[Epoch]) -> Course {
        let mut c = Course {
            rate,
            kept: None,
            stalled: 0,
            best: None,
            since: 0,
        };
        history.iter().for_each(|e| c.add(e.val_loss));
        c
    }

    fn add(&mut self, loss: f64) {
        if !loss.is_nan() && self.kept.is_none_or(|b| loss <= b) {
            (self.kept, self.stalled) = (Some(loss), 0);
        } else {
            self.stalled += 1;
            if self.stalled.is_multiple_of(PLATEAU_AFTER) {
                self.rate /= 2.0;
            }
        }
        if self.best.is_none_or(|b| b.is_nan() || loss < b) {
            (self.best, self.since) = (Some(loss), 0);
        } else {
            self.since += 1;
        }
    }
}

/// The weights of the epoch that did best on the rows held back so far.
struct Best {
    loss: f64,
    weights: Tensors,
}

/// A network being taught.
struct Run<'a> {
    t: &'a Task<'a>,
    train: &'a Examples,
    /// The spread of a number model's answers, which its loss is measured
    /// in; 0 for labels.
    spread: f32,
    /// How much each label counts (see [`weights`]); empty when alike.
    weights: Vec<f32>,
    group: Option<&'a dyn Group>,
    checkpoints: Option<&'a Path>,
    /// What its steps may take, where there is a limit.
    limit: Option<Limit>,
    /// Who may stop the run, and who is told how far it is.
    follow: &'a dyn Follow,
    shown: &'a dyn Follow,
    ticks: Ticks<'a>,
    /// This member's steps in an epoch.
    steps: usize,
    tape: Tape<f32>,
    net: Net,
    opt: Optimizer<f32>,
    history: Vec<Epoch>,
    best: Option<Best>,
    fresh: bool,
}

impl<'a> Run<'a> {
    /// Lays the network out and gives it the weights it goes on from: a
    /// checkpoint's, or a base model's. Its column averages come with it,
    /// so the inputs it already understands keep meaning the same.
    fn start(
        t: &'a Task<'a>,
        l: &'a Loaded,
        train: &'a Examples,
        spec: &Spec,
        limit: Option<Limit>,
        (follow, shown): (&'a dyn Follow, &'a dyn Follow),
    ) -> Result<Run<'a>> {
        let (tape, net, fresh) = lay(t, spec, &l.features)?;
        let group = t.together();
        let mut run = Run {
            t,
            train,
            spread: if t.number() { spec.target_std } else { 0.0 },
            weights: weights(t, l, spec.labels.len()),
            group,
            checkpoints: t.checkpoints.filter(|_| group.is_none()),
            limit,
            follow,
            shown,
            ticks: Ticks::new(shown),
            steps: train.batches().div_ceil(group.map_or(1, Group::size)),
            tape,
            net,
            opt: Optimizer::adamw(t.settings.learning_rate).weight_decay(WEIGHT_DECAY),
            history: Vec::new(),
            best: None,
            fresh,
        };
        if let Some(g) = group {
            // Every member starts from member 0's weights.
            average(&mut run.tape, g, if g.rank() == 0 { 1.0 } else { 0.0 })?;
        }
        if let Some(dir) = run.checkpoints {
            only_of(dir, t, train.len())?;
            run.restore(dir);
        }
        Ok(run)
    }

    /// Goes back to where the checkpoint in dir left off. One that can't
    /// be read, or is of another network, is thrown away.
    fn restore(&mut self, dir: &Path) {
        let loss = loss_of(self.t.number(), self.spread, &self.weights);
        let read = Trainer::new(loss).epochs(0).checkpoint(dir).fit(
            &mut self.net,
            &mut self.tape,
            &mut self.opt,
            &mut Part::whole(self.train, 0),
        );
        if read.is_err() {
            // Nothing to do when it can't be removed: the next epoch says
            // why it can't be saved.
            let _ = fs::remove_file(dir.join(CHECKPOINT_FILE));
        }
        if self.opt.steps() == 0 {
            return;
        }
        self.history.clone_from(&self.t.history);
        let best = fs::read(dir.join(BEST_FILE)).ok();
        self.best = best.and_then(|b| {
            let mut weights = Tensors::read(&b).ok()?;
            let epoch = weights.notes.remove(EPOCH_NOTE)?.parse::<usize>().ok()?;
            let e = self.history.iter().find(|e| e.epoch == epoch)?;
            let loss = e.val_loss;
            Some(Best { loss, weights })
        });
    }

    /// Says this many epochs are done.
    fn say(&self, epochs: usize) {
        self.shown.progress(epochs, 0, self.steps, &self.history);
    }

    /// Teaches one epoch and says how it went; None once there are none
    /// left. rate caps the learning rate.
    fn epoch(&mut self, rate: Option<f64>) -> Result<Option<Epoch>> {
        let Some(group) = self.group else {
            let mut part = Part::whole(self.train, self.uncounted());
            return self.part(&mut part, 0, rate);
        };
        let done = self.history.last().map_or(0, |e| e.epoch);
        let mut pass = self.train.pass().share(group.rank(), group.size());
        pass.start(done as u64)?;
        let mut whole = Epoch {
            epoch: done + 1,
            ..Epoch::default()
        };
        let mut taken = 0;
        while taken < self.steps {
            let left = SYNC_STEPS.min(self.steps - taken);
            let mut part = Part::Of(&mut pass, left);
            let Some(e) = self.part(&mut part, taken, rate)? else {
                return Ok(None);
            };
            average(&mut self.tape, group, 1.0)?;
            taken += left;
            whole.loss += e.loss * left as f64 / self.steps as f64;
            whole.millis += e.millis;
        }
        Ok(Some(whole))
    }

    /// How many epochs were taken that ferrostat's trainer doesn't know of:
    /// without a checkpoint it counts from 0 each time.
    fn uncounted(&self) -> usize {
        match self.checkpoints {
            Some(_) => 0,
            None => self.history.last().map_or(0, |e| e.epoch),
        }
    }

    /// Teaches part of an epoch, of which this many steps were taken.
    fn part(
        &mut self,
        part: &mut Part<'_, '_>,
        taken: usize,
        rate: Option<f64>,
    ) -> Result<Option<Epoch>> {
        let s = &self.t.settings;
        let done = self.uncounted();
        let (follow, shown, steps) = (self.follow, self.shown, self.steps);
        let (ticks, history) = (&self.ticks, &self.history);
        let mut trainer = Trainer::new(loss_of(self.t.number(), self.spread, &self.weights))
            .epochs(s.epochs.saturating_sub(done))
            .schedule(move |epoch| {
                let (lr, epoch) = (s.learning_rate, done + epoch);
                let cosine = schedule::cosine(lr, lr / 20.0, s.epochs, epoch);
                rate.map_or(cosine, |r| r.min(cosine))
            })
            .on_step(move |step| {
                if follow.stopped() {
                    return Ok(ControlFlow::Break(()));
                }
                if ticks.due() {
                    let epoch = done + step.epoch - 1;
                    shown.progress(epoch, taken + step.index + 1, steps, history);
                }
                Ok(ControlFlow::Continue(()))
            })
            .on_epoch(|_| Ok(ControlFlow::Break(())));
        if self.group.is_none() {
            trainer = trainer.precise_batch_norm(PRECISE_BATCHES);
        }
        if let Some(dir) = self.checkpoints {
            trainer = trainer.checkpoint(dir);
        }
        if let Some(limit) = &self.limit {
            // Less than a whole batch at a time where that wouldn't fit.
            let (part, bytes) = limit.part(self.train.batch(), follow.room());
            if part < self.train.batch() {
                trainer = trainer.micro_batch(part);
            }
            trainer = trainer.memory_budget(bytes);
        } else if let Some(bytes) = follow.room() {
            trainer = trainer.memory_budget(bytes);
        }
        let got = trainer.fit(&mut self.net, &mut self.tape, &mut self.opt, part)?;
        go_on(follow)?;
        Ok(got.first().map(|e| Epoch {
            epoch: done + e.epoch,
            loss: e.loss,
            millis: i64::try_from(e.duration.as_millis()).unwrap_or(i64::MAX),
            ..Epoch::default()
        }))
    }

    /// Puts an epoch in the history, in place of one a checkpoint made it
    /// take again, and keeps its weights when it did best.
    fn keep(&mut self, e: Epoch, best: bool) -> Result<()> {
        self.history.retain(|h| h.epoch < e.epoch);
        self.history.push(e);
        let better = self.best.as_ref().is_none_or(|b| e.val_loss <= b.loss);
        if !best || e.val_loss.is_nan() || !better {
            return Ok(());
        }
        // Never two of them at a time: they can be as large as all else.
        self.best = None;
        let mut weights = self.net.save(&self.tape)?;
        if let Some(dir) = self.checkpoints {
            write_best(dir, &mut weights, e.epoch)?;
        }
        self.best = Some(Best {
            loss: e.val_loss,
            weights,
        });
        Ok(())
    }

    /// Asks the network about examples and judges its answers.
    fn judge(&mut self, set: &Examples) -> Result<Judged> {
        self.net.set_training(false);
        let judged = self.answers(set);
        self.net.set_training(true);
        self.tape.reset();
        self.tape.set_memory_budget(None);
        judged
    }

    fn answers(&mut self, set: &Examples) -> Result<Judged> {
        let mut sums = Sums::new(self.spread, &self.weights);
        // In the same batches after every epoch, so that only what the
        // network learned tells two epochs apart.
        set.set_epoch(0);
        // Questions mostly take less than half of what lessons do: what a step made
        // on the way is let go of at once, and there are no gradients.
        let mut some = usize::MAX;
        if let Some(limit) = &self.limit {
            let (part, bytes) = limit.part(set.batch(), self.follow.room());
            some = (2 * part).max(1);
            self.tape.set_memory_budget(Some(bytes));
        }
        let mut pass = set.pass();
        while let Some(b) = pass.batch()? {
            let mut from = 0;
            while from < b.len() {
                go_on(self.follow)?;
                let to = b.len().min(from.saturating_add(some));
                let part = b.rows(from..to)?;
                match self.net.answer(&mut self.tape, part.x) {
                    Ok(y) => {
                        sums.add(self.tape.value(y)?.data(), part.y);
                        from = to;
                    }
                    // Of a wide table most is the rows' own numbers, and as many
                    // of those are asked about as are learned from.
                    Err(mimir_arch::Error::Memory) if to - from > 1 => some = (to - from) / 2,
                    Err(e) => return Err(e.into()),
                }
            }
        }
        Ok(sums.judged())
    }

    /// The weights to hand over, those of the best epoch where one was
    /// kept, and how every epoch went, so the chart shows where the
    /// network began to learn by heart.
    fn finish(self) -> Result<(Tensors, Vec<Epoch>)> {
        let weights = match self.best {
            Some(b) => b.weights,
            None => self.net.save(&self.tape)?,
        };
        Ok((weights, self.history))
    }
}

/// Lays out t's network, with its base model's weights where they fit. It
/// also says whether there were some that didn't.
fn lay(t: &Task<'_>, spec: &Spec, features: &[String]) -> Result<(Tape<f32>, Net, bool)> {
    let new = || -> Result<(Tape<f32>, Net)> {
        let mut tape = Tape::new();
        let mut rng = Rng::seed_from_u64(SEED);
        let net = match starting::of(&t.arch.name) {
            None => Net::fresh(&mut tape, t.arch, spec, &mut rng)?,
            Some(known) => ready_made(t, spec, known, &mut tape, &mut rng)?,
        };
        Ok((tape, net))
    };
    let (mut tape, mut net) = new()?;
    let Some(base) = t.base.filter(|b| !b.weights.is_empty()) else {
        return Ok((tape, net, false));
    };
    if base.labels == spec.labels && base.features == features {
        let read = Tensors::read(base.weights.bytes()).and_then(|w| net.load(&mut tape, &w));
        if read.is_ok() {
            return Ok((tape, net, false));
        }
        // It may have taken some of them.
        (tape, net) = new()?;
    }
    Ok((tape, net, true))
}

/// Lays out t's network with what a ready-made one knows, and a last layer
/// that knows nothing yet.
fn ready_made(
    t: &Task<'_>,
    spec: &Spec,
    known: &Starting,
    tape: &mut Tape<f32>,
    rng: &mut Rng,
) -> Result<Net> {
    let couldnt = |e: &dyn std::fmt::Display| {
        Error::Other(format!("couldn't start from {}: {e}", known.name))
    };
    let file = t.ready.ok_or_else(|| couldnt(&"its file isn't here"))?;
    let file = fs::read(file).map_err(|e| couldnt(&e))?;
    let base = network::Base {
        weights: &starting::read(&file).map_err(|e| couldnt(&e))?,
        labels: &[],
        features: &[],
    };
    match Net::starting(tape, t.arch, spec, &[], Some(base), rng)? {
        (net, true) => Ok(net),
        (_, false) => Err(couldnt(&"its file is of another network")),
    }
}

/// Throws away what is kept in dir of a run that learned from other examples
/// than t's, or went on from a model where t doesn't. A run may be carried on
/// after a benchmark was made, whose rows it then mustn't know, or after its
/// dataset changed, or where more of its examples are held back now.
fn only_of(dir: &Path, t: &Task<'_>, examples: usize) -> Result<()> {
    let (src, goes_on) = (t.source, t.base.is_some());
    let what = [src.kind as i32, i32::from(goes_on)].map(i32::to_le_bytes);
    let what = what.iter().flatten().chain(src.target.as_bytes());
    let examples = (examples as u64).to_le_bytes();
    let what = what.chain(&[0]).chain(&src.file).chain(&examples).copied();
    let lesson = format!("{:016x}", fnv1a(what));
    let note = dir.join(LESSON_FILE);
    if fs::read(&note).is_ok_and(|was| was == lesson.as_bytes()) {
        return Ok(());
    }
    for old in [CHECKPOINT_FILE, BEST_FILE] {
        match fs::remove_file(dir.join(old)) {
            Err(e) if e.kind() != ErrorKind::NotFound => return Err(e.into()),
            _ => {}
        }
    }
    fs::create_dir_all(dir)?;
    Ok(fs::write(note, lesson)?)
}

/// Replaces a file whole, so a crash leaves the old one or the new one.
fn write_best(dir: &Path, weights: &mut Tensors, epoch: usize) -> Result<()> {
    let new = dir.join(".best.new");
    let mut file = BufWriter::new(File::create(&new)?);
    weights
        .notes
        .insert(EPOCH_NOTE.to_owned(), epoch.to_string());
    let written = weights.write_to(&mut file);
    weights.notes.remove(EPOCH_NOTE);
    written?;
    file.into_inner().map_err(IntoInnerError::into_error)?;
    Ok(fs::rename(&new, dir.join(BEST_FILE))?)
}

/// What a network learns to lower: how surprised it is by the right
/// labels, or for numbers the squared miss, measured in the answers'
/// spread so prices and counts learn alike.
pub(crate) fn loss_of(
    number: bool,
    spread: f32,
    weights: &[f32],
) -> impl Fn(&mut Tape<f32>, Var, Targets<'_>) -> ferrostat::Result<Var> + Sync + use<> {
    let scale = 1.0 / spread.max(1e-6);
    let weights = weights.to_vec();
    move |tape, out, y| {
        if !number && weights.is_empty() {
            return cross_entropy(tape, out, y);
        }
        if !number {
            let real = y.classes()?;
            let chances = tape.log_softmax(out, 1)?;
            let of = weights.len();
            let counts = tape.input_fn(&[real.len(), of], |i| {
                let (row, label) = (i / of, i % of);
                let right = real.get(row) == Some(&label);
                weights.get(label).copied().filter(|_| right).unwrap_or(0.0)
            })?;
            let each = tape.mul(chances, counts)?;
            let sum = tape.sum_all(each)?;
            return tape.scale(sum, -1.0 / real.len().max(1) as f32);
        }
        let shape = tape.value(out)?.shape();
        let real = tape.input_slice(shape.dims(), y.values()?)?;
        let miss = tape.sub(out, real)?;
        let miss = tape.scale(miss, scale)?;
        let squared = tape.square(miss)?;
        tape.mean_all(squared)
    }
}

/// Some steps of an epoch, as ferrostat's trainer asks for them.
enum Part<'a, 'b> {
    /// All of them, in the order of the trainer's epoch and so many more.
    Whole(Pass<'a>, usize),
    /// The next few of a pass.
    Of(&'b mut Pass<'a>, usize),
}

impl<'a> Part<'a, '_> {
    fn whole(set: &'a Examples, done: usize) -> Self {
        Part::Whole(set.pass(), done)
    }
}

impl Dataset for Part<'_, '_> {
    fn start(&mut self, epoch: u64) -> ferrostat::Result<()> {
        match self {
            Part::Whole(pass, done) => pass.start(epoch.saturating_add(*done as u64)),
            Part::Of(..) => Ok(()),
        }
    }

    fn next(&mut self) -> ferrostat::Result<Option<Batch<'_>>> {
        match self {
            Part::Whole(pass, _) => pass.next(),
            Part::Of(_, 0) => Ok(None),
            Part::Of(pass, left) => {
                *left -= 1;
                pass.next()
            }
        }
    }
}

/// Replaces the network's weights with the group's mean of them, each
/// member's weighing w.
fn average(tape: &mut Tape<f32>, g: &dyn Group, w: f64) -> Result<()> {
    let params: Vec<Var> = tape.params().collect();
    let mut flat = Vec::new();
    for &p in &params {
        flat.extend_from_slice(tape.value(p)?.data());
    }
    let mean = g.mean(&flat, w)?;
    if mean.len() != flat.len() {
        return Err(Error::Other(format!(
            "training: the group sent back {} weights for {}",
            mean.len(),
            flat.len()
        )));
    }
    let mut rest = mean.as_slice();
    for p in params {
        let (to, _) = tape.param_mut(p)?;
        if let Some((own, more)) = rest.split_at_checked(to.len()) {
            to.copy_from_slice(own);
            rest = more;
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "../../mimir-arch/tests/common/resnet.rs"]
mod resnet;

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use image::codecs::png::PngEncoder;
    use image::{ImageEncoder, Rgb, RgbImage};

    use super::*;
    use crate::load::Source;
    use crate::settings::PHOTO_DEFAULTS;
    use crate::task::fit;

    /// So many photos of two colours, in a folder each, or where they say
    /// nothing in either.
    fn colours(n: u8, say: bool) -> Source {
        photos((0..n).map(|i| {
            let red = i % 2 == 0;
            let folder = if red { "red" } else { "blue" };
            let red = if say { red } else { i % 3 == 0 };
            let (i, g) = (format!("{folder}/{i}.png"), 2 * i);
            (i, if red { [200, g, 30] } else { [30, g, 200] })
        }))
    }

    /// Photos of one colour each, by their path.
    fn photos(of: impl Iterator<Item = (String, [u8; 3])>) -> Source {
        let png = |colour: [u8; 3]| {
            let mut b = Vec::new();
            PngEncoder::new(&mut b)
                .write_image(
                    &RgbImage::from_pixel(32, 24, Rgb(colour)),
                    32,
                    24,
                    image::ExtendedColorType::Rgb8,
                )
                .unwrap();
            b
        };
        let files: Vec<(String, Vec<u8>)> = of.map(|(name, c)| (name, png(c))).collect();
        let named: Vec<(&str, &[u8])> = files.iter().map(|(n, b)| (&**n, &**b)).collect();
        Source {
            kind: DatasetKind::Photos,
            file: crate::zip::tests::zip(&named),
            ..Source::default()
        }
    }

    #[test]
    fn a_network_that_tells_nothing_learns_no_more_by_heart() {
        let held_back = |say| {
            let task = Task {
                arch: mimir_arch::lookup("photo-cnn").unwrap(),
                source: &colours(120, say),
                settings: Settings {
                    batch_size: 8,
                    ..PHOTO_DEFAULTS
                },
                history: Vec::new(),
                checkpoints: None,
                base: None,
                ready: None,
                group: None,
            };
            fit(&task, &Nobody).unwrap().report.unwrap().held_back
        };
        // It tells these apart, so it learns from those held back as well.
        assert_eq!(held_back(true), 0);
        assert!(held_back(false) > 0);
    }

    /// Of the lightest photos one in three is of the small folder, so a network
    /// is right most often when it never says that one.
    #[test]
    fn a_small_folder_is_learned_as_well_as_a_big_one() {
        let usual = (0..200).map(|i| (format!("usual/{i}.png"), [i; 3]));
        let rare = (0..25).map(|i| (format!("rare/{i}.png"), [150 + 2 * i; 3]));
        let source = photos(usual.chain(rare));
        let found = |balance| {
            let task = Task {
                arch: mimir_arch::lookup("photo-cnn").unwrap(),
                source: &source,
                settings: Settings {
                    batch_size: 8,
                    balance,
                    ..PHOTO_DEFAULTS
                },
                history: Vec::new(),
                checkpoints: None,
                base: None,
                ready: None,
                group: None,
            };
            let made = fit(&task, &Nobody).unwrap();
            let report = made.report.unwrap();
            assert_eq!(report.made, 0);
            let of = report.classes.iter().find(|c| c.label == "rare");
            of.unwrap().recall
        };
        assert_eq!(found(false), 0.0);
        let found = found(true);
        assert!(found > 0.5, "{found}");
    }

    #[test]
    fn a_network_is_kept_in_eight_bits_when_it_answers_as_well() {
        let task = Task {
            arch: mimir_arch::lookup("photo-cnn").unwrap(),
            source: &colours(120, true),
            settings: Settings {
                batch_size: 8,
                ..PHOTO_DEFAULTS
            },
            history: Vec::new(),
            checkpoints: None,
            base: None,
            ready: None,
            group: None,
        };
        let made = fit(&task, &Nobody).unwrap();
        let small = Tensors::read(&made.weights).unwrap();
        // It would take 1.3 MB.
        assert!(made.weights.len() < SMALL / 3, "{}", made.weights.len());
        let report = made.report.unwrap();
        assert_eq!(report.size_bytes, made.weights.len() as i64);
        assert!(report.accuracy > 0.9, "{}", report.accuracy);

        // The same as it was before, with one thing it looks for that is never
        // there. However much that would say, it says nothing; but in 8 bits
        // there is no room beside it for what the others say.
        let mut full = small.clone();
        for of in ["Layers.4.Weight", "Layers.7.Weight", "Layers.11.Weight"] {
            let dims: Vec<usize> = small.tensors[of].dims.iter().map(|&d| d as usize).collect();
            full.tensors.remove(&format!("{of}.Steps"));
            full.put_floats(of, &dims, &small.floats(of).unwrap());
        }
        let ticks = Ticks::new(&Nobody);
        let l = crate::load::load(task.source, task.arch, &task.settings, SEED, &ticks).unwrap();
        let kept =
            |full: &Tensors| smaller(&task, &made.spec, full.clone(), &l.train, &Nobody).unwrap();
        assert_eq!(kept(&full).bytes(), small.bytes());
        let mut never = full.floats("Layers.7.Bias").unwrap();
        never[0] = -1e9;
        full.put_floats("Layers.7.Bias", &[never.len()], &never);
        let mut says = full.floats("Layers.11.Weight").unwrap();
        let each = says.len() / 128;
        says.chunks_mut(each).for_each(|row| row[0] = 1e9);
        full.put_floats("Layers.11.Weight", &[128, each], &says);
        assert!(kept(&full) == full, "it answers worse in 8 bits");
    }

    /// Each label counts the same together, and an example 1 on average.
    #[test]
    fn what_is_rare_counts_for_more_in_the_loss() {
        let weights = weights_of(&[8, 2, 0]);
        assert_eq!(weights, [0.625, 2.5, 0.0]);
        let mut tape = Tape::new();
        let said = [1.0, 0.0, -1.0, 0.5, 2.0, 0.0];
        let out = tape.input_slice(&[2, 3], &said).unwrap();
        let mut of = |weights: &[f32], y: &[usize]| {
            let loss = loss_of(false, 0.0, weights);
            let loss = loss(&mut tape, out, Targets::Classes(y)).unwrap();
            tape.value(loss).unwrap().data()[0]
        };
        let (first, second) = (of(&[], &[0, 0]), of(&[], &[1, 1]));
        // How surprised it is by each answer of the first example and the next.
        let chance =
            |x: &[f32], c: usize| -(x[c].exp() / x.iter().map(|x| x.exp()).sum::<f32>()).ln();
        let (a, b) = said.split_at(3);
        assert!((first - (chance(a, 0) + chance(b, 0)) / 2.0).abs() < 1e-5);
        assert!((second - (chance(a, 1) + chance(b, 1)) / 2.0).abs() < 1e-5);
        let weighed = of(&weights, &[0, 1]);
        let want = (0.625 * chance(a, 0) + 2.5 * chance(b, 1)) / 2.0;
        assert!((weighed - want).abs() < 1e-5, "{weighed} {want}");
        // A pass is judged by the same.
        let mut sums = Sums::new(0.0, &weights);
        sums.add(&said, Targets::Classes(&[0, 1]));
        assert!((sums.judged().loss - f64::from(want)).abs() < 1e-5);
    }

    #[test]
    fn a_run_starts_from_the_ready_made_network() {
        let folder = std::env::temp_dir().join(format!("mimir-ready-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        let (file, source) = (folder.join("net.safetensors"), colours(24, true));
        fs::write(&file, resnet::resnet18()).unwrap();
        let task = |ready| Task {
            arch: mimir_arch::lookup("photo-pretrained").unwrap(),
            source: &source,
            // So small a rate that what it knew is still there at the end.
            settings: Settings {
                epochs: 1,
                batch_size: 8,
                learning_rate: 1e-9,
                hold_out: 0.25,
                ..Settings::default()
            },
            history: Vec::new(),
            checkpoints: None,
            base: None,
            ready,
            group: None,
        };
        let made = fit(&task(Some(&file)), &Nobody).unwrap();
        assert_eq!(made.spec.input_shape, [3, 160, 160]);
        assert_eq!(made.spec.labels, ["blue", "red"]);
        assert!(!made.fresh && made.report.is_some());
        let knew = starting::read(&resnet::resnet18()).unwrap();
        let knows = Tensors::read(&made.weights).unwrap();
        let first = "Net.Stem.Layers.0.Conv.Weight";
        let of = |t: &Tensors| t.floats_of(first, 64 * 3 * 7 * 7).unwrap();
        let apart = of(&knew).into_iter().zip(of(&knows));
        let apart = apart.map(|(a, b)| (a - b).abs());
        assert!(apart.fold(0.0, f32::max) < 1e-6);

        // Without its file, or with half of it, the run says so rather than
        // learn from nothing.
        let why = fit(&task(None), &Nobody).unwrap_err().to_string();
        assert!(why.contains("couldn't start from ResNet-18"), "{why}");
        fs::write(&file, &resnet::resnet18()[..1000]).unwrap();
        let why = fit(&task(Some(&file)), &Nobody).unwrap_err().to_string();
        assert!(why.contains("couldn't start from ResNet-18"), "{why}");
        fs::remove_dir_all(folder).unwrap();
    }
}
