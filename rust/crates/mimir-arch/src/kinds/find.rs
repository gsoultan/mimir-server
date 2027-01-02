// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Finding things in photos: a small residual network scores where the centre
//! of each kind of thing lies and how big it is, as CenterNet does.

use std::sync::Arc;

use ferrostat::random::Rng;
use ferrostat::tensor::{Tape, Tensor};
use ferrostat::vision::{average_precision, Detector, TinyBackbone, DETECTOR_STRIDE};
use serde::{Deserialize, Serialize};

use super::chain::{plain, Chain, Layout, Step, Window};
use super::network::{photo_of, Net, Network};
use super::scenes::{ask, teach, Boxed, Lessons, Scored};
use crate::error::{Error, Result};
use crate::learner::{How, Learned, Learner, Watch};
use crate::media::{SCENE_PIXELS, SCENE_SIZE};
use crate::module::{questions, Module};
use crate::tensors::Tensors;

/// The most things found in one photo.
pub const FIND_TOP: usize = 20;
/// How many numbers say what one thing found is and where.
const SAYS: usize = 6;
/// The width of the residual network, as a share of the usual one.
const WIDTH: f64 = 0.25;
/// The least a thing scores to count when the model is scored.
const COUNTS: f64 = 0.05;
/// How much of a thing's true box a found one must share to be right.
const OVERLAP: f64 = 0.5;

/// How many photos it learns from at a time, and what its random choices start
/// from.
const AT_A_TIME: usize = 8;
const SEED: u64 = 11;

/// The bytes that teaching it these many kinds of thing takes at least, beside
/// the photos.
pub fn takes(labels: usize) -> usize {
    (26 << 20) + labels * (200 << 10)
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
    width: f64,
}

/// The weights of the residual network's own last layer, which a finder's
/// file has though nothing reads them.
const UNREAD: &str = "Det.Backbone.Net.Head.Linear";

/// Lays a finder out: what it makes of a photo is a grid a quarter its
/// size, of the score of each class, a width and a height, and how far
/// into its cell a thing's centre lies.
fn lay(tape: &mut Tape<f32>, s: Shape, rng: &mut Rng) -> Result<Net> {
    let mut on = Layout { tape, rng };
    let (mut body, mut from) = on.resnet("Det.Backbone.Net", s.width, false)?;
    // From a thirty-second of the photo's size back up to a quarter.
    for (i, most) in [256, 128, 64].into_iter().enumerate() {
        let to = most.min((from / 2).max(16));
        let up = Window {
            size: 4,
            step: 2,
            around: 1,
            groups: 1,
        };
        body.push((format!("Det.Up.{i}.Conv"), on.grow(from, to, up, false)?));
        body.push((format!("Det.Up.{i}.BN"), on.norm(to)?));
        body.push(plain(Step::Relu));
        from = to;
    }
    let mid = from.clamp(16, 64);
    let mut says = Vec::new();
    for (name, to) in [("Heat", s.classes), ("Size", 2), ("Offset", 2)] {
        let of = |part: &str| format!("Det.{name}.{part}");
        let last = on.look(mid, to, Window::of(1), true)?;
        if let (Step::Look { bias: Some(b), .. }, "Heat") = (&last, name) {
            // Every score starts near 0.1, so the many empty cells don't
            // swamp the first steps.
            on.tape.param_mut(*b)?.0.fill(-2.19);
        }
        says.push(vec![
            (of("A"), on.look(from, mid, Window::of(3), true)?),
            plain(Step::Relu),
            (of("B"), last),
        ]);
    }
    let head: Chain = vec![plain(Step::Beside(says))];
    let cells = (SCENE_SIZE / DETECTOR_STRIDE).pow(2);
    let answers = (s.classes + 4) * cells;
    let chain = photo_of(SCENE_SIZE, [body, head]);
    Ok(Net::of(chain, SCENE_PIXELS, answers))
}

/// Teaches a finder from photos and the boxes in them.
fn fit(b: &Boxed, epochs: usize, w: &dyn Watch) -> Result<Scored> {
    let shape = Shape {
        classes: b.labels.len(),
        width: WIDTH,
    };
    if shape.classes < 1 {
        return Err(Error::Table("no box says what it holds".into()));
    }
    b.learned_from()?;
    let mut rng = Rng::seed_from_u64(SEED);
    let mut tape = Tape::new();
    let mut net = lay(&mut tape, shape, &mut rng)?;
    // ferrostat's detector knows what to learn from boxes and how to read
    // them; the network inside this one is not used.
    let mut aside = Tape::<f32>::new();
    let inside = TinyBackbone::new(&mut aside, 3, 8, &mut rng)?;
    let judge = Detector::new(&mut aside, shape.classes, inside, &mut rng)?;
    drop(aside);
    teach(
        (&mut tape, &mut net),
        b,
        &Lessons {
            rate: 1e-3,
            at_a_time: AT_A_TIME,
            seed: SEED,
            another: &|tape| lay(tape, shape, &mut Rng::seed_from_u64(SEED)),
        },
        epochs,
        w,
        |tape, y, batch| {
            let want = judge.targets(&batch.truth, SCENE_SIZE, SCENE_SIZE)?;
            Ok(judge.loss(tape, y, &want)?)
        },
    )?;
    let mut out = Scored::default();
    b.held(AT_A_TIME, |batch| {
        tape.reset();
        let y = ask(&mut tape, &mut net, batch)?;
        let found = judge.detect(tape.value(y)?, COUNTS, FIND_TOP)?;
        out.found.extend(found);
        out.truth.extend(batch.truth.iter().cloned());
        Ok(())
    })?;
    let accuracy = match b.held {
        0 => 0.0,
        _ => average_precision(&out.found, &out.truth, shape.classes, OVERLAP),
    };
    tape.reset();
    let mut model = net.save(&tape)?;
    let from = last_channels(&model);
    model.put_floats(&format!("{UNREAD}.Weight"), &[1, from], &vec![0.0; from]);
    model.put_floats(&format!("{UNREAD}.Bias"), &[1], &[0.0]);
    out.learned = Learned {
        model: model.with_shape(serde_json::to_string(&shape)?),
        labels: b.labels.clone(),
        accuracy,
        ..Learned::default()
    };
    Ok(out)
}

/// How many channels the residual network hands on.
fn last_channels(t: &Tensors) -> usize {
    let last = t.tensor("Det.Backbone.Net.Stages.3.Layers.1.B.BN.Bias");
    last.ok()
        .and_then(|b| usize::try_from(*b.dims.first()?).ok())
        .unwrap_or(1)
}

/// Opens the finder t holds.
fn open(shape: &str, t: &Tensors) -> Result<Arc<dyn Module>> {
    let s: Shape = serde_json::from_str(shape)
        .map_err(|e| Error::Weights(format!("a finder's shape: {e}")))?;
    // A shape bigger than the weights must not be laid out.
    let classes = t.tensor("Det.Heat.B.Bias")?.dims == [s.classes as u64];
    let wide = [(64.0 * s.width).max(8.0) as u64];
    let width = t.tensor("Det.Backbone.Net.Stem.Layers.0.BN.Bias")?.dims == wide;
    if s.classes < 1 || !classes || !width {
        return Err(Error::Weights(format!(
            "a finder's shape {shape} doesn't fit"
        )));
    }
    let lay = move |tape: &mut Tape<f32>, rng: &mut Rng| lay(tape, s, rng);
    Ok(Arc::new(Finder {
        net: Network::open(Box::new(lay), t)?,
        classes: s.classes,
    }))
}

/// An opened finder. For each of the [`FIND_TOP`] likeliest things in a
/// photo it answers with its score from 0 to 1, its class, and its box's
/// left, top, width and height as shares of the photo, surest first.
struct Finder {
    net: Network,
    classes: usize,
}

impl Module for Finder {
    fn width(&self) -> usize {
        SCENE_PIXELS
    }

    fn answers(&self) -> usize {
        FIND_TOP * SAYS
    }

    fn run(&self, rows: &[f32], out: &mut [f32]) -> Result<()> {
        if out.len() != questions(SCENE_PIXELS, rows)? * self.answers() {
            return Err(Error::Input("answers of another size".into()));
        }
        let mut photos = out.chunks_exact_mut(self.answers());
        self.net.each(rows, &mut |y: &Tensor<f32>| {
            let [n, channels, high, wide] = *y.dims() else {
                return Err(Error::Input("not a grid of scores".into()));
            };
            let one = channels * high * wide;
            for (grid, out) in y.data().chunks_exact(one.max(1)).take(n).zip(&mut photos) {
                likeliest(grid, self.classes, (high, wide), out);
            }
            Ok(())
        })
    }
}

/// Reads the likeliest things out of what a finder made of one photo: the
/// cells whose score for a class nothing next to them beats.
fn likeliest(grid: &[f32], classes: usize, (high, wide): (usize, usize), out: &mut [f32]) {
    out.fill(0.0);
    let cells = high * wide;
    let (scores, rest) = grid.split_at((classes * cells).min(grid.len()));
    let mut best: Vec<(f32, usize)> = vec![(0.0, 0); cells];
    let mut heat = Vec::with_capacity(cells);
    for (class, logits) in scores.chunks_exact(cells.max(1)).enumerate() {
        heat.clear();
        heat.extend(logits.iter().map(|&v| 1.0 / (1.0 + (-v).exp())));
        for (i, (&score, best)) in heat.iter().zip(&mut best).enumerate() {
            if score > best.0 && is_peak(&heat, i, (high, wide)) {
                *best = (score, class);
            }
        }
    }
    let mut order: Vec<usize> = (0..cells).collect();
    let score = |i: usize| best.get(i).copied().unwrap_or_default();
    order.sort_by(|&a, &b| score(b).0.total_cmp(&score(a).0));
    let of = |what: usize, cell: usize| rest.get(what * cells + cell).copied().unwrap_or(0.0);
    for (&cell, says) in order.iter().zip(out.as_chunks_mut::<SAYS>().0) {
        let (score, class) = score(cell);
        let (w, h) = (of(0, cell).max(0.0), of(1, cell).max(0.0));
        let x = (cell % wide) as f32 + of(2, cell);
        let y = (cell / wide) as f32 + of(3, cell);
        let (gw, gh) = (wide as f32, high as f32);
        *says = [
            score,
            class as f32,
            (x - w * 0.5) / gw,
            (y - h * 0.5) / gh,
            w / gw,
            h / gh,
        ];
    }
}

/// Whether no cell around the i-th one scores more than it.
fn is_peak(heat: &[f32], i: usize, (high, wide): (usize, usize)) -> bool {
    let near = |at: usize, most: usize| at.saturating_sub(1)..(at + 2).min(most);
    let score = heat.get(i).copied().unwrap_or(0.0);
    let (x, y) = (i % wide, i / wide);
    near(y, high).all(|y| {
        let row = near(x, wide);
        heat.get(y * wide + row.start..y * wide + row.end)
            .is_some_and(|row| row.iter().all(|&v| v <= score))
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn the_likeliest_things_are_the_peaks() {
        // Two classes on a grid of 4 by 4: a peak of the second class at
        // (1, 2), beside a lower cell, and one of the first at (3, 0).
        let mut grid = vec![-9.0f32; 6 * 16];
        grid[16 + 2 * 4 + 1] = 2.0;
        grid[16 + 2 * 4 + 2] = 1.0;
        grid[3] = 0.0;
        let set = |grid: &mut Vec<f32>, what: usize, cell: usize, v: f32| {
            grid[(2 + what) * 16 + cell] = v;
        };
        for (what, v) in [2.0, 1.0, 0.5, 0.5].into_iter().enumerate() {
            set(&mut grid, what, 9, v);
            set(&mut grid, what, 3, -v);
        }
        let mut out = vec![1.0; FIND_TOP * SAYS];
        likeliest(&grid, 2, (4, 4), &mut out);
        let sure = 1.0 / (1.0 + (-2.0f32).exp());
        assert_eq!(out[..6], [sure, 1.0, 0.125, 0.5, 0.5, 0.25]);
        // A size below 0 is none.
        assert_eq!(out[6..12], [0.5, 0.0, 0.625, -0.125, 0.0, 0.0]);
        // The grid has fewer cells than things asked for.
        assert!(out[16 * SAYS..].iter().all(|&v| v == 0.0));
    }

    #[test]
    fn a_shape_that_isnt_the_weights_is_refused() {
        let mut t = Tensors::new();
        t.put_floats("Det.Heat.B.Bias", &[2], &[0.0; 2]);
        t.put_floats("Det.Backbone.Net.Stem.Layers.0.BN.Bias", &[16], &[0.0; 16]);
        for shape in [
            r#"{"classes":9000000000,"width":0.25}"#,
            r#"{"classes":2,"width":1e9}"#,
            r#"{"classes":2,"width":-1}"#,
            r#"{"classes":0,"width":0.25}"#,
            "{",
        ] {
            assert!(open(shape, &t).is_err(), "{shape}");
        }
    }
}
