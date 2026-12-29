// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! From frequency lines to sound: the inverse transform of each subband and
//! the filter bank that joins the 32 of them.

use std::f32::consts::PI;

/// How many frequency lines or samples a granule holds.
pub(super) const LINES: usize = 576;

/// How many lines a subband holds.
const SUB: usize = 18;

/// The shape of a granule's windows, by the numbers of the standard.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub(super) enum Shape {
    #[default]
    Long,
    /// Long, before short ones.
    Start,
    /// Three short ones.
    Short,
    /// Long, after short ones.
    Stop,
}

/// The numbers the transforms multiply by.
pub(super) struct Waves {
    /// The long inverse transform; the rest of its rows are these mirrored.
    long: [[f32; SUB]; SUB],
    /// The short one.
    short: [[f32; 6]; 12],
    /// The windows of [`Shape::Long`], [`Shape::Start`] and [`Shape::Stop`].
    windows: [[f32; 36]; 3],
    /// The window of a short one.
    short_window: [f32; 12],
    /// The factors of the cosine transform over 32, 16, 8, 4 and 2 numbers.
    cosines: [f32; 31],
    /// The window of the filter bank.
    bank: [f32; 512],
}

impl Waves {
    pub(super) fn new() -> Waves {
        let sine = |i: usize, n: f32| (PI / n * (i as f32 + 0.5)).sin();
        let long = std::array::from_fn(|i| sine(i, 36.0));
        let start = std::array::from_fn(|i| match i {
            0..18 => sine(i, 36.0),
            18..24 => 1.0,
            24..30 => sine(i - 18, 12.0),
            _ => 0.0,
        });
        let mut stop: [f32; 36] = start;
        stop.reverse();
        let mut bank = [0.0; 512];
        for (i, &v) in BANK.iter().enumerate() {
            let v = v as f32 / 65536.0;
            bank[i] = v;
            if i > 0 {
                bank[512 - i] = if i % 64 == 0 { v } else { -v };
            }
        }
        let mut cosines = [0.0; 31];
        let mut rest = &mut cosines[..];
        for n in [32usize, 16, 8, 4, 2] {
            let (now, later) = rest.split_at_mut(n / 2);
            for (i, c) in now.iter_mut().enumerate() {
                *c = 0.5 / (PI * (2 * i + 1) as f32 / (2 * n) as f32).cos();
            }
            rest = later;
        }
        Waves {
            long: std::array::from_fn(|row| {
                // The rows from 9 to 17 are those from 18 to 26.
                let p = if row < 9 { row } else { row + 9 };
                std::array::from_fn(|m| wave(p, m, 36))
            }),
            short: std::array::from_fn(|p| std::array::from_fn(|m| wave(p, m, 12))),
            windows: [long, start, stop],
            short_window: std::array::from_fn(|i| sine(i, 12.0)),
            cosines,
            bank,
        }
    }
}

/// The inverse transform's factor of line m for sample p of n.
fn wave(p: usize, m: usize, n: usize) -> f32 {
    let turns = ((2 * p + 1 + n / 2) * (2 * m + 1)) % (4 * n);
    (PI / (2 * n) as f32 * turns as f32).cos()
}

/// What a channel keeps from one granule to the next.
pub(super) struct Channel {
    /// The second halves of the last granule's transforms.
    tails: [[f32; SUB]; 32],
    /// The filter bank's last 16 steps, newest at `newest`, going round.
    steps: Box<[f32; 1024]>,
    newest: usize,
}

impl Channel {
    pub(super) fn new() -> Channel {
        Channel {
            tails: [[0.0; SUB]; 32],
            steps: Box::new([0.0; 1024]),
            newest: 0,
        }
    }

    /// Turns the lines of a granule into its samples, in place. `mixed`
    /// says that its first two subbands have long windows whatever shape
    /// the others have.
    pub(super) fn play(
        &mut self,
        waves: &Waves,
        lines: &mut [f32; LINES],
        shape: Shape,
        mixed: bool,
    ) {
        let (subs, _) = lines.as_chunks_mut::<SUB>();
        for (i, (sub, tail)) in subs.iter_mut().zip(&mut self.tails).enumerate() {
            let shape = if mixed && i < 2 { Shape::Long } else { shape };
            transform(waves, sub, tail, shape);
            if i % 2 == 1 {
                sub.iter_mut().skip(1).step_by(2).for_each(|v| *v = -*v);
            }
        }
        let mut out = [0.0; LINES];
        let (steps, _) = out.as_chunks_mut::<32>();
        for (t, to) in steps.iter_mut().enumerate() {
            let mut bands = [0.0; 32];
            for (b, sub) in bands.iter_mut().zip(&*subs) {
                *b = sub[t];
            }
            self.step(waves, &mut bands, to);
        }
        *lines = out;
    }

    /// Joins one sample of each subband into 32 of the sound.
    fn step(&mut self, waves: &Waves, bands: &mut [f32; 32], out: &mut [f32; 32]) {
        cosine(bands, &mut [0.0; 32], &waves.cosines);
        self.newest = (self.newest + 1024 - 64) % 1024;
        let now = &mut self.steps[self.newest..self.newest + 64];
        for (i, v) in now.iter_mut().enumerate() {
            *v = match i {
                0..16 => bands[16 + i],
                16 => 0.0,
                17..48 => -bands[48 - i],
                _ => -bands[i - 48],
            };
        }
        let (windows, _) = waves.bank.as_chunks::<64>();
        for (i, window) in windows.iter().enumerate() {
            let a = (self.newest + 128 * i) % 1024;
            let b = (a + 96) % 1024;
            let (from_a, from_b) = (&self.steps[a..a + 32], &self.steps[b..b + 32]);
            let (wa, wb) = window.split_at(32);
            for (o, (v, w)) in out.iter_mut().zip(from_a.iter().zip(wa)) {
                *o += v * w;
            }
            for (o, (v, w)) in out.iter_mut().zip(from_b.iter().zip(wb)) {
                *o += v * w;
            }
        }
    }
}

/// The inverse transform of a subband: its samples, with the tail of the
/// last granule's added, and the tail for the next.
fn transform(waves: &Waves, sub: &mut [f32; SUB], tail: &mut [f32; SUB], shape: Shape) {
    if sub.iter().all(|&v| v == 0.0) {
        *sub = std::mem::take(tail);
        return;
    }
    let mut out = [0.0; 36];
    let window = match shape {
        Shape::Short => {
            for w in 0..3 {
                for (p, (row, window)) in waves.short.iter().zip(&waves.short_window).enumerate() {
                    let lines = sub.iter().skip(w).step_by(3);
                    let v: f32 = lines.zip(row).map(|(v, r)| v * r).sum();
                    out[6 + 6 * w + p] += v * window;
                }
            }
            None
        }
        Shape::Long => Some(&waves.windows[0]),
        Shape::Start => Some(&waves.windows[1]),
        Shape::Stop => Some(&waves.windows[2]),
    };
    if let Some(window) = window {
        for (i, row) in waves.long.iter().enumerate() {
            let v: f32 = sub.iter().zip(row).map(|(v, r)| v * r).sum();
            if i < 9 {
                (out[i], out[17 - i]) = (v, -v);
            } else {
                (out[i + 9], out[44 - i]) = (v, v);
            }
        }
        out.iter_mut().zip(window).for_each(|(v, w)| *v *= w);
    }
    let (head, next) = out.split_at(SUB);
    for (v, (h, t)) in sub.iter_mut().zip(head.iter().zip(&*tail)) {
        *v = h + t;
    }
    tail.copy_from_slice(next);
}

/// The cosine transform (DCT-II, without scaling) of v, whose length is a
/// power of two, by halves. factors holds those of this length and then
/// those of the shorter ones; spare is as long as v.
fn cosine(v: &mut [f32], spare: &mut [f32], factors: &[f32]) {
    let half = v.len() / 2;
    if half == 0 {
        return;
    }
    let (now, shorter) = factors.split_at(half);
    let (even, odd) = spare.split_at_mut(half);
    let (front, back) = v.split_at_mut(half);
    let ends = front.iter().zip(back.iter().rev());
    for ((e, o), ((a, b), f)) in even.iter_mut().zip(&mut *odd).zip(ends.zip(now)) {
        *e = a + b;
        *o = (a - b) * f;
    }
    cosine(even, front, shorter);
    cosine(odd, back, shorter);
    let after = odd.iter().skip(1).chain(&[0.0]);
    for (to, (e, (o, next))) in v
        .chunks_exact_mut(2)
        .zip(even.iter().zip(odd.iter().zip(after)))
    {
        if let [a, b] = to {
            *a = *e;
            *b = o + next;
        }
    }
}

/// The first half of the filter bank's window and its middle, in 65536ths.
/// The second half mirrors it.
#[rustfmt::skip]
static BANK: [i32; 257] = [
    0, -1, -1, -1, -1, -1, -1, -2, -2, -2, -2, -3, -3, -4, -4, -5, -5, -6, -7, -7, -8,
    -9, -10, -11, -13, -14, -16, -17, -19, -21, -24, -26, -29, -31, -35, -38, -41, -45,
    -49, -53, -58, -63, -68, -73, -79, -85, -91, -97, -104, -111, -117, -125, -132,
    -139, -147, -154, -161, -169, -176, -183, -190, -196, -202, -208, 213, 218, 222,
    225, 227, 228, 228, 227, 224, 221, 215, 208, 200, 189, 177, 163, 146, 127, 106, 83,
    57, 29, -2, -36, -72, -111, -153, -197, -244, -294, -347, -401, -459, -519, -581,
    -645, -711, -779, -848, -919, -991, -1064, -1137, -1210, -1283, -1356, -1428, -1498,
    -1567, -1634, -1698, -1759, -1817, -1870, -1919, -1962, -2001, -2032, -2057, -2075,
    -2085, -2087, -2080, -2063, 2037, 2000, 1952, 1893, 1822, 1739, 1644, 1535, 1414,
    1280, 1131, 970, 794, 605, 402, 185, -45, -288, -545, -814, -1095, -1388, -1692,
    -2006, -2330, -2663, -3004, -3351, -3705, -4063, -4425, -4788, -5153, -5517, -5879,
    -6237, -6589, -6935, -7271, -7597, -7910, -8209, -8491, -8755, -8998, -9219, -9416,
    -9585, -9727, -9838, -9916, -9959, -9966, -9935, -9863, -9750, -9592, -9389, -9139,
    -8840, -8492, -8092, -7640, -7134, 6574, 5959, 5288, 4561, 3776, 2935, 2037, 1082,
    70, -998, -2122, -3300, -4533, -5818, -7154, -8540, -9975, -11455, -12980, -14548,
    -16155, -17799, -19478, -21189, -22929, -24694, -26482, -28289, -30112, -31947,
    -33791, -35640, -37489, -39336, -41176, -43006, -44821, -46617, -48390, -50137,
    -51853, -53534, -55178, -56778, -58333, -59838, -61289, -62684, -64019, -65290,
    -66494, -67629, -68692, -69679, -70590, -71420, -72169, -72835, -73415, -73908,
    -74313, -74630, -74856, -74992, 75038,
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_fast_transform_is_the_plain_one() {
        let waves = Waves::new();
        let v: [f32; 32] = std::array::from_fn(|i| ((i * i * 7) % 23) as f32 - 11.0);
        let mut fast = v;
        cosine(&mut fast, &mut [0.0; 32], &waves.cosines);
        for (n, got) in fast.iter().enumerate() {
            let plain = v.iter().enumerate().map(|(k, x)| {
                let turns = ((2 * k + 1) * n % 128) as f32;
                x * (PI / 64.0 * turns).cos()
            });
            let want: f32 = plain.sum();
            assert!((got - want).abs() < 1e-3, "{n}: {got}, not {want}");
        }
    }
}
