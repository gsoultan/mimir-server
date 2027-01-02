// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Where things are, learned from every cell around the middle of each, as
//! TTFNet does (Liu et al. 2019, "Training-Time-Friendly Network for Real-Time
//! Object Detection"). To learn it from the one cell in the middle, as
//! CenterNet does, takes many times as many photos.

use ferrostat::tensor::{Tape, Var};
use ferrostat::vision::Detection;

use crate::error::Result;

/// How many dots of a photo a cell stands for each way.
pub(super) const STRIDE: usize = 4;
/// What a network says of a cell beside a score for each class: how far the
/// left, the top, the right and the bottom of the thing there are from the
/// cell's middle, in cells, as logarithms.
pub(super) const EDGES: usize = 4;
/// How far around its middle a thing is learned from, as a share of its size.
const AROUND: f64 = 0.54;
/// How much the boxes count beside the scores.
const BOXES: f32 = 5.0;
/// An edge is at least this far from a cell, so that its logarithm is a number.
const NEAREST: f64 = 0.01;

/// What a network should make of a few photos.
pub(super) struct Aims {
    photos: usize,
    classes: usize,
    /// How many cells there are each way.
    grid: usize,
    /// For each class and cell, 1 in the middle of a thing and less around it.
    heat: Vec<f32>,
    /// How much the box said at each cell counts, those of one thing 1 together.
    counts: Vec<f32>,
    /// The [`EDGES`] there.
    edges: Vec<f32>,
    things: usize,
}

impl Aims {
    /// What to make of photos of `side` dots each way with these things in them.
    pub(super) fn new(truth: &[Vec<Detection>], classes: usize, side: usize) -> Aims {
        let grid = side / STRIDE;
        let cells = truth.len() * grid * grid;
        let mut aims = Aims {
            photos: truth.len(),
            classes,
            grid,
            heat: vec![0.0; cells * classes],
            counts: vec![0.0; cells],
            edges: vec![1.0; cells * EDGES],
            things: 0,
        };
        for (photo, things) in truth.iter().enumerate() {
            // Large things first, so that a small one in front of them keeps
            // the cells it has.
            let mut things: Vec<&Detection> = things.iter().collect();
            let size = |d: &Detection| (d.bbox.x2 - d.bbox.x1) * (d.bbox.y2 - d.bbox.y1);
            things.sort_by(|a, b| size(b).total_cmp(&size(a)));
            for thing in things {
                aims.add(photo, thing);
            }
        }
        aims
    }

    /// Adds a thing in a photo, unless its middle is out of it.
    fn add(&mut self, photo: usize, thing: &Detection) {
        let b = thing.bbox;
        let [x1, y1, x2, y2] = [b.x1, b.y1, b.x2, b.y2].map(|v| v / STRIDE as f64);
        let (grid, class) = (self.grid, thing.class);
        let (across, down) = (Reach::of(x1, x2, grid), Reach::of(y1, y2, grid));
        let (Some(across), Some(down), true) = (across, down, class < self.classes) else {
            return;
        };
        let near = |y: usize, x: usize| across.near(x) * down.near(y);
        let cells = || {
            down.cells(grid)
                .flat_map(|y| across.cells(grid).map(move |x| (y, x)))
        };
        let all: f64 = cells().map(|(y, x)| near(y, x)).sum();
        let plane = grid * grid;
        for (y, x) in cells() {
            let (cell, near) = (y * grid + x, near(y, x));
            let heat = (photo * self.classes + class) * plane + cell;
            if let Some(heat) = self.heat.get_mut(heat) {
                *heat = heat.max(near as f32);
            }
            if let Some(counts) = self.counts.get_mut(photo * plane + cell) {
                *counts = (near / all) as f32;
            }
            let (px, py) = (x as f64 + 0.5, y as f64 + 0.5);
            for (edge, far) in [px - x1, py - y1, x2 - px, y2 - py].into_iter().enumerate() {
                let at = (photo * EDGES + edge) * plane + cell;
                if let Some(to) = self.edges.get_mut(at) {
                    *to = far.max(NEAREST) as f32;
                }
            }
        }
        self.things += 1;
    }

    /// How far off y is, what a network made of the photos: [photos, classes
    /// and edges, cells down, cells across].
    pub(super) fn off(&self, tape: &mut Tape<f32>, y: Var) -> Result<Var> {
        let each = 1.0 / self.things.max(1) as f32;
        let scores = self.scores(tape, y)?;
        let boxes = self.boxes(tape, y)?;
        let scores = tape.scale(scores, each)?;
        let boxes = tape.scale(boxes, BOXES * each)?;
        Ok(tape.add(scores, boxes)?)
    }

    /// How far off the scores are: the focal loss of CenterNet, which hardly
    /// counts the many cells that are right already, and those close to a
    /// middle less than those far from any.
    fn scores(&self, tape: &mut Tape<f32>, y: Var) -> Result<Var> {
        let dims = [self.photos, self.classes, self.grid, self.grid];
        let heat = |i: usize| self.heat.get(i).copied().unwrap_or_default();
        let score = tape.narrow(y, 1, 0, self.classes)?;
        // ln p is −softplus(−score), and ln(1 − p) is −softplus(score).
        let against = tape.neg(score)?;
        let missed = tape.softplus(against)?;
        let wrong = tape.softplus(score)?;
        let p = tape.sigmoid(score)?;
        let rest = tape.neg(p)?;
        let rest = tape.shift(rest, 1.0)?;

        let middle = tape.input_fn(&dims, |i| f32::from(heat(i) >= 1.0))?;
        let rest = tape.square(rest)?;
        let missed = tape.mul(missed, rest)?;
        let missed = tape.mul(missed, middle)?;
        // Nothing in the middle itself, where 1 less the heat is 0.
        let away = tape.input_fn(&dims, |i| (1.0 - heat(i)).powi(4))?;
        let p = tape.square(p)?;
        let wrong = tape.mul(wrong, p)?;
        let wrong = tape.mul(wrong, away)?;
        let all = tape.add(missed, wrong)?;
        Ok(tape.sum_all(all)?)
    }

    /// How far off the boxes are: how little each overlaps the one it should
    /// be, and how much of the smallest box around both neither fills (GIoU).
    fn boxes(&self, tape: &mut Tape<f32>, y: Var) -> Result<Var> {
        let (photos, grid) = (self.photos, self.grid);
        let said = tape.narrow(y, 1, self.classes, EDGES)?;
        let said = tape.exp(said)?;
        let is = tape.input_slice(&[photos, EDGES, grid, grid], &self.edges)?;
        // Both have the cell in them, so what they share and what is around
        // them follow from the nearer and the further of each edge.
        let near = tape.minimum(said, is)?;
        let far = tape.maximum(said, is)?;
        let [said, is, both, around] = [
            size(tape, said)?,
            size(tape, is)?,
            size(tape, near)?,
            size(tape, far)?,
        ];
        let either = tape.add(said, is)?;
        let either = tape.sub(either, both)?;
        let shared = tape.div(both, either)?;
        let filled = tape.div(either, around)?;
        let good = tape.add(shared, filled)?;
        let bad = tape.neg(good)?;
        let bad = tape.shift(bad, 2.0)?;
        let counts = tape.input_slice(&[photos, 1, grid, grid], &self.counts)?;
        let bad = tape.mul(bad, counts)?;
        Ok(tape.sum_all(bad)?)
    }
}

/// How large the boxes with these edges are.
fn size(tape: &mut Tape<f32>, edges: Var) -> Result<Var> {
    let mut long = |from: usize| -> Result<Var> {
        let (a, b) = (
            tape.narrow(edges, 1, from, 1)?,
            tape.narrow(edges, 1, from + 2, 1)?,
        );
        Ok(tape.add(a, b)?)
    };
    let (wide, high) = (long(0)?, long(1)?);
    Ok(tape.mul(wide, high)?)
}

/// The cells along one side of a photo that a thing is learned from.
struct Reach {
    middle: usize,
    /// How many there are on either side of the one in the middle.
    beside: usize,
}

impl Reach {
    /// Those of a thing from `from` to `to`; none when its middle isn't among
    /// so many cells.
    fn of(from: f64, to: f64, cells: usize) -> Option<Reach> {
        let middle = (from + to) / 2.0;
        let inside = to > from && middle >= 0.0 && middle < cells as f64;
        inside.then_some(Reach {
            middle: middle as usize,
            beside: ((to - from) / 2.0 * AROUND) as usize,
        })
    }

    fn cells(&self, all: usize) -> std::ops::Range<usize> {
        self.middle.saturating_sub(self.beside)..(self.middle + self.beside + 1).min(all)
    }

    /// How near a cell is to the one in the middle, for which this is 1.
    fn near(&self, cell: usize) -> f64 {
        let away = cell.abs_diff(self.middle) as f64;
        let spread = (2 * self.beside + 1) as f64 / 6.0;
        (-away * away / (2.0 * spread * spread)).exp()
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use ferrostat::vision::BBox;

    use super::*;

    fn thing(class: usize, at: [f64; 4]) -> Detection {
        Detection {
            bbox: BBox::new(at[0], at[1], at[2], at[3]),
            class,
            score: 0.0,
        }
    }

    /// What a network says that has found these things, as well as can be.
    fn found(truth: &[Vec<Detection>], classes: usize, side: usize) -> Vec<f32> {
        let aims = Aims::new(truth, classes, side);
        let plane = aims.grid * aims.grid;
        let mut out = Vec::new();
        for photo in 0..truth.len() {
            let of =
                |all: &[f32], n: usize| all[photo * n * plane..(photo + 1) * n * plane].to_vec();
            let heat = of(&aims.heat, classes).into_iter();
            out.extend(heat.map(|h| if h == 1.0 { 9.0 } else { -9.0 }));
            out.extend(of(&aims.edges, EDGES).into_iter().map(f32::ln));
        }
        out
    }

    #[test]
    fn a_thing_is_learned_from_the_cells_around_its_middle() {
        // 32 by 16 dots, so 8 by 4 cells, around the cell at (5, 3).
        let truth = [
            vec![],
            vec![
                thing(1, [6.0, 6.0, 38.0, 22.0]),
                thing(0, [60.0, 60.0, 70.0, 70.0]),
            ],
        ];
        let aims = Aims::new(&truth, 2, 64);
        assert_eq!((aims.grid, aims.things), (16, 1), "one's middle is outside");
        let plane = 16 * 16;
        let heat = &aims.heat[3 * plane..];
        let cells =
            |row: usize| -> Vec<usize> { (0..16).filter(|x| heat[row * 16 + x] > 0.0).collect() };
        assert_eq!(heat[3 * 16 + 5], 1.0);
        assert_eq!(
            [2, 3, 4, 5].map(cells),
            [
                vec![3, 4, 5, 6, 7],
                vec![3, 4, 5, 6, 7],
                vec![3, 4, 5, 6, 7],
                vec![]
            ]
        );
        assert!(aims.heat[..3 * plane].iter().all(|&h| h == 0.0));
        let all: f32 = aims.counts.iter().sum();
        assert!((all - 1.0).abs() < 1e-5, "{all}");
        // From the middle of that cell, at (5.5, 3.5), to the edges.
        let at = |edge: usize| aims.edges[(EDGES + edge) * plane + 3 * 16 + 5];
        assert_eq!([0, 1, 2, 3].map(at), [4.0, 2.0, 4.0, 2.0]);
    }

    #[test]
    fn what_is_right_is_hardly_off_and_what_is_wrong_is() {
        let truth = [
            vec![thing(0, [8.0, 8.0, 40.0, 40.0])],
            vec![thing(1, [20.0, 4.0, 44.0, 52.0])],
        ];
        let off = |truth: &[Vec<Detection>], said: &[f32]| {
            let mut tape = Tape::new();
            let y = tape.input_slice(&[2, 2 + EDGES, 16, 16], said).unwrap();
            let off = Aims::new(truth, 2, 64).off(&mut tape, y).unwrap();
            tape.value(off).unwrap().data()[0]
        };
        let right = found(&truth, 2, 64);
        assert!(off(&truth, &right) < 1e-3, "{}", off(&truth, &right));
        // The other class, and a box of another size.
        let turned = [truth[1].clone(), truth[0].clone()];
        assert!(off(&turned, &right) > 5.0);
        let mut small = right.clone();
        for photo in small.as_chunks_mut::<{ (2 + EDGES) * 256 }>().0 {
            photo[512..].iter_mut().for_each(|v| *v -= 0.7);
        }
        let by = off(&truth, &small);
        // Each box a quarter of the size: it overlaps by 1/4, and the true one
        // is all there is around both.
        assert!((by - BOXES * 0.75).abs() < 0.05, "{by}");
        // With nothing in the photos there is nothing to be off by but scores.
        let none = off(&[vec![], vec![]], &vec![-9.0; right.len()]);
        assert!(none < 1e-3, "{none}");
    }
}
