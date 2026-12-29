// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What the kinds that look for things in a photo share: the photos they
//! learn from, with a box around each thing or a mask, and learning from
//! them a few at a time (Go's `arch.Boxed` and the loops of find.go and
//! outline.go).

use ferrostat::nn::{optim::Optimizer, Module as Layered};
use ferrostat::tensor::{Tape, Var};
use ferrostat::vision::{BBox, Detection};
use mimir_data::gorand::{Pcg, Rand};

use super::network::Net;
use crate::error::{Error, Result};
use crate::learner::{go_on, Learned, Watch};
use crate::media::{SCENE_PIXELS, SCENE_SIZE};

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
pub(super) struct Lessons {
    /// How big its steps are.
    pub rate: f64,
    /// How many photos it learns from at a time.
    pub at_a_time: usize,
    /// What its random choices start from.
    pub seed: u64,
}

/// Teaches net from b's photos, going over them epochs times; loss says how
/// far off its answers to a batch are. net is left ready to answer.
pub(super) fn teach(
    (tape, net): (&mut Tape<f32>, &mut Net),
    b: &Boxed,
    how: &Lessons,
    epochs: usize,
    w: &dyn Watch,
    mut loss: impl FnMut(&mut Tape<f32>, Var, &Batch) -> Result<Var>,
) -> Result<()> {
    let n = b.learned_from()?;
    let mut opt = Optimizer::adam(how.rate).clip_grad_norm(10.0);
    let mut r = Rand::new(Pcg::new(how.seed, b.photos() as u64));
    let mut order: Vec<usize> = (0..n).collect();
    let total = epochs.max(1) * n.div_ceil(how.at_a_time.max(1));
    let mut done = 0;
    let mut batch = Batch::default();
    net.set_training(true);
    for _ in 0..epochs.max(1) {
        r.shuffle(&mut order);
        for part in order.chunks(how.at_a_time.max(1)) {
            go_on(w)?;
            b.fill(part, Some(&mut r), &mut batch);
            tape.reset();
            let y = ask(tape, net, &batch)?;
            let off = loss(tape, y, &batch)?;
            tape.backward(off)?;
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

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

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

    #[test]
    fn there_must_be_photos_to_learn_from() {
        let none = Boxed::default().learned_from().unwrap_err();
        assert_eq!(
            none.to_string(),
            "this table doesn't fit: no photos to learn from"
        );
    }
}
