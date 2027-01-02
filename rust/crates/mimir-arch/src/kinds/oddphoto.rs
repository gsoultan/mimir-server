// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Spotting the odd photo: a small autoencoder learns from good photos alone
//! to squeeze each one through a narrow middle and draw it again. It draws
//! what it has seen well and anything else badly, so a photo it draws badly
//! somewhere is unlike the good ones there: a scratch, a stain, a missing
//! part.
//!
//! A photo's answer is its chance of being [`NORMAL`] and of being [`ODD`].
//! How badly a photo is drawn is the worst of the averages of the squared
//! errors over small windows of it, so a small flaw counts as much as a big
//! one does. The error at which a photo turns odd is learned from good
//! photos kept aside, or, when there are bad photos too, from both.

use std::sync::Arc;

use ferrostat::nn::{optim::Optimizer, Module as Layered};
use ferrostat::random::Rng;
use ferrostat::tensor::{Pool2d, Tape, Tensor, Var};
use mimir_data::gorand::{Pcg, Rand};
use serde::{Deserialize, Serialize};

use super::chain::{Chain, Layout, Step, Window};
use super::network::{photo_of, Net, Network};
use crate::answer::NORMAL;
use crate::error::{Error, Result};
use crate::learner::{go_on, How, Learner, Made, Shot, Watch};
use crate::media::{PHOTO_PIXELS, PHOTO_SIZE};
use crate::module::{questions, Module};
use crate::tensors::Tensors;

/// What a photo unlike the good ones is called.
pub const ODD: &str = "odd";

/// The names a folder of good photos goes by, as well as [`NORMAL`].
const GOOD: [&str; 7] = ["normal", "good", "ok", "okay", "pass", "fine", "clean"];

/// The fewest good photos it learns from.
pub const FEWEST: usize = 10;

/// How many dots a side the windows are that a photo's errors are averaged
/// over, and how far apart they are.
const WINDOW: usize = 8;
const WINDOW_STEP: usize = 4;

/// How many steps it learns in all, about, and from how many photos at a
/// time.
const STEPS: usize = 1500;
const AT_A_TIME: usize = 16;
const RATE: f64 = 2e-3;
/// The bytes learning takes beside the photos, however many there are, as
/// measured.
pub const TAKES: usize = 52 << 20;
const SEED: u64 = 23;

/// Of every so many good photos, one is kept aside to learn what errors
/// good photos have, when there are enough.
const ASIDE_EVERY: usize = 6;
const ASIDE_FROM: usize = 24;

/// How many spreads above the errors of good photos a photo's is before it
/// is as likely odd as not, when no bad photos say where.
const SPREADS: f64 = 3.0;

pub static ODD_PHOTO: Learner = Learner {
    how: How::Photos(fit),
    build: open,
    merge: None,
    holds_back: false,
};

/// Which of labels, folders' names, holds the good photos: the only one,
/// or the one named [`NORMAL`] or like it. None when none does.
pub fn good_folder(labels: &[String]) -> Option<usize> {
    if let [_] = labels {
        return Some(0);
    }
    let good = |l: &String| {
        let l = l.trim().to_lowercase();
        GOOD.iter().any(|g| l == *g || l == format!("{g} photos"))
    };
    let mut found = labels.iter().enumerate().filter(|(_, l)| good(l));
    match (found.next(), found.next()) {
        (Some((i, _)), None) => Some(i),
        _ => None,
    }
}

/// The shape of an autoencoder, and where its errors turn a photo odd.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
struct Shape {
    /// The channels of the first level; each level down has twice as
    /// many.
    base: usize,
    /// The channels of its narrow middle, a sixth of a photo's side a
    /// side.
    middle: usize,
    /// The error at which a photo is as likely odd as not.
    at: f64,
    /// How fast the chance of being odd grows with the error past it.
    spread: f64,
}

const BASE: usize = 16;
const MIDDLE: usize = 8;
/// How many times it halves a photo's side on the way down.
const DEPTH: usize = 3;

/// Lays an autoencoder out: a photo in, a photo out, as numbers from -2 to
/// 2.
fn lay(tape: &mut Tape<f32>, s: Shape, rng: &mut Rng) -> Result<Net> {
    let mut on = Layout { tape, rng };
    let look = Window::of(3);
    let mut body: Chain = Vec::new();
    let mut from = 3;
    for i in 0..DEPTH {
        let wide = s.base << i;
        body.extend(on.filter(
            &format!("Net.Down.{i}"),
            (from, wide),
            look,
            Some(Step::Relu),
        )?);
        body.push((String::new(), Step::Largest(Pool2d::new(2))));
        from = wide;
    }
    let one = Window::of(1);
    body.extend(on.filter("Net.Middle", (from, s.middle), one, Some(Step::Relu))?);
    from = s.middle;
    let double = Window {
        size: 2,
        step: 2,
        around: 0,
        groups: 1,
    };
    for i in (0..DEPTH).rev() {
        let wide = s.base << i;
        body.push((
            format!("Net.Up.{i}.Grow"),
            on.grow(from, wide, double, true)?,
        ));
        body.push((String::new(), Step::Relu));
        body.extend(on.filter(&format!("Net.Up.{i}"), (wide, wide), look, Some(Step::Relu))?);
        from = wide;
    }
    let last = on.look(from, 3, look, true)?;
    let chain = photo_of(PHOTO_SIZE, [body, vec![("Net.Out".to_owned(), last)]]);
    Ok(Net::of(chain, PHOTO_PIXELS, PHOTO_PIXELS))
}

/// Learns from the good ones of these photos, those of class 0, and how badly
/// it draws good photos and bad ones. They stay the bytes they are until their
/// turn comes, a quarter of what they take as numbers.
fn fit(photos: &[Shot<'_>], w: &dyn Watch) -> Result<Made> {
    if photos.iter().any(|(dots, _)| dots.len() != PHOTO_PIXELS) {
        return Err(Error::Table("Spot the odd photo learns from photos".into()));
    }
    let (good, bad): (Vec<Shot<'_>>, Vec<Shot<'_>>) = photos.iter().partition(|p| p.1 == 0);
    if good.len() < FEWEST {
        return Err(Error::Table(format!(
            "only {} good photos to learn from; at least {FEWEST} are needed",
            good.len()
        )));
    }
    let (learn, aside) = set_aside(&good);
    let mut shape = Shape {
        base: BASE,
        middle: MIDDLE,
        at: 0.0,
        spread: 1.0,
    };
    let mut tape = Tape::new();
    let mut net = lay(&mut tape, shape, &mut Rng::seed_from_u64(SEED))?;
    teach(&mut tape, &mut net, learn, w)?;
    let mut errors = |photos: &[Shot<'_>]| -> Result<Vec<f64>> {
        let mut out = Vec::with_capacity(photos.len());
        for part in photos.chunks(AT_A_TIME) {
            go_on(w)?;
            let x = numbers(part);
            tape.reset();
            let y = drawn(&mut tape, &mut net, &x, part.len())?;
            out.extend(worst(&x, tape.value(y)?.data()));
        }
        Ok(out)
    };
    let usual = errors(aside.unwrap_or(learn))?;
    let odd = errors(&bad)?;
    (shape.at, shape.spread) = line(&usual, &odd, aside.is_none());
    tape.reset();
    Ok(net.save(&tape)?.with_shape(serde_json::to_string(&shape)?))
}

/// The good photos to learn from, and those kept aside to see what errors
/// good photos have; None when there are too few to keep any aside.
fn set_aside<'a, 'b>(good: &'b [Shot<'a>]) -> (&'b [Shot<'a>], Option<&'b [Shot<'a>]>) {
    if good.len() < ASIDE_FROM {
        return (good, None);
    }
    let keep = good.len() / ASIDE_EVERY;
    let (learn, aside) = good.split_at(good.len() - keep);
    (learn, Some(aside))
}

/// Teaches net to draw these photos again.
fn teach(tape: &mut Tape<f32>, net: &mut Net, photos: &[Shot<'_>], w: &dyn Watch) -> Result<()> {
    let batches = photos.len().div_ceil(AT_A_TIME).max(1);
    let epochs = STEPS.div_ceil(batches).clamp(4, 200);
    let total = epochs * batches;
    let mut opt = Optimizer::adam(RATE).clip_grad_norm(10.0);
    let mut r = Rand::new(Pcg::new(SEED, photos.len() as u64));
    let mut order = photos.to_vec();
    let mut done = 0;
    net.set_training(true);
    for _ in 0..epochs {
        r.shuffle(&mut order);
        for part in order.chunks(AT_A_TIME) {
            go_on(w)?;
            let mut x = numbers(part);
            if r.int_n(2) == 1 {
                flip(&mut x);
            }
            tape.reset();
            let y = drawn(tape, net, &x, part.len())?;
            let off = off(tape, y, &x, part.len())?;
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

/// The dots of these photos, from 0 to 1, end to end.
fn numbers(photos: &[Shot<'_>]) -> Vec<f32> {
    let dots = photos.iter().flat_map(|(dots, _)| *dots);
    dots.map(|&v| f32::from(v) / 255.0).collect()
}

/// Turns every photo of x left to right.
fn flip(x: &mut [f32]) {
    for row in x.as_chunks_mut::<PHOTO_SIZE>().0 {
        row.reverse();
    }
}

/// What net draws of n photos x.
fn drawn(tape: &mut Tape<f32>, net: &mut Net, x: &[f32], n: usize) -> Result<Var> {
    let x = tape.input_slice(&[n, PHOTO_PIXELS], x)?;
    let y = net.forward(tape, x)?;
    Ok(tape.reshape(y, &[n, PHOTO_PIXELS])?)
}

/// How far what was drawn, y, is from the photos x: the average squared
/// error, in the numbers the network reads.
fn off(tape: &mut Tape<f32>, y: Var, x: &[f32], n: usize) -> Result<Var> {
    let is: Vec<f32> = x.iter().map(|&v| read_as(v)).collect();
    let is = tape.input_slice(&[n, PHOTO_PIXELS], &is)?;
    let gap = tape.sub(y, is)?;
    let gap = tape.square(gap)?;
    Ok(tape.mean_all(gap)?)
}

/// A dot from 0 to 1 as the network reads it, from -2 to 2.
fn read_as(v: f32) -> f32 {
    (v - 0.5) * 4.0
}

/// How badly each photo of x was drawn in y: the worst window's average
/// squared error, over its three colours.
fn worst(x: &[f32], y: &[f32]) -> Vec<f64> {
    let side = PHOTO_SIZE;
    let dots = side * side;
    let photos = x
        .as_chunks::<PHOTO_PIXELS>()
        .0
        .iter()
        .zip(y.as_chunks::<PHOTO_PIXELS>().0);
    let mut out = Vec::new();
    let mut gap = vec![0.0f64; dots];
    for (x, y) in photos {
        gap.fill(0.0);
        for (x, y) in x.chunks_exact(dots).zip(y.chunks_exact(dots)) {
            for ((g, &x), &y) in gap.iter_mut().zip(x).zip(y) {
                let e = f64::from(y - read_as(x));
                *g += e * e / 3.0;
            }
        }
        let mut most = 0.0f64;
        let mut top = 0;
        while top + WINDOW <= side {
            let mut left = 0;
            while left + WINDOW <= side {
                let mut sum = 0.0;
                for r in top..top + WINDOW {
                    let row = gap.get(r * side + left..r * side + left + WINDOW);
                    sum += row.unwrap_or_default().iter().sum::<f64>();
                }
                most = most.max(sum / (WINDOW * WINDOW) as f64);
                left += WINDOW_STEP;
            }
            top += WINDOW_STEP;
        }
        out.push(most);
    }
    out
}

/// Where errors turn a photo odd, and how fast: from the errors of good
/// photos alone, a few spreads above theirs, or where good and bad ones
/// part best. learned says the good ones were learned from, so their
/// errors are lower than a new good photo's would be.
fn line(usual: &[f64], odd: &[f64], learned: bool) -> (f64, f64) {
    let n = usual.len().max(1) as f64;
    let mean = usual.iter().sum::<f64>() / n;
    let var = usual.iter().map(|e| (e - mean) * (e - mean)).sum::<f64>() / n;
    let spread = var.sqrt().max(mean * 0.05).max(1e-6);
    let spread = if learned { spread * 1.5 } else { spread };
    let alone = mean + SPREADS * spread;
    if odd.is_empty() {
        return (alone, spread);
    }
    // Where the share of good photos under the line and of bad ones above
    // it, on average, is the highest.
    let mut all: Vec<f64> = usual.iter().chain(odd).copied().collect();
    all.sort_by(f64::total_cmp);
    let rate = |at: f64| {
        let good = usual.iter().filter(|&&e| e < at).count() as f64 / n;
        let bad = odd.iter().filter(|&&e| e >= at).count() as f64 / odd.len() as f64;
        good + bad
    };
    let mut best = (rate(alone), alone);
    for pair in all.windows(2) {
        if let [a, b] = pair {
            let at = (a + b) / 2.0;
            let r = rate(at);
            if r > best.0 {
                best = (r, at);
            }
        }
    }
    (best.1, spread)
}

/// The chance a photo drawn with this error is odd.
fn chance(s: &Shape, error: f64) -> f64 {
    let z = 2.0 * (error - s.at) / s.spread.max(1e-9);
    1.0 / (1.0 + (-z).exp())
}

/// Opens the autoencoder t holds.
fn open(shape: &str, t: &Tensors) -> Result<Arc<dyn Module>> {
    let s: Shape = serde_json::from_str(shape)
        .map_err(|e| Error::Weights(format!("an odd photo spotter's shape: {e}")))?;
    let wrong = || {
        Error::Weights(format!(
            "an odd photo spotter's shape {{Base:{} Middle:{}}} doesn't fit",
            s.base, s.middle
        ))
    };
    if s.base < 1 || s.middle < 1 || !s.at.is_finite() || s.spread.is_nan() || s.spread <= 0.0 {
        return Err(wrong());
    }
    // A shape bigger than the weights must not be laid out.
    let deepest = (s.base as u64).checked_mul(1 << (DEPTH - 1));
    if t.tensor("Net.Middle.BN.Bias")?.dims != [s.middle as u64]
        || t.tensor("Net.Down.2.BN.Bias")?.dims.first().copied() != deepest
    {
        return Err(wrong());
    }
    let lay = move |tape: &mut Tape<f32>, rng: &mut Rng| lay(tape, s, rng);
    Ok(Arc::new(OddPhoto {
        net: Network::open(Box::new(lay), t)?,
        shape: s,
    }))
}

/// An opened autoencoder. It answers a photo with its chance of being
/// normal, then of being odd.
struct OddPhoto {
    net: Network,
    shape: Shape,
}

impl Module for OddPhoto {
    fn width(&self) -> usize {
        PHOTO_PIXELS
    }

    fn answers(&self) -> usize {
        2
    }

    fn run(&self, rows: &[f32], out: &mut [f32]) -> Result<()> {
        let n = questions(PHOTO_PIXELS, rows)?;
        if out.len() != n * 2 {
            return Err(Error::Input("answers of another size".into()));
        }
        let mut at = 0;
        self.net.each(rows, &mut |y: &Tensor<f32>| {
            let got = y.data().len() / PHOTO_PIXELS;
            let x = rows.get(at * PHOTO_PIXELS..(at + got) * PHOTO_PIXELS);
            let x = x.ok_or_else(|| Error::Input("answers of another size".into()))?;
            for (i, e) in worst(x, y.data()).into_iter().enumerate() {
                let p = chance(&self.shape, e) as f32;
                if let Some(two) = out.get_mut((at + i) * 2..(at + i) * 2 + 2) {
                    two.copy_from_slice(&[1.0 - p, p]);
                }
            }
            at += got;
            Ok(())
        })
    }
}

/// The labels a model of it answers with, in order.
pub fn labels() -> Vec<String> {
    vec![NORMAL.to_owned(), ODD.to_owned()]
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::learner::Watch;

    struct Quiet;
    impl Watch for Quiet {}

    /// A photo of fine stripes, shifted by k, and, with a flaw, a dark
    /// square on it at (at, at).
    fn photo(k: usize, flaw: Option<usize>) -> Vec<f32> {
        let dots = PHOTO_SIZE * PHOTO_SIZE;
        let mut x = vec![0.0; PHOTO_PIXELS];
        for c in 0..3 {
            for i in 0..dots {
                let (r, col) = (i / PHOTO_SIZE, i % PHOTO_SIZE);
                let stripe = ((r + col + k) / 4).is_multiple_of(2);
                let v = if stripe { 0.7 } else { 0.5 } + 0.05 * c as f32;
                let dark =
                    flaw.is_some_and(|a| (a..a + 6).contains(&r) && (a..a + 6).contains(&col));
                x[c * dots + i] = if dark { 0.05 } else { v };
            }
        }
        x
    }

    #[test]
    fn the_good_folder_is_the_only_one_or_the_one_named_so() {
        let l = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(good_folder(&l(&["plates"])), Some(0));
        assert_eq!(good_folder(&l(&["scratch", "Good"])), Some(1));
        assert_eq!(good_folder(&l(&["normal", "dent", "scratch"])), Some(0));
        assert_eq!(good_folder(&l(&["dent", "scratch"])), None);
        assert_eq!(good_folder(&l(&["good", "ok"])), None);
    }

    #[test]
    fn the_line_sits_where_good_and_bad_part() {
        let (at, _) = line(&[1.0, 1.1, 0.9, 1.0], &[], false);
        assert!(at > 1.1, "{at}");
        let (at, _) = line(&[1.0, 1.1, 0.9, 1.0], &[2.0, 2.2], false);
        assert!(at > 1.1 && at <= 2.0, "{at}");
    }

    #[test]
    fn a_flaw_the_good_photos_never_had_is_spotted() {
        let bytes = |k| photo(k, None).iter().map(|v| (v * 255.0) as u8).collect();
        let good: Vec<Vec<u8>> = (0..30).map(bytes).collect();
        let good: Vec<Shot<'_>> = good.iter().map(|p| (p.as_slice(), 0)).collect();
        let made = fit(&good, &Quiet).unwrap();
        let m = open(made.shape().unwrap(), &made).unwrap();
        let mut rows = photo(3, None);
        rows.extend(photo(5, Some(20)));
        let mut out = vec![0.0; 4];
        m.run(&rows, &mut out).unwrap();
        assert!(out[1] < 0.5, "a good photo scored {}", out[1]);
        assert!(out[3] > 0.5, "a flawed photo scored {}", out[3]);
        assert!((out[0] + out[1] - 1.0).abs() < 1e-6);
    }

    #[test]
    fn a_shape_that_isnt_the_weights_is_refused() {
        let mut t = Tensors::new();
        t.put_floats("Net.Middle.BN.Bias", &[8], &[0.0; 8]);
        t.put_floats("Net.Down.2.BN.Bias", &[64], &[0.0; 64]);
        for shape in [
            r#"{"base":16,"middle":9,"at":1.0,"spread":1.0}"#,
            r#"{"base":4096,"middle":8,"at":1.0,"spread":1.0}"#,
            r#"{"base":16,"middle":8,"at":1.0,"spread":0.0}"#,
        ] {
            let e = open(shape, &t).err().unwrap().to_string();
            assert!(e.contains("doesn't fit"), "{e}");
        }
    }
}
