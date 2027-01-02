// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What the kinds that look for things in a photo share: the photos they learn
//! from, with a box around each thing or a mask, and learning from them a few
//! at a time.

use ferrostat::nn::Module as Layered;
use ferrostat::tensor::{Tape, Var};
use ferrostat::vision::Detection;
use mimir_data::gorand::{Pcg, Rand};

use super::network::Net;
use super::ready::{settle, Pace};
use super::views::View;
use crate::error::{Error, Result};
use crate::learner::{go_on, Learned, Watch};
use crate::room::{smaller, Steps};
use crate::tensors::Tensors;

/// Photos and where the things in them are.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Boxed {
    /// How many dots each way they have here.
    pub side: usize,
    /// Three bytes for each dot of a photo, as [`crate::media::scene`] reads
    /// one.
    pub pixels: Vec<u8>,
    /// Each photo's boxes, in those pixels.
    pub truth: Vec<Vec<Detection>>,
    /// What each class is.
    pub labels: Vec<String>,
    /// For a model that outlines things, each photo's mask: the class of each
    /// of its dots, row by row, 0 for nothing, else 1 more than the place of
    /// its label. Empty for boxes alone.
    pub masks: Vec<u8>,
    /// What a ready-made network knows already, for a kind that starts from
    /// one (see [`crate::starting::read`]).
    pub start: Option<Tensors>,
    /// How many of the photos, the last, are kept aside to score the model
    /// on.
    pub held: usize,
}

/// What learning from photos made, and how it did on those kept aside.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Scored {
    pub learned: Learned,
    /// What a finder found in each photo kept aside, and what is there.
    pub found: Vec<Vec<Detection>>,
    pub truth: Vec<Vec<Detection>>,
}

/// A few photos as a network reads them, and what is in them.
#[derive(Default)]
pub(super) struct Batch {
    /// How many photos.
    pub n: usize,
    /// Their dots, from 0 to 1.
    pub photos: Vec<f32>,
    pub truth: Vec<Vec<Detection>>,
    /// The class of every dot; empty without masks.
    pub masks: Vec<usize>,
}

impl Boxed {
    /// None yet, of a model that reads them with `side` dots each way.
    pub fn new(side: usize) -> Boxed {
        Boxed {
            side,
            ..Boxed::default()
        }
    }

    /// How many dots a photo has.
    pub fn dots(&self) -> usize {
        self.side * self.side
    }

    /// How many photos there are.
    pub fn photos(&self) -> usize {
        self.truth.len()
    }

    /// The bytes they take.
    fn bytes(&self) -> usize {
        self.pixels.len() + self.masks.len()
    }

    /// How many of them are learned from; an error when none is.
    pub(super) fn learned_from(&self) -> Result<usize> {
        match self.photos().checked_sub(self.held) {
            Some(n) if n > 0 => Ok(n),
            _ => Err(Error::Table("no photos to learn from".into())),
        }
    }

    /// Gets the photos at these places. With turn, each is shown another way
    /// every time (see [`View`]), so a model learns from many more photos.
    fn fill(&self, places: &[usize], mut turn: Option<&mut Rand>, to: &mut Batch) {
        to.n = places.len();
        to.photos.clear();
        to.truth.clear();
        to.masks.clear();
        for &i in places {
            let dots = self.dots();
            let photo = self.pixels.get(3 * i * dots..3 * (i + 1) * dots);
            let mask = self.masks.get(i * dots..(i + 1) * dots);
            let (photo, mask) = (photo.unwrap_or_default(), mask.unwrap_or_default());
            let things = self.truth.get(i).into_iter().flatten().copied();
            let Some(r) = turn.as_deref_mut() else {
                to.photos
                    .extend(photo.iter().map(|&v| f32::from(v) / 255.0));
                to.masks.extend(mask.iter().map(|&v| usize::from(v)));
                to.truth.push(things.collect());
                continue;
            };
            let view = View::any(r, self.side);
            view.photo(photo, self.side, &mut to.photos);
            if !mask.is_empty() {
                view.mask(mask, self.side, &mut to.masks);
            }
            let seen = things.filter_map(|d| view.thing(d, self.side));
            to.truth.push(seen.collect());
        }
    }

    /// Calls f with the photos kept aside, at most some at a time.
    pub(super) fn held(&self, some: usize, mut f: impl FnMut(&Batch) -> Result<()>) -> Result<()> {
        let from = self.photos().saturating_sub(self.held);
        let places: Vec<usize> = (from..self.photos()).collect();
        let mut batch = Batch::default();
        for part in places.chunks(some.max(1)) {
            self.fill(part, None, &mut batch);
            f(&batch)?;
        }
        Ok(())
    }
}

/// How a network learns from photos.
pub(super) struct Lessons<'a> {
    /// How big its steps are.
    pub rate: f64,
    /// How many photos it learns from at a time.
    pub at_a_time: usize,
    /// What its random choices start from.
    pub seed: u64,
    /// Lays out another network like it on an empty tape.
    pub another: &'a dyn Fn(&mut Tape<f32>) -> Result<Net>,
}

/// The fewest photos it learns from at a time: its averages over the dots of
/// one alone say too little.
const LEAST: usize = 2;

/// How much memory its steps take and may take, where that is limited.
fn steps(
    b: &Boxed,
    how: &Lessons<'_>,
    w: &dyn Watch,
    loss: &mut impl FnMut(&mut Tape<f32>, Var, &Batch) -> Result<Var>,
) -> Result<Option<(Steps, usize)>> {
    let Some(most) = w.budget() else {
        return Ok(None);
    };
    let mut tape = Tape::new();
    let mut net = (how.another)(&mut tape)?;
    begin(&mut net, &mut tape, b)?;
    // Beside its steps there are the photos, what it started from, and the two
    // numbers that the optimizer keeps of each weight.
    let known = b.start.as_ref().map_or(0, Tensors::bytes);
    let most = most.saturating_sub(b.bytes() + known + 2 * tape.memory());
    let n = LEAST.min(b.learned_from()?);
    let mut batch = Batch::default();
    b.fill(&(0..n).collect::<Vec<_>>(), None, &mut batch);
    let steps = Steps::measure(&mut tape, n, Some(most), |tape| {
        let y = ask(tape, &mut net, &batch)?;
        loss(tape, y, &batch)
    })?;
    Ok(Some((steps, most)))
}

/// Readies net to learn from b's photos.
fn begin(net: &mut Net, tape: &mut Tape<f32>, b: &Boxed) -> Result<()> {
    net.set_training(true);
    match b.start {
        Some(_) => settle(net, tape),
        None => Ok(()),
    }
}

/// Teaches net from b's photos, going over them epochs times; loss says how
/// far off its answers to a batch are. A batch that doesn't fit the memory
/// there is for it is taken in parts. net is left ready to answer.
pub(super) fn teach(
    (tape, net): (&mut Tape<f32>, &mut Net),
    b: &Boxed,
    how: &Lessons<'_>,
    epochs: usize,
    w: &dyn Watch,
    mut loss: impl FnMut(&mut Tape<f32>, Var, &Batch) -> Result<Var>,
) -> Result<()> {
    let n = b.learned_from()?;
    let steps = steps(b, how, w, &mut loss)?;
    let mut r = Rand::new(Pcg::new(how.seed, b.photos() as u64));
    let mut order: Vec<usize> = (0..n).collect();
    let total = epochs.max(1) * n.div_ceil(how.at_a_time.max(1));
    let mut done = 0;
    let mut batch = Batch::default();
    begin(net, tape, b)?;
    let mut pace = Pace::of((&mut *net, tape), b.start.is_some(), how.rate, total)?;
    for _ in 0..epochs.max(1) {
        r.shuffle(&mut order);
        for whole in order.chunks(how.at_a_time.max(1)) {
            let some = steps.map_or(whole.len(), |(steps, most)| {
                steps.part(whole.len(), smaller(most, w.room()))
            });
            for part in whole.chunks(some) {
                go_on(w)?;
                b.fill(part, Some(&mut r), &mut batch);
                tape.reset();
                let y = ask(tape, net, &batch)?;
                let off = loss(tape, y, &batch)?;
                let share = part.len() as f32 / whole.len() as f32;
                tape.backward_with(off, &[share])?;
            }
            pace.step(tape, done)?;
            tape.clear_grads();
            done += 1;
            w.progress(done, total);
        }
    }
    net.set_training(false);
    Ok(())
}

/// Weights that take less than this, in bytes, aren't made smaller.
const SMALL: usize = 1 << 20;

/// How much less well, from 0 to 1, a network in 8 bits may do.
const WORSE: f64 = 0.005;

/// What net learned, in 8 bits when it does as well so (see
/// [`Tensors::in_eight_bits`]). `score` asks it about the photos kept aside, and
/// gives how well it did, from 0 to 1, and what else came of it. That is given
/// back as it was for what is kept.
pub(super) fn kept<T>(
    (tape, net): (&mut Tape<f32>, &mut Net),
    b: &Boxed,
    mut score: impl FnMut(&mut Tape<f32>, &mut Net) -> Result<(f64, T)>,
) -> Result<(Tensors, T)> {
    tape.reset();
    let full = net.save(tape)?;
    let (was, made) = score(tape, net)?;
    if b.held == 0 || full.bytes() < SMALL {
        return Ok((full, made));
    }
    let small = full.in_eight_bits();
    tape.reset();
    net.load(tape, &small)?;
    let (now, again) = score(tape, net)?;
    Ok(match now >= was - WORSE {
        true => (small, again),
        false => (full, made),
    })
}

/// What net makes of a batch.
pub(super) fn ask(tape: &mut Tape<f32>, net: &mut Net, batch: &Batch) -> Result<Var> {
    let each = batch.photos.len() / batch.n.max(1);
    let x = tape.input_slice(&[batch.n, each], &batch.photos)?;
    Ok(net.forward(tape, x)?)
}

#[cfg(test)]
#[path = "../../tests/common/resnet.rs"]
pub(super) mod resnet;

/// Photos of `side` dots each way with something in each, for tests: squares of
/// the class that their colour says, on grey.
#[cfg(test)]
pub(super) fn squares(side: usize, photos: usize, labels: usize) -> Boxed {
    use ferrostat::vision::BBox;

    let mut b = Boxed {
        labels: (0..labels).map(|i| format!("thing {i}")).collect(),
        ..Boxed::new(side)
    };
    for i in 0..photos {
        let (class, at) = (i % labels, 16 + 8 * (i % 9));
        for c in 0..3 {
            for dot in 0..b.dots() {
                let (y, x) = (dot / side, dot % side);
                let inside = (at..at + 30).contains(&x) && (at..at + 30).contains(&y);
                b.pixels
                    .push(if inside { (80 * c + class) as u8 } else { 128 });
                if c == 0 {
                    b.masks.push(if inside { class as u8 + 1 } else { 0 });
                }
            }
        }
        let (from, to) = (at as f64, at as f64 + 30.0);
        b.truth.push(vec![Detection {
            bbox: BBox::new(from, from, to, to),
            class,
            score: 0.0,
        }]);
    }
    b
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::super::{find, outline};
    use super::{resnet, *};
    use crate::learner::How;
    use crate::media::WIDE_SCENE_SIZE;
    use crate::starting;

    /// A run that may hold so much.
    struct Room(usize);

    impl Watch for Room {
        fn budget(&self) -> Option<usize> {
            Some(self.0)
        }
    }

    /// What a run is said to take at least is enough for it, and a quarter less
    /// isn't.
    #[test]
    fn a_run_takes_about_what_it_is_said_to() {
        type Takes = fn(usize, bool) -> usize;
        let known = starting::read(&resnet::resnet18()).unwrap();
        for (learner, takes, what) in [
            (&find::FINDER, find::takes as Takes, "find"),
            (&outline::OUTLINER, outline::takes, "outline"),
        ] {
            let How::Boxes(fit) = learner.how else {
                unreachable!("they learn from photos");
            };
            for (labels, ready) in [(2, false), (40, false), (2, true), (40, true)] {
                let mut b = squares(WIDE_SCENE_SIZE, 2, labels);
                b.start = ready.then(|| known.clone());
                let of = |all: usize| fit(&b, 1, &Room(b.bytes() + all)).err();
                let all = takes(labels, ready);
                assert_eq!(of(all), None, "{what}: {labels} kinds of thing, {ready}");
                assert_eq!(of(all / 4 * 3), Some(Error::Memory), "{what}, {ready}");
            }
        }
    }

    #[test]
    fn there_must_be_photos_to_learn_from() {
        let none = Boxed::new(128).learned_from().unwrap_err();
        assert_eq!(
            none.to_string(),
            "this table doesn't fit: no photos to learn from"
        );
    }

    #[test]
    fn photos_kept_aside_are_seen_as_they_are() {
        let b = Boxed {
            held: 2,
            ..squares(64, 5, 2)
        };
        let mut seen = Vec::new();
        b.held(1, |batch| {
            let first = batch.photos.iter().map(|&v| (v * 255.0).round() as u8);
            assert!(
                first.eq(b.pixels[3 * 64 * 64 * (3 + seen.len())..][..3 * 64 * 64]
                    .iter()
                    .copied())
            );
            seen.extend(batch.truth.iter().cloned());
            Ok(())
        })
        .unwrap();
        assert_eq!(seen, b.truth[3..]);
    }
}
