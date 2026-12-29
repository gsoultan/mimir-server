// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Decoding the frames of an MP3 file: what a frame says of its granules,
//! and from that their frequency lines.

use std::f32::consts::{FRAC_1_SQRT_2, PI};
use std::ops::Range;

use super::bits::Bits;
use super::huffman::{Choice, Tables};
use super::synthesis::{Channel, Shape, Waves, LINES};
use super::Header;

/// How far back a frame's data may start in the frames before it, in bytes.
const RESERVOIR: usize = 511;

/// The most scale factor bands a granule has: 13 of three short windows.
const BANDS: usize = 39;

/// What a frame says of one channel of one granule.
#[derive(Clone, Copy, Default)]
struct Granule {
    /// How many bits its scale factors and lines take.
    length: usize,
    /// How many pairs of lines come before the quadruples.
    pairs: usize,
    /// How loud it is, in quarters of a power of two.
    gain: i32,
    /// Says how many bits its scale factors have.
    compress: u32,
    shape: Shape,
    /// Its lowest lines have long windows though the others are short.
    mixed: bool,
    tables: [u32; 3],
    /// How much softer each short window is, in powers of four.
    softer: [i32; 3],
    /// How many bands the first two regions of tables span; `None` as is
    /// usual beside short windows.
    regions: Option<[usize; 2]>,
    /// The scale factors of high bands count for more.
    raised: bool,
    /// Scale factors count double.
    doubled: bool,
    second_quads: bool,
}

/// The lines of one channel of a granule and the scale factors they came
/// with.
struct Spectrum {
    lines: [f32; LINES],
    factors: [u8; BANDS],
    /// The factors from which on a band is no place between left and right.
    no_place: [u8; BANDS],
}

/// A band of lines that share a scale factor.
#[derive(Clone)]
struct Band {
    lines: Range<usize>,
    /// Which of the three short windows it is of; `None` for a long one.
    window: Option<usize>,
}

/// The bands of a sampling rate for each way windows are laid out.
struct Bands {
    long: Vec<Band>,
    short: Vec<Band>,
    mixed: Vec<Band>,
}

impl Bands {
    fn new(header: &Header) -> Bands {
        let (long, short) = header.band_widths();
        let mut at = 0;
        let long: Vec<Band> = long
            .iter()
            .map(|&width| {
                at += usize::from(width);
                Band {
                    lines: at - usize::from(width)..at,
                    window: None,
                }
            })
            .collect();
        let mut at = 0;
        let short: Vec<Band> = short
            .iter()
            .flat_map(|&width| (0..3).map(move |w| (usize::from(width), w)))
            .map(|(width, w)| {
                at += width;
                Band {
                    lines: at - width..at,
                    window: Some(w),
                }
            })
            .collect();
        let low = long.iter().take_while(|b| b.lines.end <= MIXED);
        let high = short.iter().filter(|b| b.lines.start >= MIXED);
        let mixed = low.chain(high).cloned().collect();
        Bands { long, short, mixed }
    }

    fn of(&self, g: &Granule) -> &[Band] {
        match (g.shape, g.mixed) {
            (Shape::Short, false) => &self.short,
            (Shape::Short, true) => &self.mixed,
            _ => &self.long,
        }
    }
}

/// How many lines of a mixed granule have long windows.
const MIXED: usize = 36;

/// How much more the scale factors of high bands count with
/// [`Granule::raised`].
const RAISE: [u8; 22] = [
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 3, 3, 3, 2, 0,
];

/// Decodes the frames of one MP3 file, in order.
pub(super) struct Decoder {
    tables: Tables,
    waves: Waves,
    /// The numbers up to 15 + 2^13 to the power of 4/3.
    powers: Vec<f32>,
    bands: Bands,
    channels: [Channel; 2],
    /// The data of the last frames, and of this one at the end.
    data: Vec<u8>,
}

impl Decoder {
    /// For a file whose frames have the sampling rate and version of
    /// header.
    pub(super) fn new(header: &Header) -> Decoder {
        Decoder {
            tables: Tables::new(),
            waves: Waves::new(),
            powers: (0..15 + (1 << 13))
                .map(|n| (n as f32).powf(4.0 / 3.0))
                .collect(),
            bands: Bands::new(header),
            channels: [Channel::new(), Channel::new()],
            data: Vec::with_capacity(4096),
        }
    }

    /// Decodes a frame, body being what follows its header, and adds its
    /// samples to out, the channels mixed into one. A frame that can't be
    /// decoded, such as one that needs data from before the file's start,
    /// is silent.
    pub(super) fn frame(&mut self, header: &Header, body: &[u8], out: &mut Vec<f32>) {
        let body = body
            .get(if header.checked { 2 } else { 0 }..)
            .unwrap_or(&[]);
        let (side, data) = body.split_at(body.len().min(header.side_info()));
        let mut side = Bits::new(side);
        let back = side.take(if header.halved { 8 } else { 9 }) as usize;
        side.skip(match (header.halved, header.channels) {
            (false, 1) => 5,
            (false, _) => 3,
            (true, 1) => 1,
            (true, _) => 2,
        });
        let mut shared = [0; 2];
        if !header.halved {
            for s in shared.iter_mut().take(header.channels) {
                *s = side.take(4);
            }
        }

        let kept = self.data.len().min(RESERVOIR);
        self.data.drain(..self.data.len() - kept);
        self.data.extend_from_slice(data);
        let whole = std::mem::take(&mut self.data);
        // Where this frame's data starts, if the file has it all.
        let mut bits = kept
            .checked_sub(back)
            .and_then(|at| whole.get(at..))
            .map(Bits::new);
        let mut before = [[0; BANDS]; 2];
        for granule in 0..header.granules() {
            let mut said = [Granule::default(); 2];
            for (c, g) in said.iter_mut().enumerate().take(header.channels) {
                *g = granule_of(&mut side, header, c);
            }
            let mut both = [Spectrum::silent(), Spectrum::silent()];
            for (c, (s, g)) in both.iter_mut().zip(&said).enumerate().take(header.channels) {
                let Some(bits) = &mut bits else { break };
                let end = bits.at() + g.length;
                let shared = if granule > 0 { shared[c] } else { 0 };
                s.read_factors(bits, header, g, c, shared, &before[c]);
                before[c] = s.factors;
                self.read_lines(bits, g, end, s);
                bits.go_to(end);
            }
            self.play(header, &said, &mut both, out);
        }
        self.data = whole;
    }

    /// Reads a granule's lines, which end at bit `end`, and scales them.
    fn read_lines(&self, bits: &mut Bits<'_>, g: &Granule, end: usize, s: &mut Spectrum) {
        if g.pairs > LINES / 2 {
            return;
        }
        let mut values = [0i32; LINES];
        let start = |band: usize| self.bands.long.get(band).map_or(LINES, |b| b.lines.start);
        let (first, second) = match (g.regions, g.shape) {
            (Some([a, b]), _) => (start(a + 1), start(a + b + 2)),
            (None, Shape::Short) => {
                let third = self.bands.short.get(9);
                (third.map_or(LINES, |b| b.lines.start), LINES)
            }
            (None, _) => (start(8), LINES),
        };
        let choices = g.tables.map(Choice::of);
        let (pairs, quads) = values.split_at_mut(2 * g.pairs);
        let (pairs, _) = pairs.as_chunks_mut::<2>();
        for (i, pair) in pairs.iter_mut().enumerate() {
            let region = usize::from(2 * i >= first) + usize::from(2 * i >= second);
            *pair = self.tables.pair(bits, choices[region]);
        }
        let (quads, _) = quads.as_chunks_mut::<4>();
        for quad in quads {
            if bits.at() >= end {
                break;
            }
            *quad = self.tables.quad(bits, g.second_quads);
            if bits.at() > end {
                // The last bits were none of the lines.
                *quad = [0; 4];
            }
        }
        for (i, band) in self.bands.of(g).iter().enumerate() {
            let mut quarters = g.gain;
            let mut factor = i32::from(s.factors[i]);
            match band.window {
                Some(w) => quarters -= 8 * g.softer[w],
                None if g.raised => factor += i32::from(RAISE[i.min(21)]),
                None => {}
            }
            quarters -= factor * if g.doubled { 4 } else { 2 };
            let scale = (quarters as f32 / 4.0).exp2();
            let range = band.lines.clone();
            for (to, &v) in s.lines[range.clone()].iter_mut().zip(&values[range]) {
                let size = self.powers.get(v.unsigned_abs() as usize);
                let size = size.copied().unwrap_or(0.0) * scale;
                *to = if v < 0 { -size } else { size };
            }
        }
    }

    /// Turns the lines of a granule's channels into sound.
    fn play(
        &mut self,
        header: &Header,
        said: &[Granule; 2],
        both: &mut [Spectrum; 2],
        out: &mut Vec<f32>,
    ) {
        if header.channels == 2 {
            stereo(header, &said[1], self.bands.of(&said[1]), both);
        }
        let start = out.len();
        let channels = both.iter_mut().zip(said).zip(&mut self.channels);
        for (c, ((s, g), channel)) in channels.enumerate().take(header.channels) {
            let short = g.shape == Shape::Short;
            if short {
                interleave(self.bands.of(g), &mut s.lines);
            }
            let joined = match (short, g.mixed) {
                (false, _) => LINES,
                (true, true) => MIXED,
                (true, false) => 0,
            };
            smooth(&mut s.lines[..joined]);
            channel.play(&self.waves, &mut s.lines, g.shape, g.mixed);
            let samples = s.lines.iter().map(|v| v.clamp(-1.0, 1.0));
            if c == 0 {
                out.extend(samples);
            } else {
                let mixed = out.iter_mut().skip(start);
                mixed.zip(samples).for_each(|(l, r)| *l = (*l + r) / 2.0);
            }
        }
    }
}

impl Spectrum {
    fn silent() -> Spectrum {
        Spectrum {
            lines: [0.0; LINES],
            factors: [0; BANDS],
            no_place: [7; BANDS],
        }
    }

    /// Reads the scale factors of a granule of channel c. Those of the
    /// groups shared has a bit for are the ones of the granule before.
    fn read_factors(
        &mut self,
        bits: &mut Bits<'_>,
        header: &Header,
        g: &Granule,
        c: usize,
        shared: u32,
        before: &[u8; BANDS],
    ) {
        let groups = factor_groups(header, g, c);
        let mut at = 0;
        for (i, (count, length)) in groups.into_iter().enumerate() {
            let long = g.shape != Shape::Short;
            let same = long && shared & (8 >> i) != 0;
            for band in at..(at + count).min(BANDS) {
                if same {
                    self.factors[band] = before[band];
                } else {
                    self.factors[band] = bits.take(length) as u8;
                }
                if header.halved {
                    self.no_place[band] = match length {
                        0 => u8::MAX,
                        n => ((1u32 << n) - 1) as u8,
                    };
                }
            }
            at += count;
        }
    }
}

/// How many scale factors come with how many bits each.
fn factor_groups(header: &Header, g: &Granule, c: usize) -> [(usize, u32); 4] {
    let short = g.shape == Shape::Short;
    if !header.halved {
        const LENGTHS: [(u32, u32); 16] = [
            (0, 0),
            (0, 1),
            (0, 2),
            (0, 3),
            (3, 0),
            (1, 1),
            (1, 2),
            (1, 3),
            (2, 1),
            (2, 2),
            (2, 3),
            (3, 1),
            (3, 2),
            (3, 3),
            (4, 2),
            (4, 3),
        ];
        let (low, high) = LENGTHS[g.compress as usize % 16];
        return match (short, g.mixed) {
            (false, _) => [(6, low), (5, low), (5, high), (5, high)],
            (true, false) => [(18, low), (18, high), (0, 0), (0, 0)],
            (true, true) => [(17, low), (18, high), (0, 0), (0, 0)],
        };
    }
    const COUNTS: [[[usize; 4]; 3]; 6] = [
        [[6, 5, 5, 5], [9, 9, 9, 9], [6, 9, 9, 9]],
        [[6, 5, 7, 3], [9, 9, 12, 6], [6, 9, 12, 6]],
        [[11, 10, 0, 0], [18, 18, 0, 0], [15, 18, 0, 0]],
        [[7, 7, 7, 0], [12, 12, 12, 0], [6, 15, 12, 0]],
        [[6, 6, 6, 3], [12, 9, 9, 6], [6, 12, 9, 6]],
        [[8, 8, 5, 0], [15, 12, 9, 0], [6, 18, 9, 0]],
    ];
    let n = g.compress;
    let (row, lengths) = if header.placed && c == 1 {
        match n / 2 {
            n @ 0..180 => (3, [n / 36, n / 6 % 6, n % 6, 0]),
            n @ 180..244 => (4, [(n - 180) / 16, (n - 180) / 4 % 4, n % 4, 0]),
            n => (5, [(n - 244) / 3, (n - 244) % 3, 0, 0]),
        }
    } else {
        match n {
            0..400 => (0, [n / 80, n / 16 % 5, n / 4 % 4, n % 4]),
            400..500 => (1, [(n - 400) / 20, (n - 400) / 4 % 5, n % 4, 0]),
            _ => (2, [(n - 500) / 3, (n - 500) % 3, 0, 0]),
        }
    };
    let counts = COUNTS[row][usize::from(short) + usize::from(short && g.mixed)];
    std::array::from_fn(|i| (counts[i], lengths[i]))
}

/// Reads what a frame says of channel c of a granule.
fn granule_of(side: &mut Bits<'_>, header: &Header, c: usize) -> Granule {
    let mut g = Granule {
        length: side.take(12) as usize,
        pairs: side.take(9) as usize,
        gain: side.take(8) as i32 - 210,
        compress: side.take(if header.halved { 9 } else { 4 }),
        ..Granule::default()
    };
    if side.bit() {
        g.shape = match side.take(2) {
            0 => Shape::Long,
            1 => Shape::Start,
            2 => Shape::Short,
            _ => Shape::Stop,
        };
        g.mixed = side.bit();
        g.tables = [side.take(5), side.take(5), 0];
        g.softer = std::array::from_fn(|_| side.take(3) as i32);
    } else {
        g.tables = std::array::from_fn(|_| side.take(5));
        g.regions = Some([side.take(4) as usize, side.take(3) as usize]);
    }
    // At half the sampling rates the lengths of the factors say it.
    g.raised = if header.halved {
        g.compress >= 500 && !(header.placed && c == 1)
    } else {
        side.bit()
    };
    g.doubled = side.bit();
    g.second_quads = side.bit();
    g
}

/// Undoes how two channels were stored together: as their sum and
/// difference, or, above the last line of the right one, as one channel
/// and its place between left and right.
fn stereo(header: &Header, right: &Granule, bands: &[Band], both: &mut [Spectrum; 2]) {
    let [l, r] = both;
    let split = |l: &mut [f32], r: &mut [f32]| {
        for (l, r) in l.iter_mut().zip(r) {
            (*l, *r) = ((*l + *r) * FRAC_1_SQRT_2, (*l - *r) * FRAC_1_SQRT_2);
        }
    };
    if !header.placed {
        if header.summed {
            split(&mut l.lines, &mut r.lines);
        }
        return;
    }
    // Each short window has a last line of its own; a long one has that of
    // all.
    let mut sounds = [false; 3];
    let last = bands.len().saturating_sub(1);
    for (i, band) in bands.iter().enumerate().rev() {
        let (l_lines, r_lines) = (
            &mut l.lines[band.lines.clone()],
            &mut r.lines[band.lines.clone()],
        );
        let heard = r_lines.iter().any(|&v| v != 0.0);
        let placed = match band.window {
            Some(w) => {
                sounds[w] |= heard;
                !sounds[w]
            }
            None => {
                sounds[0] |= heard;
                !sounds.contains(&true)
            }
        };
        // The last band has no factor of its own but that of the one below.
        let step = if band.window.is_some() { 3 } else { 1 };
        let from = if i + step > last {
            i.saturating_sub(step)
        } else {
            i
        };
        let place = r.factors[from];
        if placed && place < r.no_place[from] {
            let (left, right) = place_of(header, right, place);
            for (l, r) in l_lines.iter_mut().zip(r_lines) {
                (*l, *r) = (*l * left, *l * right);
            }
        } else if header.summed {
            split(l_lines, r_lines);
        }
    }
}

/// How loud a place between left and right is on each side.
fn place_of(header: &Header, g: &Granule, place: u8) -> (f32, f32) {
    let place = f32::from(place);
    if !header.halved {
        let ratio = (place * PI / 12.0).tan();
        return if place >= 6.0 {
            (1.0, 0.0)
        } else {
            (ratio / (1.0 + ratio), 1.0 / (1.0 + ratio))
        };
    }
    let step = if g.compress % 2 == 1 { -0.5 } else { -0.25 };
    let softer = (step * ((place + 1.0) / 2.0).floor()).exp2();
    if place % 2.0 == 1.0 {
        (softer, 1.0)
    } else {
        (1.0, softer)
    }
}

/// Puts the lines of three short windows, stored one window after another
/// in each band, side by side, as their transform takes them.
fn interleave(bands: &[Band], lines: &mut [f32; LINES]) {
    let old = *lines;
    for band in bands {
        let Some(window) = band.window else { continue };
        // Where the first of the three windows starts.
        let first = band.lines.start - window * band.lines.len();
        let to = lines.iter_mut().skip(first + window).step_by(3);
        for (to, v) in to.zip(&old[band.lines.clone()]) {
            *to = *v;
        }
    }
}

/// Undoes at the borders of long-windowed subbands what kept each from
/// sounding in the next.
fn smooth(lines: &mut [f32]) {
    const C: [f32; 8] = [
        -0.6, -0.535, -0.33, -0.185, -0.095, -0.041, -0.0142, -0.0037,
    ];
    let own = C.map(|c| 1.0 / (1.0 + c * c).sqrt());
    for at in (18..lines.len()).step_by(18) {
        let (below, above) = lines.split_at_mut(at);
        let pairs = below.iter_mut().rev().zip(above);
        for ((b, a), (own, c)) in pairs.zip(own.iter().zip(C)) {
            (*b, *a) = (*b * own - *a * own * c, *a * own + *b * own * c);
        }
    }
}
