// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Finding things in photos: a residual network scores where the middle of each
//! kind of thing lies, and says how far its edges are from there. It learns
//! that from every cell around the middle, as TTFNet does, and either starts
//! from nothing and is small, or from a ready-made network that knows how
//! things look already.
//!
//! Models from before learned it from the middle alone, as CenterNet does, on
//! smaller photos, and with what the network sees at the smallest size only.
//! They are still read.

use std::sync::Arc;

use ferrostat::random::Rng;
use ferrostat::tensor::{Tape, Tensor};
use ferrostat::vision::{average_precision, BBox, Detection};
use serde::{Deserialize, Serialize};

use super::around::{Aims, EDGES, STRIDE};
use super::chain::{plain, Chain, Layout, Step, Window};
use super::network::{Net, Network};
use super::ready::{eyes, start, WIDE};
use super::scenes::{ask, kept, teach, Boxed, Lessons, Scored};
use crate::error::{Error, Result};
use crate::learner::{How, Learned, Learner, Watch};
use crate::media::{MOST_SCENE_SIZE, SCENE_SIZE};
use crate::module::{questions, Module};
use crate::tensors::Tensors;

/// The most things found in one photo, and by a model from before.
pub const FIND_TOP: usize = 100;
const BEFORE_TOP: usize = 20;
/// How many numbers say what one thing found is and where.
const SAYS: usize = 6;
/// How wide the residual network is that starts from nothing, as a share of the
/// usual one.
const WIDTH: f64 = 0.5;
/// The least a thing scores to count when the model is scored.
const COUNTS: f32 = 0.05;
/// How much of a thing's true box a found one must share to be right.
const OVERLAP: f64 = 0.5;

/// How many photos it learns from at a time, and how many when it starts from a
/// ready-made network, which learns more from each.
const AT_A_TIME: usize = 8;
const READY_AT_A_TIME: usize = 4;
/// What its random choices start from.
const SEED: u64 = 11;

/// The bytes that teaching it these many kinds of thing takes at least, beside
/// the photos, from nothing or from a ready-made network.
pub fn takes(labels: usize, ready: bool) -> usize {
    let itself = if ready { 266 << 20 } else { 81 << 20 };
    itself + labels * (380 << 10)
}

pub static FINDER: Learner = Learner {
    how: How::Boxes(fit),
    build: open,
    merge: None,
    holds_back: false,
};

/// The shape of a finder, as the file notes it.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
struct Shape {
    classes: usize,
    /// How wide the residual network is, as a share of the usual one.
    width: f64,
    /// How many dots each way the photos have that it reads; 0 for a model from
    /// before.
    #[serde(default)]
    side: usize,
}

impl Shape {
    fn before(self) -> bool {
        self.side == 0
    }

    /// How many channels the residual network sees a photo in first.
    fn wide(self) -> usize {
        (WIDE as f64 * self.width).max(8.0) as usize
    }

    /// How many dots each way the photos have that it reads.
    fn sees(self) -> usize {
        match self.before() {
            true => SCENE_SIZE,
            false => self.side,
        }
    }

    /// The most things it answers with.
    fn top(self) -> usize {
        match self.before() {
            true => BEFORE_TOP,
            false => FIND_TOP,
        }
    }
}

/// Lays a finder out: what it makes of a photo is a grid a quarter its size,
/// of the score of each class and how far the edges of the thing there are.
fn lay(tape: &mut Tape<f32>, s: Shape, rng: &mut Rng) -> Result<Net> {
    let mut on = Layout { tape, rng };
    let all = match s.before() {
        true => {
            let (mut all, from) = eyes_before(&mut on, s.width)?;
            all.push(plain(says_before(&mut on, from, s.classes)?));
            all
        }
        false => {
            let (mut all, from) = eyes(&mut on, s.side, s.wide())?;
            let look = Window::of(3);
            all.extend(on.filter("Det.Look", (from, from), look, Some(Step::Relu))?);
            let heat = heat(&mut on, from, s.classes)?;
            let edges = on.look(from, EDGES, Window::of(1), true)?;
            let edges = ("Det.Edges.B".to_owned(), edges);
            all.push(plain(Step::Beside(vec![vec![heat], vec![edges]])));
            all
        }
    };
    let cells = (s.sees() / STRIDE).pow(2);
    Ok(Net::of(
        all,
        3 * s.sees() * s.sees(),
        (s.classes + EDGES) * cells,
    ))
}

/// What a finder from before looks at a photo with: a residual network, whose
/// view at a thirty-second of the photo's size is grown back to a quarter.
fn eyes_before(on: &mut Layout<'_>, width: f64) -> Result<(Chain, usize)> {
    let mut out = vec![plain(Step::Photo(SCENE_SIZE))];
    let (body, mut from) = on.resnet("Det.Backbone.Net", width, false)?;
    out.extend(body);
    for (i, most) in [256, 128, 64].into_iter().enumerate() {
        let to = most.min((from / 2).max(16));
        let up = Window {
            size: 4,
            step: 2,
            around: 1,
            groups: 1,
        };
        out.push((format!("Det.Up.{i}.Conv"), on.grow(from, to, up, false)?));
        out.push((format!("Det.Up.{i}.BN"), on.norm(to)?));
        out.push(plain(Step::Relu));
        from = to;
    }
    Ok((out, from))
}

/// The score of each class at every cell.
fn heat(on: &mut Layout<'_>, from: usize, classes: usize) -> Result<(String, Step)> {
    let last = on.look(from, classes, Window::of(1), true)?;
    if let Step::Look { bias: Some(b), .. } = &last {
        // Every score starts near 0.1, so the many empty cells don't swamp the
        // first steps.
        on.tape.param_mut(*b)?.0.fill(-2.19);
    }
    Ok(("Det.Heat.B".to_owned(), last))
}

/// What a finder from before says of each cell: the score of each class, a
/// width and a height, and how far into the cell a thing's middle lies.
fn says_before(on: &mut Layout<'_>, from: usize, classes: usize) -> Result<Step> {
    let mid = from.clamp(16, 64);
    let mut says = Vec::new();
    for (name, to) in [("Heat", 0), ("Size", 2), ("Offset", 2)] {
        let first = on.look(from, mid, Window::of(3), true)?;
        let last = match to {
            0 => heat(on, mid, classes)?,
            to => {
                let last = on.look(mid, to, Window::of(1), true)?;
                (format!("Det.{name}.B"), last)
            }
        };
        let first = (format!("Det.{name}.A"), first);
        says.push(vec![first, plain(Step::Relu), last]);
    }
    Ok(Step::Beside(says))
}

/// Teaches a finder from photos and the boxes in them.
fn fit(b: &Boxed, epochs: usize, w: &dyn Watch) -> Result<Scored> {
    let shape = Shape {
        classes: b.labels.len(),
        width: match b.start {
            Some(_) => 1.0,
            None => WIDTH,
        },
        side: b.side,
    };
    if shape.classes < 1 {
        return Err(Error::Table("no box says what it holds".into()));
    }
    if b.side < 2 * STRIDE || !b.side.is_multiple_of(32) {
        return Err(Error::Table("photos of a size it can't halve".into()));
    }
    b.learned_from()?;
    let another = |tape: &mut Tape<f32>| lay(tape, shape, &mut Rng::seed_from_u64(SEED));
    let mut tape = Tape::new();
    let mut net = another(&mut tape)?;
    if let Some(known) = &b.start {
        start(&mut net, &mut tape, known)?;
    }
    let at_a_time = match b.start {
        Some(_) => READY_AT_A_TIME,
        None => AT_A_TIME,
    };
    teach(
        (&mut tape, &mut net),
        b,
        &Lessons {
            rate: 1e-3,
            at_a_time,
            seed: SEED,
            another: &another,
        },
        epochs,
        w,
        |tape, y, batch| Aims::new(&batch.truth, shape.classes, b.side).off(tape, y),
    )?;
    let (model, (accuracy, (found, truth))) = kept((&mut tape, &mut net), b, |tape, net| {
        let (found, truth) = looked(tape, net, b, shape)?;
        let accuracy = match b.held {
            0 => 0.0,
            _ => average_precision(&found, &truth, shape.classes, OVERLAP),
        };
        Ok((accuracy, (accuracy, (found, truth))))
    })?;
    Ok(Scored {
        learned: Learned {
            model: model.with_shape(serde_json::to_string(&shape)?),
            labels: b.labels.clone(),
            accuracy,
            ..Learned::default()
        },
        found,
        truth,
    })
}

/// Things found in some photos, and things that are there.
type Both = (Vec<Vec<Detection>>, Vec<Vec<Detection>>);

/// What net finds in the photos kept aside, and what is there.
fn looked(tape: &mut Tape<f32>, net: &mut Net, b: &Boxed, s: Shape) -> Result<Both> {
    let (mut found, mut truth) = (Vec::new(), Vec::new());
    b.held(AT_A_TIME, |batch| {
        tape.reset();
        let y = ask(tape, net, batch)?;
        let y = tape.value(y)?.data();
        let mut out = vec![0.0; s.top() * SAYS];
        for grid in y.chunks_exact((y.len() / batch.n.max(1)).max(1)) {
            likeliest(grid, s, &mut out);
            let things = out.as_chunks::<SAYS>().0.iter();
            let things = things.filter(|of| of[0] >= COUNTS).map(|of| {
                let [score, class, x, y, w, h] = of.map(f64::from);
                let bbox = [x, y, x + w, y + h].map(|v| v * b.side as f64);
                let [x1, y1, x2, y2] = bbox;
                Detection {
                    bbox: BBox::new(x1, y1, x2, y2),
                    class: class as usize,
                    score,
                }
            });
            found.push(things.collect());
        }
        truth.extend(batch.truth.iter().cloned());
        Ok(())
    })?;
    tape.reset();
    Ok((found, truth))
}

/// Opens the finder t holds.
fn open(shape: &str, t: &Tensors) -> Result<Arc<dyn Module>> {
    let s: Shape = serde_json::from_str(shape)
        .map_err(|e| Error::Weights(format!("a finder's shape: {e}")))?;
    // A shape bigger than the weights must not be laid out.
    let classes = t.tensor("Det.Heat.B.Bias")?.dims == [s.classes as u64];
    let first = match s.before() {
        true => "Det.Backbone.Net.Stem.Layers.0.BN.Bias",
        false => "Net.Stem.Layers.0.BN.Bias",
    };
    let width = t.tensor(first)?.dims == [s.wide() as u64];
    let side = s.side.is_multiple_of(32) && s.side <= MOST_SCENE_SIZE;
    if s.classes < 1 || !classes || !width || !side {
        return Err(Error::Weights(format!(
            "a finder's shape {shape} doesn't fit"
        )));
    }
    let lay = move |tape: &mut Tape<f32>, rng: &mut Rng| lay(tape, s, rng);
    Ok(Arc::new(Finder {
        net: Network::open(Box::new(lay), t)?,
        shape: s,
    }))
}

/// An opened finder. For each of the likeliest things in a photo, as many as
/// [`Shape::top`], it answers with its score from 0 to 1, its class, and its
/// box's left, top, width and height as shares of the photo, surest first.
struct Finder {
    net: Network,
    shape: Shape,
}

impl Module for Finder {
    fn width(&self) -> usize {
        self.net.width()
    }

    fn answers(&self) -> usize {
        self.shape.top() * SAYS
    }

    fn run(&self, rows: &[f32], out: &mut [f32]) -> Result<()> {
        if out.len() != questions(self.width(), rows)? * self.answers() {
            return Err(Error::Input("answers of another size".into()));
        }
        let mut photos = out.chunks_exact_mut(self.answers());
        self.net.each(rows, &mut |y: &Tensor<f32>| {
            let [n, channels, high, wide] = *y.dims() else {
                return Err(Error::Input("not a grid of scores".into()));
            };
            let one = channels * high * wide;
            for (grid, out) in y.data().chunks_exact(one.max(1)).take(n).zip(&mut photos) {
                likeliest(grid, self.shape, out);
            }
            Ok(())
        })
    }
}

/// Reads the likeliest things out of what a finder made of one photo: the
/// cells whose score for a class nothing next to them beats.
fn likeliest(grid: &[f32], s: Shape, out: &mut [f32]) {
    out.fill(0.0);
    let side = s.sees() / STRIDE;
    let cells = side * side;
    let (scores, rest) = grid.split_at((s.classes * cells).min(grid.len()));
    let mut best: Vec<(f32, usize)> = vec![(0.0, 0); cells];
    let mut heat = Vec::with_capacity(cells);
    for (class, logits) in scores.chunks_exact(cells.max(1)).enumerate() {
        heat.clear();
        heat.extend(logits.iter().map(|&v| 1.0 / (1.0 + (-v).exp())));
        for (i, (&score, best)) in heat.iter().zip(&mut best).enumerate() {
            if score > best.0 && is_peak(&heat, i, side) {
                *best = (score, class);
            }
        }
    }
    let mut order: Vec<usize> = (0..cells).collect();
    let score = |i: usize| best.get(i).copied().unwrap_or_default();
    order.sort_by(|&a, &b| score(b).0.total_cmp(&score(a).0));
    for (&cell, says) in order.iter().zip(out.as_chunks_mut::<SAYS>().0) {
        let of = |what: usize| rest.get(what * cells + cell).copied().unwrap_or(0.0);
        let (x, y) = ((cell % side) as f32, (cell / side) as f32);
        let [left, top, wide, high] = match s.before() {
            true => {
                let (w, h) = (of(0).max(0.0), of(1).max(0.0));
                [x + of(2) - w * 0.5, y + of(3) - h * 0.5, w, h]
            }
            false => {
                let [l, t, r, b] = [of(0), of(1), of(2), of(3)].map(f32::exp);
                [x + 0.5 - l, y + 0.5 - t, l + r, t + b]
            }
        }
        .map(|v| v / side as f32);
        let (score, class) = score(cell);
        *says = [score, class as f32, left, top, wide, high];
    }
}

/// Whether no cell around the i-th one scores more than it.
fn is_peak(heat: &[f32], i: usize, side: usize) -> bool {
    let near = |at: usize| at.saturating_sub(1)..(at + 2).min(side);
    let score = heat.get(i).copied().unwrap_or(0.0);
    let (x, y) = (i % side, i / side);
    near(y).all(|y| {
        let row = near(x);
        heat.get(y * side + row.start..y * side + row.end)
            .is_some_and(|row| row.iter().all(|&v| v <= score))
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    /// A finder of two kinds of thing that started from nothing.
    fn two(side: usize) -> Shape {
        Shape {
            classes: 2,
            width: 0.25,
            side,
        }
    }

    /// What a finder makes of a photo with a thing of the second kind at (1, 2),
    /// beside a lower score, and one of the first at (3, 0), on a grid so many
    /// cells wide. `says` is what it says of where the edges of the first lie.
    fn grid(side: usize, says: [f32; 4]) -> Vec<f32> {
        let cells = side * side;
        let (first, second) = (2 * side + 1, 3);
        let mut grid = vec![-9.0; 6 * cells];
        grid[cells + first] = 2.0;
        grid[cells + first + 1] = 1.0;
        grid[second] = 0.0;
        for (what, v) in says.into_iter().enumerate() {
            grid[(2 + what) * cells + first] = v;
            grid[(2 + what) * cells + second] = -v;
        }
        grid
    }

    #[test]
    fn the_likeliest_things_are_the_peaks() {
        let s = two(16);
        // Its edges are 1, 2, 1 and 4 cells from the middle of its own.
        let says = [0.0, 2f32.ln(), 0.0, 4f32.ln()];
        let mut out = vec![1.0; s.top() * SAYS];
        likeliest(&grid(4, says), s, &mut out);
        let sure = 1.0 / (1.0 + (-2.0f32).exp());
        let near = |said: &[f32], want: [f32; 6]| {
            let all = said.iter().zip(&want);
            assert!(
                all.clone().all(|(a, b)| (a - b).abs() < 1e-6),
                "{said:?}, not {want:?}"
            );
        };
        near(&out[..6], [sure, 1.0, 0.125, 0.125, 0.5, 1.5]);
        near(&out[6..12], [0.5, 0.0, 0.625, 0.0, 0.5, 0.1875]);
        // The grid has fewer cells than things asked for.
        assert!(out[16 * SAYS..].iter().all(|&v| v == 0.0));
    }

    #[test]
    fn a_finder_from_before_says_how_large_a_thing_is() {
        let s = two(0);
        assert_eq!((s.sees(), s.top()), (128, 20));
        let mut out = vec![1.0; s.top() * SAYS];
        likeliest(&grid(32, [16.0, 8.0, 0.5, 0.5]), s, &mut out);
        let sure = 1.0 / (1.0 + (-2.0f32).exp());
        assert_eq!(out[..6], [sure, 1.0, -6.5 / 32.0, -1.5 / 32.0, 0.5, 0.25]);
        // A size below 0 is none.
        assert_eq!(out[6..12], [0.5, 0.0, 2.5 / 32.0, -0.5 / 32.0, 0.0, 0.0]);
    }

    #[test]
    fn a_shape_that_isnt_the_weights_is_refused() {
        let mut t = Tensors::new();
        t.put_floats("Det.Heat.B.Bias", &[2], &[0.0; 2]);
        for net in ["Det.Backbone.Net", "Net"] {
            t.put_floats(&format!("{net}.Stem.Layers.0.BN.Bias"), &[16], &[0.0; 16]);
        }
        for shape in [
            r#"{"classes":9000000000,"width":0.25}"#,
            r#"{"classes":2,"width":1e9}"#,
            r#"{"classes":2,"width":-1}"#,
            r#"{"classes":0,"width":0.25}"#,
            r#"{"classes":2,"width":0.25,"side":100}"#,
            r#"{"classes":2,"width":0.25,"side":3200000}"#,
            r#"{"classes":2,"width":1,"side":192}"#,
            "{",
        ] {
            assert!(open(shape, &t).is_err(), "{shape}");
        }
    }
}
