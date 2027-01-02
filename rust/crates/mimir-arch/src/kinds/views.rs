// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The ways a photo is shown while a network learns to find or outline what is
//! in it. It never sees the same one twice, and so learns what a thing looks
//! like from near and from far, and not where in a photo it was.

use ferrostat::vision::{BBox, Detection};
use mimir_data::gorand::Rand;

/// How much nearer or further away a photo is shown at most, as a share of its
/// size, and how much wider or narrower.
const NEARER: f64 = 0.5;
const WIDER: f64 = 0.125;
/// How much its light may change: what it is multiplied by, and what is added.
const LIGHT: f64 = 0.2;
const BRIGHT: f64 = 0.1;
/// What is shown where there is no photo, from 0 to 1, and what light is taken
/// around: about what photos are on average.
const GREY: f32 = 0.45;
/// How much of a thing must still be in sight for it to be there.
const IN_SIGHT: f64 = 0.3;

/// A way to show a photo.
#[derive(Clone, Copy, Debug)]
pub(super) struct View {
    /// How many dots of the photo one shown stands for, across and down.
    each: [f64; 2],
    /// Where in the photo what is shown starts.
    from: [f64; 2],
    /// Left is right.
    flip: bool,
    light: f32,
    bright: f32,
}

/// The dots of a photo, along one side, that one shown lies between, when they
/// are in it, and how far it is past the first.
type Between = (Option<usize>, Option<usize>, f32);

impl View {
    /// Any way to show a photo of `side` dots each way.
    pub(super) fn any(r: &mut Rand, side: usize) -> View {
        // As often smaller by so much as larger.
        let mut times = |most: f64| ((2.0 * r.float64() - 1.0) * (1.0 + most).ln()).exp();
        let (size, wide) = (times(NEARER), times(WIDER));
        let each = [1.0 / (size * wide), wide / size];
        // Somewhere in the photo when it is nearer, and with grey around the
        // photo when it is further away.
        let from = each.map(|each| (1.0 - each) * side as f64 * r.float64());
        View {
            each,
            from,
            flip: r.int_n(2) == 1,
            light: (1.0 + LIGHT * (2.0 * r.float64() - 1.0)) as f32,
            bright: (BRIGHT * (2.0 * r.float64() - 1.0)) as f32,
        }
    }

    /// Where in the photo each of `side` dots shown along a side is.
    fn along(&self, down: usize, side: usize) -> impl Iterator<Item = f64> + '_ {
        let [each, from] = [self.each, self.from].map(|of| of.get(down).copied().unwrap_or(0.0));
        let flip = self.flip && down == 0;
        (0..side).map(move |i| {
            let i = if flip { side - 1 - i } else { i };
            (i as f64 + 0.5) * each + from - 0.5
        })
    }

    /// Adds a photo, given as three planes of bytes, to what a network reads.
    pub(super) fn photo(&self, photo: &[u8], side: usize, to: &mut Vec<f32>) {
        let inside = |v: f64| (v >= 0.0 && v < side as f64).then_some(v as usize);
        let between = |at: f64| -> Between {
            let low = at.floor();
            (inside(low), inside(low + 1.0), (at - low) as f32)
        };
        let across: Vec<Between> = self.along(0, side).map(between).collect();
        let down: Vec<Between> = self.along(1, side).map(between).collect();
        let none = vec![GREY; side];
        let (mut above, mut below) = (none.clone(), none);
        for plane in photo.chunks_exact((side * side).max(1)) {
            let row = |y: Option<usize>, to: &mut [f32]| {
                let row = y.and_then(|y| plane.get(y * side..(y + 1) * side));
                let at = |x: Option<usize>| {
                    let v = row.zip(x).and_then(|(row, x)| row.get(x));
                    v.map_or(GREY, |&v| f32::from(v) / 255.0)
                };
                for (to, &(x, next, past)) in to.iter_mut().zip(&across) {
                    *to = at(x) * (1.0 - past) + at(next) * past;
                }
            };
            for &(y, next, past) in &down {
                row(y, &mut above);
                row(next, &mut below);
                to.extend(above.iter().zip(&below).map(|(above, below)| {
                    let v = above * (1.0 - past) + below * past;
                    ((v - GREY) * self.light + GREY + self.bright).clamp(0.0, 1.0)
                }));
            }
        }
    }

    /// Adds its mask, the class of each dot, shown the same way.
    pub(super) fn mask(&self, mask: &[u8], side: usize, to: &mut Vec<usize>) {
        let nearest = |at: f64| {
            let at = at.round();
            (at >= 0.0 && at < side as f64).then_some(at as usize)
        };
        let across: Vec<Option<usize>> = self.along(0, side).map(nearest).collect();
        for y in self.along(1, side).map(nearest) {
            let row = y.and_then(|y| mask.get(y * side..(y + 1) * side));
            to.extend(across.iter().map(|&x| {
                let v = row.zip(x).and_then(|(row, x)| row.get(x));
                v.map_or(0, |&v| usize::from(v))
            }));
        }
    }

    /// Where a thing in the photo is then; none when little of it is in sight.
    pub(super) fn thing(&self, thing: Detection, side: usize) -> Option<Detection> {
        let [(ax, ay), (bx, by)] = [
            (thing.bbox.x1, thing.bbox.y1),
            (thing.bbox.x2, thing.bbox.y2),
        ];
        let ([wide, high], [left, top]) = (self.each, self.from);
        let all = BBox::new(
            (ax - left) / wide,
            (ay - top) / high,
            (bx - left) / wide,
            (by - top) / high,
        );
        let side = side as f64;
        let (x1, x2) = (all.x1.clamp(0.0, side), all.x2.clamp(0.0, side));
        let (y1, y2) = (all.y1.clamp(0.0, side), all.y2.clamp(0.0, side));
        let seen = (x2 - x1) * (y2 - y1);
        if seen <= IN_SIGHT * (all.x2 - all.x1) * (all.y2 - all.y1) {
            return None;
        }
        let (x1, x2) = match self.flip {
            true => (side - x2, side - x1),
            false => (x1, x2),
        };
        Some(Detection {
            bbox: BBox::new(x1, y1, x2, y2),
            ..thing
        })
    }
}

#[cfg(test)]
mod tests {
    use mimir_data::gorand::Pcg;

    use super::*;

    const SIDE: usize = 64;

    /// A photo of light dots from (10, 20) to (30, 50) on dark ones, its mask,
    /// and where the thing is.
    fn photo() -> (Vec<u8>, Vec<u8>, Detection) {
        let inside = |i: usize| {
            let (x, y) = (i % SIDE, i / SIDE % SIDE);
            (10..30).contains(&x) && (20..50).contains(&y)
        };
        let of = |n: usize, [is, isnt]: [u8; 2]| {
            let dots = (0..n * SIDE * SIDE).map(|i| if inside(i) { is } else { isnt });
            dots.collect()
        };
        let thing = Detection {
            bbox: BBox::new(10.0, 20.0, 30.0, 50.0),
            class: 0,
            score: 0.0,
        };
        (of(3, [250, 20]), of(1, [1, 0]), thing)
    }

    /// However a photo is shown, the box lies around the thing in it, and its
    /// mask over it.
    #[test]
    fn a_box_and_a_mask_go_with_the_photo() {
        let (photo, mask, thing) = photo();
        let mut r = Rand::new(Pcg::new(1, 1));
        let (mut flipped, mut nearer, mut gone) = (0, 0, 0);
        for _ in 0..200 {
            let view = View::any(&mut r, SIDE);
            let (mut dots, mut over) = (Vec::new(), Vec::new());
            view.photo(&photo, SIDE, &mut dots);
            view.mask(&mask, SIDE, &mut over);
            assert_eq!((dots.len(), over.len()), (3 * SIDE * SIDE, SIDE * SIDE));
            assert!(dots.iter().all(|v| (0.0..=1.0).contains(v)));
            let Some(now) = view.thing(thing, SIDE) else {
                let left = over.iter().filter(|&&m| m == 1).count() as f64;
                let all = 600.0 / (view.each[0] * view.each[1]);
                assert!(left <= (IN_SIGHT + 0.1) * all, "{left} of {all}");
                gone += 1;
                continue;
            };
            flipped += usize::from(view.flip);
            nearer += usize::from(view.each[0] < 1.0);
            let at = now.bbox;
            for (i, &m) in over.iter().enumerate() {
                let (x, y) = ((i % SIDE) as f64 + 0.5, (i / SIDE) as f64 + 0.5);
                // How far inside the box a dot is, or outside below 0.
                let far = (x - at.x1).min(at.x2 - x).min(y - at.y1).min(at.y2 - y);
                if far.abs() < 2.0 {
                    continue;
                }
                assert_eq!(m == 1, far > 0.0, "the mask at {x}, {y} of {at:?}");
                let light = dots.get(i).copied().unwrap_or_default();
                let dark = dots.get(2 * SIDE * SIDE + i).copied().unwrap_or_default();
                assert_eq!(light > 0.65, far > 0.0, "{light} at {x}, {y} of {at:?}");
                assert_eq!(light, dark, "every colour is shown the same way");
            }
        }
        assert!(flipped > 60 && flipped < 140, "{flipped} of 200 mirrored");
        assert!(nearer > 60 && nearer < 140, "{nearer} of 200 nearer");
        assert!(gone < 20, "{gone} of 200 without it");
    }

    #[test]
    fn a_thing_hardly_in_sight_is_gone() {
        let (_, _, thing) = photo();
        let view = |from: f64| View {
            each: [1.0, 1.0],
            from: [from, 0.0],
            flip: false,
            light: 1.0,
            bright: 0.0,
        };
        let bbox = |from: f64| view(from).thing(thing, SIDE).map(|d| d.bbox);
        assert_eq!(bbox(0.0), Some(thing.bbox));
        assert_eq!(bbox(20.0), Some(BBox::new(0.0, 20.0, 10.0, 50.0)));
        assert_eq!(bbox(25.0), None);
        let flip = View {
            flip: true,
            ..view(0.0)
        };
        let at = flip.thing(thing, SIDE).map(|d| d.bbox);
        assert_eq!(at, Some(BBox::new(34.0, 20.0, 54.0, 50.0)));
    }
}
