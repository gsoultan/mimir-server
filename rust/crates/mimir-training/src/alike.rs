// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Photos that look almost the same: one saved twice, made smaller or
//! brighter, or taken a moment after another.
//!
//! A model scored on a photo whose twin it learned from looks better than it
//! is, and a photo that is in two folders teaches two answers at once.
//!
//! Two photos are alike when their details are, at 16 by 16 dots, and their
//! colours about are. Details are what is left of a photo once its broad
//! shades are taken away, so that two dark photos aren't alike for being dark.
//! Of the two million pairs among 2,040 photos of flowers and the four million
//! among 2,996 of land from a satellite this finds two, both of them the same
//! flower twice. It finds 89 in a hundred or more of their copies saved again at
//! half the quality, made half as large, a sixth brighter, or cut by two in a
//! hundred. Moved by three in a hundred, two in three of the flowers are found
//! and nearly all of the land; cut by five in a hundred, few are.

/// How many dots wide and high the details of a photo are.
const SIDE: usize = 16;
const DOTS: usize = SIDE * SIDE;
/// The same for its broad shades and its colours.
const BROAD: usize = 4;
const PARTS: usize = BROAD * BROAD;

/// How alike the details of two photos have to be: 1 when they are the same, 0
/// when they have nothing to do with each other. Different flowers held up to
/// the camera the same way come to 0.83.
const ALIKE: f32 = 0.85;

/// How many details may be brighter than what is around them in one photo and
/// darker in the other. Two photos that have nothing in common differ in about
/// half of the 256, and those found alike in the measurements in at most 85.
const DIFFER: u32 = 90;

/// How far apart the colours may be, of 255. The same shirt in red and in blue
/// has the same details and isn't the same photo.
const COLOUR: u16 = 48;

/// What a photo looks like, in few bytes.
#[derive(Clone, Debug, PartialEq)]
pub struct Look {
    /// Each detail, as far as it is from the broad shade around it.
    details: [i8; DOTS],
    /// One over the length of `details`, or 0 for a photo with none.
    scale: f32,
    /// Which details are brighter than what is around them.
    signs: [u64; DOTS / 64],
    /// How much red and how much blue there is over green, for each part.
    colours: [[i16; 2]; PARTS],
}

impl Look {
    /// The look of a photo as [`media::photo`](mimir_arch::media::photo) gives
    /// it, or a larger one of the same make. None when it isn't one of those.
    pub fn of(photo: &[u8]) -> Option<Look> {
        let plane = photo.len() / 3;
        let side = plane.isqrt();
        if side == 0 || side * side * 3 != photo.len() || !side.is_multiple_of(SIDE) {
            return None;
        }
        let (r, photo) = photo.split_at(plane);
        let (g, b) = photo.split_at(plane);
        let [r, g, b]: [[u32; DOTS]; 3] =
            [r, g, b].map(|plane| sums(plane.iter().copied().map(u32::from), side));
        // How bright each looks to people, near enough.
        let mut grey = [0; DOTS];
        for (((to, r), g), b) in grey.iter_mut().zip(&r).zip(&g).zip(&b) {
            *to = 2 * r + 5 * g + b;
        }
        let details = details(&grey);
        let most = details.iter().fold(0.0_f32, |m, d| m.max(d.abs()));
        let mut look = Look {
            details: [0; DOTS],
            scale: 0.0,
            signs: [0; DOTS / 64],
            colours: [[0; 2]; PARTS],
        };
        if most > 0.0 {
            look.details = details.map(|d| (d * 127.0 / most).round() as i8);
        }
        let length: f32 = look.details.iter().map(|&d| f32::from(d).powi(2)).sum();
        if length > 0.0 {
            look.scale = length.sqrt().recip();
        }
        for (signs, details) in look.signs.iter_mut().zip(look.details.chunks(64)) {
            let bright = details.iter().map(|&d| u64::from(d > 0));
            *signs = bright.fold(0, |bits, one| bits << 1 | one);
        }
        let [r, g, b]: [[u32; PARTS]; 3] = [r, g, b].map(|plane| sums(plane.into_iter(), SIDE));
        // How many dots of the photo each part is from.
        let dots = (plane / PARTS) as i32;
        let over = |one: u32, other: u32| ((one as i32 - other as i32) / dots) as i16;
        for (((to, r), g), b) in look.colours.iter_mut().zip(r).zip(g).zip(b) {
            *to = [over(r, g), over(b, g)];
        }
        Some(look)
    }

    /// Whether both are photos of the same.
    pub fn is_like(&self, other: &Look) -> bool {
        // Most pairs are told apart here, in a few steps.
        let differ = self.signs.iter().zip(&other.signs);
        if differ.map(|(a, b)| (a ^ b).count_ones()).sum::<u32>() > DIFFER {
            return false;
        }
        let pairs = self.details.iter().zip(&other.details);
        let dot: i32 = pairs.map(|(&a, &b)| i32::from(a) * i32::from(b)).sum();
        if (dot as f32) * self.scale * other.scale < ALIKE {
            return false;
        }
        let mut colours = self
            .colours
            .iter()
            .flatten()
            .zip(other.colours.iter().flatten());
        colours.all(|(a, b)| a.abs_diff(*b) <= COLOUR)
    }
}

/// What the dots of a square picture, `wide` of them in a row, add up to in
/// each of `N` squares it is cut into.
fn sums<const N: usize>(dots: impl Iterator<Item = u32>, wide: usize) -> [u32; N] {
    let side = N.isqrt();
    let step = wide / side;
    let mut out = [0; N];
    for (i, dot) in dots.enumerate() {
        let (x, y) = (i % wide / step, i / wide / step);
        if let Some(sum) = out.get_mut(y * side + x) {
            *sum += dot;
        }
    }
    out
}

/// Each dot less the broad shade around it, which goes smoothly from one part
/// to the next, and less what is left over on average.
fn details(grey: &[u32; DOTS]) -> [f32; DOTS] {
    let shades: [u32; PARTS] = sums(grey.iter().copied(), SIDE);
    let shade = |x: usize, y: usize| {
        let sum = shades.get(y * BROAD + x).copied().unwrap_or_default();
        sum as f32 / (DOTS / PARTS) as f32
    };
    let mut out = grey.map(|dot| dot as f32);
    for (i, dot) in out.iter_mut().enumerate() {
        let (left, along) = between(i % SIDE);
        let (above, down) = between(i / SIDE);
        let row = |y| shade(left, y) * (1.0 - along) + shade(left + 1, y) * along;
        *dot -= row(above) * (1.0 - down) + row(above + 1) * down;
    }
    let average = out.iter().sum::<f32>() / DOTS as f32;
    out.map(|d| d - average)
}

/// The first of the two broad shades a detail is between, and how far it is
/// from there to the second.
fn between(at: usize) -> (usize, f32) {
    let place = (at as f32 + 0.5) / (SIDE / BROAD) as f32 - 0.5;
    let first = (place.max(0.0) as usize).min(BROAD - 2);
    (first, (place - first as f32).clamp(0.0, 1.0))
}

/// The photos that look like another, in groups: each group has the places of
/// its photos, and the first of them is the one the others are like. Photos
/// come first in the order given, so give the best first.
///
/// Every photo of a group is like its first, so a film in which each picture is
/// like the next doesn't come out as one group from its start to its end.
pub fn groups(looks: &[&Look]) -> Vec<Vec<usize>> {
    let mut groups: Vec<(&Look, Vec<usize>)> = Vec::new();
    for (i, look) in looks.iter().enumerate() {
        match groups.iter_mut().find(|(first, _)| first.is_like(look)) {
            Some((_, group)) => group.push(i),
            None => groups.push((look, vec![i])),
        }
    }
    let groups = groups.into_iter().map(|(_, group)| group);
    groups.filter(|group| group.len() > 1).collect()
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
pub(crate) mod tests {
    use mimir_arch::media::{PHOTO_PIXELS, PHOTO_SIZE};

    use super::*;

    /// A photo of a few soft spots on a slope of light, drawn by numbers from
    /// `seed`, `moved` dots to the side and `light` as bright.
    pub(crate) fn photo(seed: u32, moved: f32, light: f32, tint: [f32; 3]) -> Vec<u8> {
        let mut n = seed.wrapping_mul(2_654_435_761).max(1);
        let mut next = || {
            n ^= n << 13;
            n ^= n >> 17;
            n ^= n << 5;
            (n % 1000) as f32 / 1000.0
        };
        let side = PHOTO_SIZE as f32;
        let spots: Vec<[f32; 4]> = (0..14)
            .map(|_| {
                let at = [next() * side, next() * side];
                [at[0], at[1], 2.0 + next() * 5.0, next() * 180.0 - 90.0]
            })
            .collect();
        let mut out = Vec::with_capacity(PHOTO_PIXELS);
        for tint in tint {
            for y in 0..PHOTO_SIZE {
                for x in 0..PHOTO_SIZE {
                    let (x, y) = (x as f32 + moved, y as f32);
                    let mut v = 110.0 + y * 0.6;
                    for [sx, sy, wide, much] in &spots {
                        let far = ((x - sx).powi(2) + (y - sy).powi(2)) / (wide * wide);
                        v += much * (-far).exp();
                    }
                    out.push((v * light * tint).clamp(0.0, 255.0) as u8);
                }
            }
        }
        out
    }

    pub(crate) const GREY: [f32; 3] = [1.0; 3];

    fn look(seed: u32, moved: f32, light: f32) -> Look {
        Look::of(&photo(seed, moved, light, GREY)).unwrap()
    }

    /// The network that starts from a ready-made one is shown larger photos.
    #[test]
    fn a_larger_photo_looks_the_same() {
        let small = photo(3, 0.0, 1.0, GREY);
        let wide = 2 * PHOTO_SIZE;
        let large: Vec<u8> = (0..3 * wide * wide)
            .map(|i| {
                let (plane, y, x) = (i / (wide * wide), i / wide % wide, i % wide);
                small[(plane * PHOTO_SIZE + y / 2) * PHOTO_SIZE + x / 2]
            })
            .collect();
        assert_eq!(Look::of(&large), Look::of(&small));
        // Digits are in one colour and have another shape.
        assert_eq!(Look::of(&[0; 28 * 28]), None);
        assert_eq!(Look::of(&[]), None);
    }

    #[test]
    fn a_copy_is_told_from_another_photo() {
        for seed in 1..40 {
            let one = look(seed, 0.0, 1.0);
            assert!(one.is_like(&one), "{seed} is like itself");
            assert!(one.is_like(&look(seed, 0.0, 0.8)), "{seed}, darker");
            assert!(one.is_like(&look(seed, 1.0, 1.0)), "{seed}, moved a little");
            assert!(!one.is_like(&look(seed, 12.0, 1.0)), "{seed}, moved a lot");
            for other in 1..seed {
                assert!(!one.is_like(&look(other, 0.0, 1.0)), "{seed} and {other}");
            }
        }
    }

    #[test]
    fn the_same_in_another_colour_is_another_photo() {
        let of = |tint| Look::of(&photo(3, 0.0, 1.0, tint)).unwrap();
        let red = of([1.0, 0.4, 0.4]);
        assert!(red.is_like(&of([0.95, 0.42, 0.4])));
        assert!(!red.is_like(&of([0.4, 0.4, 1.0])));
    }

    #[test]
    fn a_photo_of_nothing_is_like_no_other() {
        let flat = |v: u8| Look::of(&vec![v; PHOTO_PIXELS]).unwrap();
        assert!(!flat(0).is_like(&flat(0)));
        assert!(!flat(200).is_like(&look(1, 0.0, 1.0)));
        assert_eq!(Look::of(&[1, 2, 3]), None);
    }

    #[test]
    fn photos_come_in_groups_round_the_first() {
        let looks = [
            look(1, 0.0, 1.0),
            look(2, 0.0, 1.0),
            look(1, 0.0, 0.9),
            look(3, 0.0, 1.0),
            look(2, 1.0, 1.0),
            look(1, 1.0, 1.0),
        ];
        let all: Vec<&Look> = looks.iter().collect();
        assert_eq!(groups(&all), [vec![0, 2, 5], vec![1, 4]]);
        assert!(groups(&[]).is_empty());
        // A film: each picture is like the next, and the last isn't like the
        // first.
        let film: Vec<Look> = (0..12).map(|i| look(5, i as f32, 1.0)).collect();
        let film: Vec<&Look> = film.iter().collect();
        let found = groups(&film);
        assert!(found.len() > 1, "{found:?}");
        for group in found {
            let first = film[group[0]];
            assert!(group.iter().all(|&i| first.is_like(film[i])));
        }
    }
}
