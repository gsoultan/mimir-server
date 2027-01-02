// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Outlining things in photos: a residual network says what is at every dot of
//! a photo. It starts from nothing and is small, or from a ready-made network
//! that knows how things look already.
//!
//! Models from before are U-Nets on smaller photos. They are still read.

use std::sync::Arc;

use ferrostat::random::Rng;
use ferrostat::tensor::{Pool2d, Tape, Tensor, Var};
use serde::{Deserialize, Serialize};

use super::chain::{plain, Chain, Layout, Step, Window};
use super::network::{photo_of, Net, Network};
use super::ready::{eyes, grown, start, WIDE};
use super::scenes::{ask, kept, teach, Batch, Boxed, Lessons, Scored};
use crate::error::{Error, Result};
use crate::learner::{How, Learned, Learner, Watch};
use crate::media::{MOST_SCENE_SIZE, SCENE_SIZE};
use crate::module::{questions, Module};
use crate::tensors::Tensors;

/// How many channels a residual network that starts from nothing sees a photo in
/// first. With more it outlines things no better.
const NARROW: usize = 16;

/// How many photos it learns from at a time, and what its random choices start
/// from.
const AT_A_TIME: usize = 4;
const SEED: u64 = 17;

/// The bytes that teaching it these many kinds of thing takes at least, beside
/// the photos and their masks, from nothing or from a ready-made network.
pub fn takes(labels: usize, ready: bool) -> usize {
    let itself = if ready { 311 << 20 } else { 91 << 20 };
    itself + labels * (2800 << 10)
}

pub static OUTLINER: Learner = Learner {
    how: How::Boxes(fit),
    build: open,
    merge: None,
    holds_back: false,
};

/// The shape of an outliner, as the file notes it.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
struct Shape {
    /// Kinds of thing, not counting nothing.
    classes: usize,
    /// How many dots each way the photos have that it reads.
    #[serde(default = "before")]
    side: usize,
    /// How many channels the residual network sees a photo in first; 0 for a
    /// model from before.
    #[serde(default)]
    wide: usize,
    /// How many channels the first level of a U-Net has, and how many levels it
    /// goes down; 0 but for a model from before.
    #[serde(default)]
    base: usize,
    #[serde(default)]
    depth: usize,
}

/// How many dots a photo had each way before a file noted it.
fn before() -> usize {
    SCENE_SIZE
}

/// Lays an outliner out: what it makes of a photo is, for every dot, a
/// score for nothing and one for each class.
fn lay(tape: &mut Tape<f32>, s: Shape, rng: &mut Rng) -> Result<Net> {
    let mut on = Layout { tape, rng };
    let (all, dots) = (s.classes + 1, s.side * s.side);
    let chain = match s.wide {
        1.. => seen(&mut on, (s.side, s.wide), all)?,
        0 => {
            let body = level(&mut on, s, 0, 3)?;
            let last = on.look(s.base, all, Window::of(1), true)?;
            photo_of(s.side, [body, vec![("Net.Out".to_owned(), last)]])
        }
    };
    Ok(Net::of(chain, 3 * dots, all * dots))
}

/// What a residual network sees in a photo, grown from a quarter of its size
/// to all of it, and joined with a look at the dots themselves, which says where
/// exactly a thing ends.
fn seen(on: &mut Layout<'_>, (side, wide): (usize, usize), all: usize) -> Result<Chain> {
    let (mut far, mut from) = eyes(on, side, wide)?;
    for (i, to) in [32, 16].into_iter().enumerate() {
        far.extend(grown(on, &format!("Out.Up.{i}"), (from, to))?);
        far.push(plain(Step::Relu));
        from = to;
    }
    let look = |on: &mut Layout<'_>, name: &str, seen: usize| {
        on.filter(name, (seen, from), Window::of(3), Some(Step::Relu))
    };
    let mut near = vec![plain(Step::Picture(side))];
    near.extend(look(on, "Out.Near", 3)?);
    let mut out = vec![plain(Step::Beside(vec![far, near]))];
    out.extend(look(on, "Out.Join", 2 * from)?);
    let last = on.look(from, all, Window::of(1), true)?;
    out.push(("Out.Says".to_owned(), last));
    Ok(out)
}

/// The i-th level of a U-Net from before, given `from` channels: it looks twice,
/// has the levels below look at half the size, and joins what they saw to what
/// it did.
fn level(on: &mut Layout<'_>, s: Shape, i: usize, from: usize) -> Result<Chain> {
    let wide = s.base << i;
    let twice = |on: &mut Layout<'_>, name: &str, from: usize| -> Result<Chain> {
        let of = |part: &str| format!("{name}.{part}");
        let look = Window::of(3);
        let mut out = on.filter(&of("A"), (from, wide), look, Some(Step::Relu))?;
        out.extend(on.filter(&of("B"), (wide, wide), look, Some(Step::Relu))?);
        Ok(out)
    };
    if i == s.depth {
        return twice(on, "Net.Mid", from);
    }
    let mut out = twice(on, &format!("Net.Down.{i}"), from)?;
    let mut below = vec![plain(Step::Largest(Pool2d::new(2)))];
    below.extend(level(on, s, i + 1, wide)?);
    // On the way up, levels are counted from the bottom.
    let up = s.depth - 1 - i;
    let double = Window {
        size: 2,
        step: 2,
        around: 0,
        groups: 1,
    };
    let grow = on.grow(2 * wide, wide, double, true)?;
    below.push((format!("Net.Up.{up}"), grow));
    out.push(plain(Step::Beside(vec![Chain::new(), below])));
    out.extend(twice(on, &format!("Net.Join.{up}"), 2 * wide)?);
    Ok(out)
}

/// Teaches an outliner from photos and their masks.
fn fit(b: &Boxed, epochs: usize, w: &dyn Watch) -> Result<Scored> {
    let shape = Shape {
        classes: b.labels.len(),
        side: b.side,
        wide: if b.start.is_some() { WIDE } else { NARROW },
        base: 0,
        depth: 0,
    };
    if shape.classes < 1 {
        return Err(Error::Table(
            "no colour of the masks says what it is".into(),
        ));
    }
    if b.masks.len() != b.photos() * b.dots() {
        return Err(Error::Table(
            "the photos have no masks to learn from; add a masks folder with one for each photo"
                .into(),
        ));
    }
    b.learned_from()?;
    let another = |tape: &mut Tape<f32>| lay(tape, shape, &mut Rng::seed_from_u64(SEED));
    let mut tape = Tape::new();
    let mut net = another(&mut tape)?;
    if let Some(known) = &b.start {
        start(&mut net, &mut tape, known)?;
    }
    teach(
        (&mut tape, &mut net),
        b,
        &Lessons {
            rate: if b.start.is_some() { 1e-3 } else { 2e-3 },
            at_a_time: AT_A_TIME,
            seed: SEED,
            another: &another,
        },
        epochs,
        w,
        |tape, y, batch| off(tape, y, batch, shape.classes + 1),
    )?;
    let (model, accuracy) = kept((&mut tape, &mut net), b, |tape, net| {
        let mut share = Shares::new(shape.classes + 1);
        b.held(AT_A_TIME, |batch| {
            tape.reset();
            let y = ask(tape, net, batch)?;
            let mut said = vec![0.0; batch.masks.len()];
            likeliest(tape.value(y)?, &mut said)?;
            for (&said, &is) in said.iter().zip(&batch.masks) {
                share.add(said as usize, is);
            }
            Ok(())
        })?;
        tape.reset();
        let how_well = if b.held > 0 { share.things() } else { 0.0 };
        Ok((how_well, how_well))
    })?;
    Ok(Scored {
        learned: Learned {
            model: model.with_shape(serde_json::to_string(&shape)?),
            labels: b.labels.clone(),
            accuracy,
            ..Learned::default()
        },
        ..Scored::default()
    })
}

/// How far off the scores y of every dot are: the usual cross-entropy, and
/// how little the areas of each class overlap (Dice), which small things
/// count as much in as big ones.
fn off(tape: &mut Tape<f32>, y: Var, batch: &Batch, classes: usize) -> Result<Var> {
    let y = tape.permute(y, &[0, 2, 3, 1])?;
    let dots = batch.masks.len();
    let y = tape.reshape(y, &[dots, classes])?;
    let each = tape.cross_entropy(y, &batch.masks)?;
    let p = tape.softmax(y, 1)?;
    let is = tape.input_fn(&[dots, classes], |i| {
        let class = batch.masks.get(i / classes);
        f32::from(class == Some(&(i % classes)))
    })?;
    let both = tape.mul(p, is)?;
    let both = tape.sum(both, 0, false)?;
    let both = tape.scale(both, 2.0)?;
    let both = tape.shift(both, 1.0)?;
    let p = tape.sum(p, 0, false)?;
    let is = tape.sum(is, 0, false)?;
    let all = tape.add(p, is)?;
    let all = tape.shift(all, 1.0)?;
    let dice = tape.div(both, all)?;
    let dice = tape.mean_all(dice)?;
    let apart = tape.scale(dice, -1.0)?;
    let apart = tape.shift(apart, 1.0)?;
    Ok(tape.add(each, apart)?)
}

/// The likeliest class of every dot, from a score for each: [n, classes,
/// rows, dots] to n photos of dots.
fn likeliest(y: &Tensor<f32>, out: &mut [f32]) -> Result<()> {
    let [_, classes, high, wide] = *y.dims() else {
        return Err(Error::Input("not a score for every dot".into()));
    };
    let dots = (high * wide).max(1);
    let photos = y.data().chunks_exact(dots * classes.max(1));
    for (scores, out) in photos.zip(out.chunks_exact_mut(dots)) {
        let mut layers = scores.chunks_exact(dots);
        let mut best: Vec<f32> = layers.next().unwrap_or_default().to_vec();
        out.fill(0.0);
        for (class, layer) in layers.enumerate() {
            for ((&v, best), out) in layer.iter().zip(&mut best).zip(out.iter_mut()) {
                if v > *best {
                    (*best, *out) = (v, (class + 1) as f32);
                }
            }
        }
    }
    Ok(())
}

/// How many dots two outlines share, and how many either has, for each
/// class.
struct Shares {
    both: Vec<f64>,
    either: Vec<f64>,
}

impl Shares {
    fn new(classes: usize) -> Self {
        Shares {
            both: vec![0.0; classes],
            either: vec![0.0; classes],
        }
    }

    /// Counts a dot said to be of one class that is of another.
    fn add(&mut self, said: usize, is: usize) {
        let count = |of: &mut Vec<f64>, class: usize| {
            if let Some(n) = of.get_mut(class) {
                *n += 1.0;
            }
        };
        if said == is {
            count(&mut self.both, said);
        } else {
            count(&mut self.either, is);
        }
        count(&mut self.either, said);
    }

    /// How much the outlines overlap, on average over the classes there
    /// are. Nothing isn't counted, since on photos that are mostly
    /// background it would make any model look good. 1 when there is
    /// nothing and nothing was outlined.
    fn things(&self) -> f64 {
        let of = self.both.iter().zip(&self.either).skip(1);
        let shares: Vec<f64> = of
            .filter(|(_, either)| **either > 0.0)
            .map(|(both, either)| both / either)
            .collect();
        if shares.is_empty() {
            return 1.0;
        }
        shares.iter().sum::<f64>() / shares.len() as f64
    }
}

/// How well the outlines said match the ones there are, from 0 to 1; both hold
/// a class for every dot.
pub fn things_iou(said: &[usize], is: &[usize], classes: usize) -> f64 {
    let mut share = Shares::new(classes);
    for (&said, &is) in said.iter().zip(is) {
        share.add(said, is);
    }
    share.things()
}

/// How much of a photo each label covers, from 0 to 1, by an outliner's answer
/// for it.
pub fn outlined(out: &[f32], labels: &[String]) -> Vec<f64> {
    let mut shares = vec![0.0; labels.len()];
    for &v in out {
        let class = (v as usize).checked_sub(1);
        if let Some(n) = class.and_then(|c| shares.get_mut(c)) {
            *n += 1.0;
        }
    }
    let dots = out.len().max(1) as f64;
    shares.iter().map(|n| n / dots).collect()
}

/// Opens the outliner t holds.
fn open(shape: &str, t: &Tensors) -> Result<Arc<dyn Module>> {
    let s: Shape = serde_json::from_str(shape)
        .map_err(|e| Error::Weights(format!("an outliner's shape: {e}")))?;
    let wrong = || Error::Weights(format!("an outliner's shape {shape} doesn't fit"));
    // A shape bigger than the weights must not be laid out.
    let classes = |name: &str| Ok::<_, Error>(t.tensor(name)?.dims == [s.classes as u64 + 1]);
    let (says, by) = match s.wide {
        1.. => {
            let wide = t.tensor("Net.Stem.Layers.0.BN.Bias")?.dims == [s.wide as u64];
            (classes("Out.Says.Bias")? && wide, 32)
        }
        0 => {
            let halves = u32::try_from(s.depth).ok();
            let by = halves.and_then(|d| 1usize.checked_shl(d)).unwrap_or(0);
            let mid = s.base.checked_mul(by).filter(|&mid| mid > 0 && s.depth > 0);
            let wide = t.tensor("Net.Mid.B.BN.Bias")?.dims.first().copied();
            let fits = mid.is_some_and(|mid| wide == Some(mid as u64));
            (classes("Net.Out.Bias")? && fits, by)
        }
    };
    let whole = s.side.is_multiple_of(by);
    if s.classes < 1 || !says || !whole || !(1..=MOST_SCENE_SIZE).contains(&s.side) {
        return Err(wrong());
    }
    let lay = move |tape: &mut Tape<f32>, rng: &mut Rng| lay(tape, s, rng);
    Ok(Arc::new(Outliner {
        net: Network::open(Box::new(lay), t)?,
        dots: s.side * s.side,
    }))
}

/// An opened outliner. For each dot of a photo, row by row, it answers with
/// 0 for nothing or 1 more than its label's place.
struct Outliner {
    net: Network,
    /// How many dots a photo has.
    dots: usize,
}

impl Module for Outliner {
    fn width(&self) -> usize {
        3 * self.dots
    }

    fn answers(&self) -> usize {
        self.dots
    }

    fn run(&self, rows: &[f32], out: &mut [f32]) -> Result<()> {
        let wrong = || Error::Input("answers of another size".into());
        if out.len() != questions(self.width(), rows)? * self.dots {
            return Err(wrong());
        }
        let mut rest = out;
        self.net.each(rows, &mut |y| {
            let n = y.dims().first().copied().unwrap_or(0);
            let (to, after) = std::mem::take(&mut rest)
                .split_at_mut_checked(n * self.dots)
                .ok_or_else(wrong)?;
            rest = after;
            likeliest(y, to)
        })
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn outlines_are_scored_without_the_background() {
        // Half of the first class right, the second missed, none of the
        // third anywhere.
        let said = [0, 0, 1, 1, 0, 0];
        let is = [0, 0, 1, 0, 0, 2];
        assert_eq!(things_iou(&said, &is, 4), 0.25);
        assert_eq!(things_iou(&[0; 4], &[0; 4], 3), 1.0);
        assert_eq!(things_iou(&[0; 4], &[1; 4], 3), 0.0);
    }

    #[test]
    fn an_outline_says_how_much_each_covers() {
        let labels = ["rust".to_owned(), "crack".to_owned()];
        assert_eq!(outlined(&[0.0, 1.0, 1.0, 2.0], &labels), [0.5, 0.25]);
        assert_eq!(outlined(&[], &labels), [0.0, 0.0]);
        assert_eq!(outlined(&[9.0, -1.0], &labels), [0.0, 0.0]);
    }

    #[test]
    fn a_shape_that_isnt_the_weights_is_refused() {
        let mut t = Tensors::new();
        t.put_floats("Net.Out.Bias", &[3], &[0.0; 3]);
        t.put_floats("Net.Mid.B.BN.Bias", &[128], &[0.0; 128]);
        t.put_floats("Out.Says.Bias", &[3], &[0.0; 3]);
        t.put_floats("Net.Stem.Layers.0.BN.Bias", &[16], &[0.0; 16]);
        for shape in [
            r#"{"classes":2,"base":16,"depth":99}"#,
            r#"{"classes":2,"base":4096,"depth":3}"#,
            r#"{"classes":2000000000,"base":16,"depth":3}"#,
            r#"{"classes":2,"base":16,"depth":0}"#,
            r#"{"classes":2,"base":16,"depth":3,"side":100}"#,
            r#"{"classes":2,"base":16,"depth":3,"side":0}"#,
            r#"{"classes":2,"base":16,"depth":3,"side":80000}"#,
            r#"{"classes":2,"side":192}"#,
            r#"{"classes":2,"side":192,"wide":64}"#,
            r#"{"classes":9,"side":192,"wide":16}"#,
            r#"{"classes":2,"side":100,"wide":16}"#,
        ] {
            let e = open(shape, &t).err().unwrap().to_string();
            assert!(e.contains("doesn't fit"), "{e}");
        }
    }
}
