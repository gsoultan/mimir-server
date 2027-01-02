// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What finding and outlining things look at a photo with: a residual network
//! that starts from nothing and is small, or that knows how things look already
//! (see [`crate::starting`]), and how fast each part of it learns.

use ferrostat::nn::optim::{schedule, Optimizer};
use ferrostat::tensor::{Tape, Var};

use super::chain::{plain, Chain, Layout, Step, Window};
use super::network::Net;
use crate::error::Result;
use crate::tensors::Tensors;

/// What the names of the ready-made network's own weights start with.
const KNOWN: &str = "Net.";
/// What it learned first, edges and colours, which are the same in every photo:
/// it stays as it is.
const FIRST: [&str; 2] = ["Net.Stem.", "Net.Stages.0."];
/// How big the steps of the rest of it are, as a share of those of what is new.
const KNOWS: f64 = 0.1;
/// How big a step is in the end, as a share of the biggest.
const LAST: f64 = 0.02;

/// How many channels the ready-made network sees a photo in first.
pub(super) const WIDE: usize = 64;
/// The most channels that what it sees at each size is joined in.
const JOINED: usize = 64;

/// What a residual network, `wide` channels at first, makes of a photo of `side`
/// dots each way, at a quarter of its size, and how many channels that has:
/// what it sees there, with what it sees at an eighth, a sixteenth and a
/// thirty-second grown to that size (a feature pyramid).
pub(super) fn eyes(on: &mut Layout<'_>, side: usize, wide: usize) -> Result<(Chain, usize)> {
    let joined = (2 * wide).min(JOINED);
    let mut out = vec![plain(Step::Picture(side))];
    out.extend(on.stem("Net", wide, false)?);
    out.extend(level(on, 0, (wide, wide), joined)?);
    let look = Window::of(3);
    out.extend(on.filter("Join", (joined, joined), look, Some(Step::Relu))?);
    Ok((out, joined))
}

/// The i-th of its stages, given `from` channels, with those after it.
fn level(
    on: &mut Layout<'_>,
    i: usize,
    (from, wide): (usize, usize),
    joined: usize,
) -> Result<Chain> {
    let mut out = on.stage("Net", i, (from, wide))?;
    let here = on.filter(&format!("See.{i}"), (wide, joined), Window::of(1), None)?;
    if i == 3 {
        out.extend(here);
    } else {
        let mut below = level(on, i + 1, (wide, 2 * wide), joined)?;
        below.extend(grown(on, &format!("Up.{i}"), (joined, joined))?);
        out.push(plain(Step::Sum(vec![here, below])));
    }
    out.push(plain(Step::Relu));
    Ok(out)
}

/// Twice as large each way, evened out.
pub(super) fn grown(on: &mut Layout<'_>, name: &str, (from, to): (usize, usize)) -> Result<Chain> {
    let double = Window {
        size: 2,
        step: 2,
        around: 0,
        groups: 1,
    };
    Ok(vec![
        (format!("{name}.Conv"), on.grow(from, to, double, false)?),
        (format!("{name}.BN"), on.norm(to)?),
    ])
}

/// Puts what the ready-made network knows in place.
pub(super) fn start(net: &mut Net, tape: &mut Tape<f32>, known: &Tensors) -> Result<()> {
    net.every(&mut |name, step| match name.starts_with(KNOWN) {
        true => step.load(name, tape, known),
        false => Ok(()),
    })
}

/// Leaves what it learned first as it is, and the averages that even out what
/// it sees: they come from many more photos than there are here.
pub(super) fn settle(net: &mut Net, tape: &mut Tape<f32>) -> Result<()> {
    net.every(&mut |name, step| {
        if name.starts_with(KNOWN) {
            step.set_training(false);
        }
        if FIRST.iter().any(|first| name.starts_with(first)) {
            for p in step.params() {
                tape.set_trainable(p, false)?;
            }
        }
        Ok(())
    })
}

/// How fast a network's weights change: slowly at first, then faster, and ever
/// slower towards the end; what a ready-made network knows already always more
/// slowly than what is new.
pub(super) struct Pace {
    rate: f64,
    /// How many steps there are in all.
    total: usize,
    parts: Vec<Part>,
}

/// Weights that change as fast as each other.
struct Part {
    share: f64,
    of: Vec<Var>,
    by: Optimizer<f32>,
}

impl Pace {
    /// The pace of a network for `total` steps, the biggest of them `rate` big.
    /// `ready` when it starts from a ready-made one.
    pub(super) fn of(
        (net, tape): (&mut Net, &Tape<f32>),
        ready: bool,
        rate: f64,
        total: usize,
    ) -> Result<Pace> {
        let (mut known, mut new) = (Vec::new(), Vec::new());
        net.every(&mut |name, step| {
            let of = match ready && name.starts_with(KNOWN) {
                true => &mut known,
                false => &mut new,
            };
            of.extend(step.params().into_iter().filter(|p| tape.is_trainable(*p)));
            Ok(())
        })?;
        let parts = [(1.0, new), (KNOWS, known)].into_iter();
        let parts = parts.filter(|(_, of)| !of.is_empty());
        let part = |(share, of)| Part {
            share,
            of,
            by: Optimizer::adam(rate).clip_grad_norm(10.0),
        };
        Ok(Pace {
            rate,
            total,
            parts: parts.map(part).collect(),
        })
    }

    /// Changes the weights after so many steps done.
    pub(super) fn step(&mut self, tape: &mut Tape<f32>, done: usize) -> Result<()> {
        let warm = (self.total / 20).clamp(1, 100);
        let rate = schedule::cosine(self.rate, self.rate * LAST, self.total, done)
            .min(schedule::warmup(self.rate, 0.1, warm, done));
        for i in 0..self.parts.len() {
            // An optimizer changes all there is to change, so the others rest.
            self.rest(tape, i, true)?;
            if let Some(part) = self.parts.get_mut(i) {
                part.by.set_lr(rate * part.share);
                part.by.step(tape)?;
            }
            self.rest(tape, i, false)?;
        }
        Ok(())
    }

    /// Has all but the i-th part rest, or not any more.
    fn rest(&self, tape: &mut Tape<f32>, i: usize, rest: bool) -> Result<()> {
        let others = self.parts.iter().enumerate().filter(|(j, _)| *j != i);
        for p in others.flat_map(|(_, part)| &part.of) {
            tape.set_trainable(*p, !rest)?;
        }
        Ok(())
    }
}
