// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Teaching trees and a network on the same rows, and keeping the better.

use std::time::Instant;

use mimir_arch::Learner;

use crate::error::{Error, Result};
use crate::examples::held_back;
use crate::load::Loaded;
use crate::report::{Method, MethodTrial};
use crate::settings::{Epoch, TABLE_DEFAULTS};
use crate::task::{go_on, millis, Follow, Outcome, Quiet, Task};
use crate::{learn, network};

/// Whether t's kind has a network to try beside its trees, and both can be
/// compared: rows are kept aside, and enough are left to hold some back to
/// compare them on, one machine teaches it, and no rule
/// holds the answer to a direction, which a network can't promise.
pub(crate) fn has_rival(t: &Task<'_>, l: &Loaded) -> bool {
    let real = l.train.len() - l.train.made();
    t.arch.rival
        && l.test.is_some()
        && held_back(real).is_some()
        && t.together().is_none()
        && t.settings.rules.is_empty()
}

/// The run of the network beside t's trees. It learns from scratch each
/// time, beside trees that do too.
pub(crate) fn rival<'a>(t: &Task<'a>) -> Task<'a> {
    let mut r = Task {
        history: Vec::new(),
        checkpoints: None,
        base: None,
        ..t.clone()
    };
    r.settings.epochs = passes(t);
    r
}

/// How many passes the network takes: those asked for, or the usual for a
/// table when the run is set up for the trees' one.
fn passes(t: &Task<'_>) -> usize {
    if t.settings.epochs > 1 {
        t.settings.epochs
    } else {
        TABLE_DEFAULTS.epochs
    }
}

/// Shows the progress of one of the two as half of the run's one pass.
pub(crate) struct Half<'a> {
    pub(crate) whole: &'a dyn Follow,
    /// It is the second half.
    pub(crate) second: bool,
    pub(crate) passes: usize,
}

impl Follow for Half<'_> {
    fn progress(&self, epoch: usize, step: usize, steps: usize, _: &[Epoch]) {
        let steps = steps.max(1);
        let all = self.passes * steps;
        let done = (epoch * steps + step).min(all) + usize::from(self.second) * all;
        self.whole.progress(0, done, 2 * all, &[]);
    }

    fn stopped(&self) -> bool {
        self.whole.stopped()
    }

    fn room(&self) -> Option<usize> {
        self.whole.room()
    }
}

/// One of the two, taught: what it made, its lowest loss on the rows kept
/// aside, and how long it took.
struct Try {
    kind: &'static str,
    made: Option<Outcome>,
    loss: f64,
    millis: i64,
}

impl Try {
    fn new(kind: &'static str, made: Option<Outcome>, start: Instant) -> Try {
        let losses = made.iter().flat_map(|m| &m.history).map(|e| e.val_loss);
        Try {
            kind,
            // Those that aren't numbers are left out.
            loss: losses.fold(f64::INFINITY, f64::min),
            millis: millis(start),
            made,
        }
    }

    /// How it did on the rows both were compared on. spread is that of a number
    /// model's answers, which its loss is measured in.
    fn trial(&self, number: bool, spread: f64) -> MethodTrial {
        let mut t = MethodTrial {
            kind: self.kind.into(),
            millis: self.millis,
            ..MethodTrial::default()
        };
        let pass = self.made.as_ref().and_then(|m| best(&m.history));
        match pass {
            Some(_) if self.loss.is_finite() && number => {
                t.score = self.loss.sqrt() * spread;
                t.plain = 1.0 - self.loss;
            }
            Some(e) if self.loss.is_finite() => (t.score, t.plain) = (self.loss, e.accuracy),
            _ => t.failed = true,
        }
        t
    }
}

/// Teaches t's trees and its network on the same rows and returns the one
/// with the lower loss on some rows held back from both, and how many passes
/// the network took if it is that. Its report says how both did there, and how
/// the one returned does on the rows kept aside, which chose nothing.
///
/// The network holds those rows back anyway, to know when to stop. The trees
/// learn once more when they win, from them too.
pub(crate) fn either(
    t: &Task<'_>,
    l: &Loaded,
    follow: &dyn Follow,
) -> Result<(Outcome, Option<usize>)> {
    let learner = Learner::of(&t.arch.name)
        .ok_or_else(|| Error::other("training: this kind has no trees to teach"))?;
    let tried = l
        .tried()
        .ok_or_else(|| Error::other("training: too few rows to compare two models on"))?;
    let half = |second: bool| Half {
        whole: follow,
        second,
        passes: if second { passes(t) } else { 1 },
    };
    let start = Instant::now();
    let trees = learn::learn(t, learner, &tried, None, &half(false), None)?;
    let even = learn::sureness_of(t, &trees, &tried, follow)?;
    let trees = Try::new("boost", Some(trees), start);

    let start = Instant::now();
    let net = network::teach(&rival(t), l, &half(true), None);
    go_on(follow)?;
    let net = Try::new("network", net.ok(), start);

    let network = net.loss < trees.loss;
    let (mut won, lost) = if network { (net, trees) } else { (trees, net) };
    let spread = f64::from(l.spec.target_std);
    let method = Method {
        kind: won.kind.into(),
        metric: if t.number() { "rmse" } else { "log loss" }.into(),
        trials: vec![
            won.trial(t.number(), spread),
            lost.trial(t.number(), spread),
        ],
        ..Method::default()
    };
    let (mut out, passes) = if network {
        let mut out = won.made.take().unwrap_or_default();
        let kept = best(&out.history).copied();
        out.history = kept.map(|e| as_one(e, won.millis)).into_iter().collect();
        (out, kept.map(|e| e.epoch))
    } else {
        drop((won, lost));
        let quiet = Quiet(follow);
        (learn::learn(t, learner, l, even, &quiet, None)?, None)
    };
    if let Some(r) = &mut out.report {
        r.method = Some(method);
    }
    follow.progress(1, 0, 1, &out.history);
    Ok((out, passes))
}

/// The pass of a network that was kept: on a tie the later.
pub(crate) fn best(history: &[Epoch]) -> Option<&Epoch> {
    history
        .iter()
        .reduce(|best, e| if e.val_loss <= best.val_loss { e } else { best })
}

/// A pass as the one pass of a run that took this long.
fn as_one(e: Epoch, millis: i64) -> Epoch {
    Epoch {
        epoch: 1,
        millis,
        ..e
    }
}
