// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Teaching trees and a network on the same rows, and keeping the better
//! (Go's either.go).

use std::time::Instant;

use mimir_arch::Learner;

use crate::error::{Error, Result};
use crate::load::Loaded;
use crate::report::{Method, MethodTrial};
use crate::settings::{Epoch, TABLE_DEFAULTS};
use crate::task::{go_on, millis, Follow, Outcome, Task};
use crate::{learn, network};

/// Whether t's kind has a network to try beside its trees, and both can be
/// compared: rows are kept aside, one machine teaches it, and no rule
/// holds the answer to a direction, which a network can't promise.
pub(crate) fn has_rival(t: &Task<'_>, l: &Loaded) -> bool {
    t.arch.rival && l.test.is_some() && t.together().is_none() && t.settings.rules.is_empty()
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
struct Half<'a> {
    whole: &'a dyn Follow,
    /// It is the second half.
    second: bool,
    passes: usize,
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

    fn trial(&self, number: bool) -> MethodTrial {
        let mut t = MethodTrial {
            kind: self.kind.into(),
            millis: self.millis,
            ..MethodTrial::default()
        };
        let report = self.made.as_ref().and_then(|m| m.report.as_ref());
        match report {
            Some(r) if self.loss.is_finite() && number => (t.score, t.plain) = (r.rmse, r.r2),
            Some(r) if self.loss.is_finite() => (t.score, t.plain) = (self.loss, r.accuracy),
            _ => t.failed = true,
        }
        t
    }
}

/// Teaches t's trees and its network on the same rows and returns the one
/// with the lower loss on the rows kept aside, and whether that is the
/// network. Its report says how both did.
pub(crate) fn either(t: &Task<'_>, l: &Loaded, follow: &dyn Follow) -> Result<(Outcome, bool)> {
    let learner = Learner::of(&t.arch.name)
        .ok_or_else(|| Error::other("training: this kind has no trees to teach"))?;
    let half = |second: bool| Half {
        whole: follow,
        second,
        passes: if second { passes(t) } else { 1 },
    };
    let start = Instant::now();
    let trees = learn::learn(t, learner, l, &half(false), None)?;
    let trees = Try::new("boost", Some(trees), start);

    let start = Instant::now();
    let net = network::teach(&rival(t), l, &half(true), None);
    go_on(follow)?;
    let net = Try::new("network", net.ok(), start);

    let network = net.loss < trees.loss;
    let (mut won, lost) = if network { (net, trees) } else { (trees, net) };
    let method = Method {
        kind: won.kind.into(),
        metric: if t.number() { "rmse" } else { "log loss" }.into(),
        trials: vec![won.trial(t.number()), lost.trial(t.number())],
        ..Method::default()
    };
    let mut out = won.made.take().unwrap_or_default();
    if network {
        out.history = best_pass(&out.history, won.millis).into_iter().collect();
    }
    if let Some(r) = &mut out.report {
        r.method = Some(method);
    }
    follow.progress(1, 0, 1, &out.history);
    Ok((out, network))
}

/// The pass of a network that was kept, as the one pass of a run that took
/// this long.
fn best_pass(history: &[Epoch], millis: i64) -> Option<Epoch> {
    let best = history
        .iter()
        .reduce(|best, e| if e.val_loss <= best.val_loss { e } else { best })?;
    Some(Epoch {
        epoch: 1,
        millis,
        ..*best
    })
}
