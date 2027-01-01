// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Teaching the kinds that learn from a whole table at once: trees, straight
//! lines and the like.

use std::time::Instant;

use mimir_arch::{rules, sureness, Data, How, Inputs, Learner, Task as Kind};

use crate::either::Half;
use crate::error::{Error, Result};
use crate::examples::Examples;
use crate::group::{least_room, merge_parts, Group, Sums};
use crate::load::Loaded;
use crate::network::LEARNS_AGAIN;
use crate::score::{judge, method_of, score, score_taught, sure};
use crate::settings::Epoch;
use crate::story::{story, Told};
use crate::task::{go_on, millis, rows_taught, Follow, Nobody, Outcome, Passed, Task, Ticks};

/// How a member of a group learns.
enum Together {
    /// Alone, from every row.
    No,
    /// One model grown by all of them from the sums of their rows.
    Shared,
    /// Its own model from its share of the rows; theirs then become one.
    Apart,
}

/// The kinds that say how sure they are of a category, and learn fast enough to
/// learn twice. One that tries many models already takes the time it was given.
const SAYS_HOW_SURE: [&str; 8] = [
    "table-bayes",
    "table-boost",
    "table-either",
    "table-forest",
    "table-knn",
    "table-linear",
    "table-svm",
    "table-xgboost",
];

/// Teaches a learner's model and makes it as sure as it is right. How sure that
/// is, a first one says: it learns from most of the rows, and is asked those
/// held back. In a large table the chances are nearly right as they are, and
/// learning twice would take long, so there the model is left as it is.
pub(crate) fn evenly(
    t: &Task<'_>,
    learner: &Learner,
    l: &Loaded,
    follow: &dyn Follow,
) -> Result<Outcome> {
    let tried = (SAYS_HOW_SURE.contains(&&*t.arch.name)
        && l.test.is_some()
        && t.together().is_none()
        && l.train.len() <= LEARNS_AGAIN)
        .then(|| l.tried())
        .flatten();
    let Some(tried) = tried else {
        return learn(t, learner, l, None, follow, None);
    };
    let half = |second: bool| Half {
        whole: follow,
        second,
        passes: 1,
    };
    let first = learn(t, learner, &tried, None, &half(false), None)?;
    let even = sureness_of(t, &first, &tried, follow)?;
    drop((first, tried));
    let made = learn(t, learner, l, even, &half(true), None)?;
    follow.progress(1, 0, 1, &made.history);
    Ok(made)
}

/// What to multiply the logits of a model by, from its answers to the rows of
/// tried it was scored on.
pub(crate) fn sureness_of(
    t: &Task<'_>,
    made: &Outcome,
    tried: &Loaded,
    follow: &dyn Follow,
) -> Result<Option<f64>> {
    let Some(held) = &tried.test else {
        return Ok(None);
    };
    let model = mimir_arch::open(t.arch, &made.spec, &made.weights)?;
    sure(&*model, t.arch, held, follow)
}

/// Fits a learner's model to the whole training table at once, then scores
/// it as a network is scored, as one epoch. even is what its logits are
/// multiplied by (see [`sureness`]), for one made on other rows said so.
pub(crate) fn learn(
    t: &Task<'_>,
    learner: &Learner,
    l: &Loaded,
    even: Option<f64>,
    follow: &dyn Follow,
    passed: Passed<'_>,
) -> Result<Outcome> {
    let group = t.together();
    let how = match group {
        Some(_) if t.arch.shares => Together::Shared,
        Some(_) if learner.merge.is_some() => Together::Apart,
        _ => Together::No,
    };
    let group = group.filter(|_| !matches!(how, Together::No));
    let lead = group.is_none_or(|g| g.rank() == 0);
    // Member 0 also scores what was learned on its share, a random one,
    // rather than on every row.
    let share = group.map(|g| share_of(&l.train, g.rank(), g.size()));
    let rows = share.as_ref().unwrap_or(&l.train);
    let spec = t.spec(l);
    let kind = if t.number() {
        Kind::Regression
    } else {
        Kind::Classification(spec.labels.len().max(2))
    };
    let d = match learner.how {
        How::Table(_) => collect(rows)?,
        _ => Data::default(),
    };
    let sums = group.map(Sums::new);
    let inputs = Inputs {
        columns: &l.columns,
        rules: rules::parse(&t.settings.rules)?,
        parts: group.map_or(0, |g| g.size()),
        group: match how {
            Together::Shared => sums.as_ref().map(|s| s as &dyn ferrostat::ml::Group),
            _ => None,
        },
        room: room_for_model(t, l, spec.labels.len(), group)?,
    };
    let start = Instant::now();
    let shown: &dyn Follow = if lead { follow } else { &Nobody };
    shown.progress(0, 0, 1, &[]);
    let ticks = Watched {
        ticks: Ticks::new(shown),
        follow,
    };
    let made = match learner.how {
        How::Table(fit) => fit(&d, kind, &inputs, &ticks),
        // They stay the bytes they are until their turn comes.
        How::Photos(fit) => fit(&rows.photos(), &ticks),
        How::Cells(_) | How::Boxes(_) => {
            return Err(Error::other("training: this kind reads a table's cells"))
        }
    };
    let made = made.map_err(|e| {
        let of_group = sums.as_ref().and_then(Sums::failed);
        match (of_group, e) {
            (Some(e), _) => e, // the group failed, not the table
            (None, mimir_arch::Error::Stopped) => Error::Stopped,
            (None, e) => Error::Table(e.to_string()),
        }
    })?;
    go_on(follow)?;
    let part_done = Outcome {
        spec: spec.clone(),
        features: l.features.clone(),
        columns: l.columns.clone(),
        ..Outcome::default()
    };
    let mut made = match (&how, group) {
        // Member 0 scores the model of all the parts and hands it back.
        (Together::Apart, Some(g)) => match merge_parts(g, learner, &made, d.rows())? {
            Some(made) => made,
            None => return Ok(part_done),
        },
        // Every member grew the whole model.
        _ if !lead => return Ok(part_done),
        _ => made,
    };
    if let Some(by) = even {
        sureness::note(&mut made, by);
    }
    let model = mimir_arch::module::build(t.arch, &spec, &made)?;
    let mut epoch = Epoch {
        epoch: 1,
        millis: millis(start),
        ..Epoch::default()
    };
    if let Some(passed) = passed {
        passed(&*model, 1)?;
    }
    let spread = if t.number() { spec.target_std } else { 0.0 };
    if let Ok(j) = judge(&*model, rows, spread, follow) {
        epoch.loss = j.loss;
    }
    // Nothing held out: score on what it learned from.
    let real = rows.real_only();
    // The story shows them in the order of the pass after the one that
    // scored them.
    real.set_epoch(1);
    let scored = l.test.as_ref().unwrap_or(&real);
    let j = judge(&*model, scored, spread, follow)?;
    if l.test.is_some() {
        epoch.val_loss = j.loss;
    }
    (epoch.accuracy, epoch.mae) = (j.accuracy, j.mae);
    let history = vec![epoch];
    follow.progress(1, 0, 1, &history);

    let weights = made
        .write()
        .map_err(|e| Error::from(e).during("couldn't save the model"))?;
    // The run page explains the scores from the report. One that can't be
    // made leaves the run without one.
    let report = score(&*model, scored, t.arch, &spec.labels, follow);
    go_on(follow)?;
    let report = report.ok().map(|mut r| {
        r.on_training = l.test.is_none();
        (r.made, r.copies) = (l.made, l.train.copies());
        (r.taught_rows, r.held_back) = rows_taught(l, Some(learner));
        r.parts = group.map_or(0, |g| g.size());
        r.sureness = even;
        if !r.curves.is_empty() {
            r.learned = l.train.label_counts(spec.labels.len());
        }
        score_taught(&mut r, &*model, &real, t.arch, &spec.labels, follow);
        r.method = method_of(made.shape().unwrap_or_default());
        let of_real = (l.made > 0).then(|| collect(&real).ok()).flatten();
        r.story = story(&Told {
            data: of_real.as_ref().unwrap_or(&d),
            number: t.number(),
            columns: &l.columns,
            labels: &spec.labels,
            kept: l.test.as_ref().map_or(0, Examples::len),
            kept_by: &l.held_out_by,
            kind: &t.arch.name,
            made: &made,
            model: &*model,
        });
        if let (Some(s), Some(_)) = (&mut r.story, group) {
            // The story's sums come from member 0's share, a random one; it
            // learned from every member's.
            s.rows = l.train.len() - l.train.made();
        }
        r.size_bytes = i64::try_from(weights.len()).unwrap_or(i64::MAX);
        r
    });
    go_on(follow)?;
    Ok(Outcome {
        weights,
        history,
        report,
        ..part_done
    })
}

/// How many bytes a model of this many answers may take beside the rows. Each
/// member of a group learns from its share of those, and has room for the same
/// model as the others.
fn room_for_model(
    t: &Task<'_>,
    l: &Loaded,
    answers: usize,
    group: Option<&dyn Group>,
) -> Result<usize> {
    let members = group.map_or(1, |g| g.size());
    let room = l.plan(t.arch, answers, members).room(t.settings.budget);
    group.map_or(Ok(room), |g| least_room(g, room))
}

/// Says how far a fit is to those who are shown it, and stops it for whom
/// it runs.
struct Watched<'a> {
    ticks: Ticks<'a>,
    follow: &'a dyn Follow,
}

impl mimir_arch::Watch for Watched<'_> {
    fn progress(&self, done: usize, total: usize) {
        self.ticks.progress(done, total);
    }

    fn stopped(&self) -> bool {
        self.follow.stopped()
    }
}

/// Every example of a set in one table, in the order of its next pass.
pub(crate) fn collect(set: &Examples) -> Result<Data> {
    let mut d = Data {
        x: Vec::with_capacity(set.len() * set.width()),
        features: set.width(),
        y: Vec::with_capacity(set.len()),
    };
    for i in set.next_order() {
        set.write(i, &mut d.x);
        d.y.push(set.number(i));
    }
    Ok(d)
}

/// The share of the examples of one member of a group: every size-th of
/// them from rank. They are already shuffled, so each share is a random
/// one, with about its share of every answer.
fn share_of(set: &Examples, rank: usize, size: usize) -> Examples {
    let real = set.len() - set.made().min(set.len());
    let mine = || {
        set.rows()
            .iter()
            .enumerate()
            .skip(rank)
            .step_by(size.max(1))
    };
    let made = mine().filter(|(i, _)| *i >= real).count();
    set.some(mine().map(|(_, &row)| row).collect(), made)
}
