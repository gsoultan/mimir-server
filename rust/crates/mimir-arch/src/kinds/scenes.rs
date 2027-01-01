// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What the kinds that look for things in a photo share: the photos they learn
//! from, with a box around each thing or a mask, and learning from them a few
//! at a time.

use ferrostat::nn::{optim::Optimizer, Module as Layered};
use ferrostat::tensor::{Tape, Var};
use ferrostat::vision::{BBox, Detection};
use mimir_data::gorand::{Pcg, Rand};

use super::network::Net;
use crate::error::{Error, Result};
use crate::learner::{go_on, Learned, Watch};
use crate::media::{SCENE_PIXELS, SCENE_SIZE};
use crate::room::{smaller, Steps};

/// How many dots a mask of one photo has.
pub const MASK_DOTS: usize = SCENE_SIZE * SCENE_SIZE;

/// Photos and where the things in them are.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Boxed {
    /// [`SCENE_PIXELS`] bytes a photo, as [`crate::media::scene`] reads
    /// one.
    pub pixels: Vec<u8>,
    /// Each photo's boxes, in those pixels.
    pub truth: Vec<Vec<Detection>>,
    /// What each class is.
    pub labels: Vec<String>,
    /// For a model that outlines things, each photo's mask: [`MASK_DOTS`]
    /// classes, row by row, 0 for nothing, else 1 more than the place of
    /// its label. Empty for boxes alone.
    pub masks: Vec<u8>,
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

    /// Gets the photos at these places. With turn, each is flipped left to
    /// right at random, so a model learns from twice the photos.
    fn fill(&self, places: &[usize], mut turn: Option<&mut Rand>, to: &mut Batch) {
        to.n = places.len();
        to.photos.clear();
        to.truth.clear();
        to.masks.clear();
        for &i in places {
            let flip = turn.as_mut().is_some_and(|r| r.int_n(2) == 1);
            rows(&self.pixels, i, SCENE_PIXELS, flip, |v| {
                to.photos.push(f32::from(v) / 255.0);
            });
            rows(&self.masks, i, MASK_DOTS, flip, |v| {
                to.masks.push(usize::from(v));
            });
            let boxes = self.truth.get(i).cloned().unwrap_or_default();
            to.truth.push(if flip {
                boxes.into_iter().map(flipped).collect()
            } else {
                boxes
            });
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

/// Calls f with the dots of the i-th picture of so many, each row the other
/// way round when flip.
fn rows(all: &[u8], i: usize, size: usize, flip: bool, mut f: impl FnMut(u8)) {
    let one = all.get(i * size..(i + 1) * size).unwrap_or_default();
    for row in one.as_chunks::<SCENE_SIZE>().0 {
        if flip {
            row.iter().rev().for_each(|&v| f(v));
        } else {
            row.iter().for_each(|&v| f(v));
        }
    }
}

/// A box in a photo flipped left to right.
fn flipped(d: Detection) -> Detection {
    let side = SCENE_SIZE as f64;
    let b = d.bbox;
    Detection {
        bbox: BBox::new(side - b.x2, b.y1, side - b.x1, b.y2),
        ..d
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
    // Beside its steps there are the photos, and the two numbers that the
    // optimizer keeps of each weight.
    let most = most.saturating_sub(b.bytes() + 2 * tape.memory());
    let n = LEAST.min(b.learned_from()?);
    let mut batch = Batch::default();
    b.fill(&(0..n).collect::<Vec<_>>(), None, &mut batch);
    let steps = Steps::measure(&mut tape, n, Some(most), |tape| {
        let y = ask(tape, &mut net, &batch)?;
        loss(tape, y, &batch)
    })?;
    Ok(Some((steps, most)))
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
    let mut opt = Optimizer::adam(how.rate).clip_grad_norm(10.0);
    let mut r = Rand::new(Pcg::new(how.seed, b.photos() as u64));
    let mut order: Vec<usize> = (0..n).collect();
    let total = epochs.max(1) * n.div_ceil(how.at_a_time.max(1));
    let mut done = 0;
    let mut batch = Batch::default();
    net.set_training(true);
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
            opt.step(tape)?;
            tape.clear_grads();
            done += 1;
            w.progress(done, total);
        }
    }
    net.set_training(false);
    Ok(())
}

/// What net makes of a batch.
pub(super) fn ask(tape: &mut Tape<f32>, net: &mut Net, batch: &Batch) -> Result<Var> {
    let x = tape.input_slice(&[batch.n, SCENE_PIXELS], &batch.photos)?;
    Ok(net.forward(tape, x)?)
}

/// Photos with something in each, for tests: squares of the class that their
/// colour says, on grey.
#[cfg(test)]
pub(super) fn squares(photos: usize, labels: usize) -> Boxed {
    let mut b = Boxed {
        labels: (0..labels).map(|i| format!("thing {i}")).collect(),
        ..Boxed::default()
    };
    for i in 0..photos {
        let (class, at) = (i % labels, 16 + 8 * (i % 9));
        for c in 0..3 {
            for dot in 0..MASK_DOTS {
                let (y, x) = (dot / SCENE_SIZE, dot % SCENE_SIZE);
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
    use super::*;
    use crate::learner::How;

    #[test]
    fn a_flipped_photo_keeps_its_boxes_around_its_things() {
        // One thing, 10 wide and 20 high, at the left edge.
        let mut b = Boxed {
            pixels: vec![0; SCENE_PIXELS],
            masks: vec![0; MASK_DOTS],
            truth: vec![vec![Detection {
                bbox: BBox::new(0.0, 5.0, 10.0, 25.0),
                class: 0,
                score: 0.0,
            }]],
            labels: vec!["cup".into()],
            held: 0,
        };
        for y in 5..25 {
            for x in 0..10 {
                b.masks[y * SCENE_SIZE + x] = 1;
                for c in 0..3 {
                    b.pixels[c * MASK_DOTS + y * SCENE_SIZE + x] = 255;
                }
            }
        }
        let mut r = Rand::new(Pcg::new(1, 1));
        let (mut kept, mut turned) = (0, 0);
        let mut batch = Batch::default();
        for _ in 0..20 {
            b.fill(&[0], Some(&mut r), &mut batch);
            let at = batch.truth[0][0].bbox;
            if at.x1 == 0.0 {
                kept += 1;
            } else {
                turned += 1;
                assert_eq!((at.x1, at.x2), (118.0, 128.0));
            }
            assert_eq!((at.y1, at.y2), (5.0, 25.0));
            for (i, &m) in batch.masks.iter().enumerate() {
                let (x, y) = ((i % SCENE_SIZE) as f64, (i / SCENE_SIZE) as f64);
                let inside = x >= at.x1 && x < at.x2 && y >= at.y1 && y < at.y2;
                assert_eq!(m == 1, inside);
                assert_eq!(batch.photos[2 * MASK_DOTS + i] == 1.0, inside);
            }
        }
        assert!(kept > 0 && turned > 0);
    }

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
        type Takes = fn(usize) -> usize;
        for (learner, takes) in [
            (&find::FINDER, find::takes as Takes),
            (&outline::OUTLINER, outline::takes),
        ] {
            let How::Boxes(fit) = learner.how else {
                unreachable!("they learn from photos");
            };
            for labels in [2, 40] {
                let b = squares(2, labels);
                let of = |all: usize| fit(&b, 1, &Room(b.bytes() + all)).err();
                assert_eq!(of(takes(labels)), None, "{labels} kinds of thing");
                assert_eq!(of(takes(labels) / 4 * 3), Some(Error::Memory));
            }
        }
    }

    #[test]
    fn there_must_be_photos_to_learn_from() {
        let none = Boxed::default().learned_from().unwrap_err();
        assert_eq!(
            none.to_string(),
            "this table doesn't fit: no photos to learn from"
        );
    }
}
