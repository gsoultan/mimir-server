// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Recordings as samples, a little at a time. Two hours of sound are more
//! than a gigabyte of samples, so only what a model hears next is made into
//! them; the rest stays as it was sent.

use std::f64::consts::PI;
use std::ops::Range;
use std::sync::{Mutex, PoisonError};
use std::thread;
use std::time::Duration;

use ferrostat::audio::Clip;
use mimir_os::cpus;

use crate::cancel::Cancel;
use crate::error::Result;
use crate::mp3;

/// How many bytes of a WAV file are read at once, or one sample of every
/// channel where that is more.
const PIECE: usize = 64 << 10;

/// About how many samples of a recording are worked on at once to change
/// its rate: 1 MB.
const HELD: usize = 1 << 18;

/// A WAV or MP3 file of which only the headers have been read.
pub(crate) struct Recording<'a> {
    /// Samples a second.
    rate: u32,
    /// How many samples it has, its channels mixed into one.
    len: usize,
    sound: Sound<'a>,
}

enum Sound<'a> {
    Wav(Wav<'a>),
    Mp3(Box<mp3::Reader<'a>>),
}

impl<'a> Recording<'a> {
    /// `None` for a file that is neither. An MP3 file is read for as long as
    /// `most`.
    pub fn open(b: &'a [u8], most: Duration) -> Option<Recording<'a>> {
        if let Some(wav) = Wav::open(b) {
            return Some(Recording {
                rate: wav.rate,
                len: wav.data.len() / wav.frame,
                sound: Sound::Wav(wav),
            });
        }
        let mp3 = mp3::Reader::open(b, most)?;
        Some(Recording {
            rate: mp3.rate(),
            len: mp3.left(),
            sound: Sound::Mp3(Box::new(mp3)),
        })
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn seconds(&self) -> f64 {
        seconds(self.len, self.rate)
    }

    /// Whether every sample is a number, which those of a WAV file of
    /// fractions may not be.
    pub fn is_finite(&self) -> bool {
        let Sound::Wav(wav) = &self.sound else {
            return true;
        };
        let (mut wav, mut some) = (wav.clone(), Vec::new());
        while wav.fractions && wav.more(&mut some) {
            if some.iter().any(|v| !v.is_finite()) {
                return false;
            }
            some.clear();
        }
        true
    }

    /// Adds the next few samples to `out`; false at the end.
    fn more(&mut self, out: &mut Vec<f32>) -> bool {
        match &mut self.sound {
            Sound::Wav(wav) => wav.more(out),
            Sound::Mp3(mp3) => mp3.more(out),
        }
    }

    /// All of it at once.
    pub fn whole(mut self) -> Clip {
        let mut samples = Vec::with_capacity(self.len);
        while self.more(&mut samples) {}
        Clip {
            samples,
            rate: self.rate,
        }
    }

    /// Its samples at another rate.
    pub fn at_rate(self, rate: u32) -> Samples<'a> {
        let filter = (rate != self.rate).then(|| Filter::new(self.rate, rate, self.len));
        Samples {
            rate,
            len: filter.as_ref().map_or(self.len, Filter::makes),
            from: self,
            filter,
            given: 0,
            held: Vec::new(),
            first: 0,
        }
    }
}

fn seconds(samples: usize, rate: u32) -> f64 {
    samples as f64 / f64::from(rate.max(1))
}

/// The samples of a WAV file, read piece by piece.
#[derive(Clone)]
struct Wav<'a> {
    /// The start of a file with samples of the same kind, up to how many
    /// bytes of them there are. Each piece is read as a file of its own.
    head: Vec<u8>,
    rate: u32,
    /// Its samples are fractions rather than whole numbers.
    fractions: bool,
    /// The bytes of one sample of every channel.
    frame: usize,
    /// What is still to be read.
    data: &'a [u8],
}

impl<'a> Wav<'a> {
    fn open(b: &'a [u8]) -> Option<Wav<'a>> {
        let (format, data) = chunks(b)?;
        // What is past the 26th byte says nothing of the samples.
        let format = format.get(..26).or(format.get(..format.len() & !1))?;
        let two = |at: usize| Some(u16::from_le_bytes(*format.get(at..)?.first_chunk()?));
        let kind = match two(0)? {
            0xfffe => two(24)?,
            kind => kind,
        };
        let mut head = b"RIFF\0\0\0\0WAVEfmt ".to_vec();
        head.extend(u32::try_from(format.len()).ok()?.to_le_bytes());
        head.extend(format);
        head.extend(b"data");
        let wav = Wav {
            rate: read(&head, &[])?.rate,
            head,
            fractions: kind == 3,
            frame: usize::from(two(2)?) * usize::from(two(14)? / 8),
            data,
        };
        (wav.frame > 0).then_some(wav)
    }

    fn more(&mut self, out: &mut Vec<f32>) -> bool {
        let frames = (PIECE / self.frame)
            .max(1)
            .min(self.data.len() / self.frame);
        let Some((piece, rest)) = self.data.split_at_checked(frames * self.frame) else {
            return false;
        };
        let Some(clip) = read(&self.head, piece).filter(|_| frames > 0) else {
            return false;
        };
        self.data = rest;
        out.extend(clip.samples);
        true
    }
}

/// Reads a WAV file made of the start of one and samples.
fn read(head: &[u8], data: &[u8]) -> Option<Clip> {
    let size = u32::try_from(data.len()).ok()?.to_le_bytes();
    Clip::read_wav(&[head, &size, data].concat()).ok()
}

/// What a WAV file says of its samples, and the samples: the last chunk of
/// each kind counts, and the file may end before the last is whole.
fn chunks(b: &[u8]) -> Option<(&[u8], &[u8])> {
    let (head, mut rest) = b.split_first_chunk::<12>()?;
    if !head.starts_with(b"RIFF") || !head.ends_with(b"WAVE") {
        return None;
    }
    let (mut format, mut data) = (None, None);
    while let Some((&[a, b, c, d, ref size @ ..], after)) = rest.split_first_chunk::<8>() {
        let size = usize::try_from(u32::from_le_bytes(*size)).ok()?;
        let body = after.get(..size).unwrap_or(after);
        match &[a, b, c, d] {
            b"fmt " if body.len() < 16 => return None,
            b"fmt " => format = Some(body),
            b"data" => data = Some(body),
            _ => {}
        }
        // Chunks are padded to an even size.
        rest = after.get(size.saturating_add(size % 2)..).unwrap_or(&[]);
    }
    Some((format?, data?))
}

/// The samples of a recording at another rate, from the first to the last:
/// to the bit those that [`Clip::resample`] makes of the whole. Of the
/// recording, 1 MB of samples is held at a time, or what one new sample is
/// made of where that is more: 35 MB at the highest rate a file can have.
pub(crate) struct Samples<'a> {
    from: Recording<'a>,
    /// What changes the rate, if it changes.
    filter: Option<Filter>,
    rate: u32,
    /// How many there are, and how many were given.
    len: usize,
    given: usize,
    /// Those of the recording that the next are made of, and the place of
    /// the first of them.
    held: Vec<f32>,
    first: usize,
}

impl Samples<'_> {
    pub fn len(&self) -> usize {
        self.len
    }

    pub fn seconds(&self) -> f64 {
        seconds(self.len, self.rate)
    }

    /// Replaces what is in `out` by the next `most` samples, or by what is
    /// left of them.
    pub fn next(&mut self, cancel: &Cancel, most: usize, out: &mut Vec<f32>) -> Result<()> {
        out.clear();
        out.resize(most.min(self.len - self.given), 0.0);
        let step = self.filter.as_ref().map_or(HELD, Filter::step);
        for some in out.chunks_mut(step) {
            cancel.check()?;
            self.make(some);
        }
        Ok(())
    }

    /// Makes the next few samples.
    fn make(&mut self, out: &mut [f32]) {
        let from = self.given;
        self.given += out.len();
        let need = match &self.filter {
            None => from..self.given,
            Some(f) => f.around(from).1.start..f.around(self.given - 1).1.end,
        };
        let done = need.start.saturating_sub(self.first).min(self.held.len());
        self.held.drain(..done);
        self.first += done;
        while self.first + self.held.len() < need.end && self.from.more(&mut self.held) {}
        match &self.filter {
            None => out.iter_mut().zip(&self.held).for_each(|(o, v)| *o = *v),
            Some(f) => f.make(from, out, &self.held, self.first),
        }
    }
}

/// Changes the rate of a recording by band-limited interpolation, as
/// [`Clip::resample`] does: a sample is the average of those around its time
/// in the recording, each weighed by a sinc under a Hann window.
struct Filter {
    /// How many samples it makes of one.
    ratio: f64,
    /// How many samples the recording has.
    len: usize,
    /// The highest frequency kept, 1 being the recording's highest.
    cutoff: f64,
    /// How far around its time a sample is made of others.
    reach: f64,
    /// The sine and cosine of the angles that the sinc and the window turn
    /// by from one sample to the next.
    sinc: (f64, f64),
    window: (f64, f64),
}

/// How many products one thread computes in about two milliseconds, which
/// isn't worth starting another.
const ALONE: f64 = 500_000.0;

impl Filter {
    fn new(from: u32, to: u32, len: usize) -> Filter {
        let ratio = f64::from(to) / f64::from(from);
        let cutoff = ratio.min(1.0);
        let reach = 16.0 / cutoff;
        Filter {
            ratio,
            len,
            cutoff,
            reach,
            sinc: (PI * cutoff).sin_cos(),
            window: (PI / reach).sin_cos(),
        }
    }

    /// How many samples it makes.
    fn makes(&self) -> usize {
        (self.len as f64 * self.ratio).floor() as usize
    }

    /// How many samples are made of about [`HELD`].
    fn step(&self) -> usize {
        ((HELD as f64 * self.ratio) as usize).max(1)
    }

    /// When sample `i` is in the recording, and those it is made of.
    fn around(&self, i: usize) -> (f64, Range<usize>) {
        let at = i as f64 / self.ratio;
        let first = (at - self.reach).ceil().max(0.0) as usize;
        let last = ((at + self.reach).floor() as usize).min(self.len.saturating_sub(1));
        (at, first..last.max(first) + 1)
    }

    /// Makes the samples from `from` on, of those `held`, the first of which
    /// is number `first`. Every CPU takes part when it takes long.
    fn make(&self, from: usize, out: &mut [f32], held: &[f32], first: usize) {
        let work = out.len() as f64 * 2.0 * self.reach;
        let threads = if work < ALONE { 1 } else { cpus::count() };
        let size = out.len().div_ceil(4 * threads).max(1);
        let parts = Mutex::new(out.chunks_mut(size).enumerate());
        let take_part = || loop {
            let next = parts.lock().unwrap_or_else(PoisonError::into_inner).next();
            let Some((n, part)) = next else { break };
            for (i, v) in part.iter_mut().enumerate() {
                *v = self.sample(from + n * size + i, held, first);
            }
        };
        thread::scope(|s| {
            for _ in 1..threads {
                // The others do what one that can't be started would have.
                let _ = thread::Builder::new().spawn_scoped(s, take_part);
            }
            take_part();
        });
    }

    /// The angles of the sinc and of the window are turned by a fixed step
    /// from sample to sample, which is far quicker than a sine of each. The
    /// order of the operations is that of [`Clip::resample`], or the last
    /// bits would differ.
    fn sample(&self, i: usize, held: &[f32], first: usize) -> f32 {
        let (at, around) = self.around(i);
        let ahead = at - around.start as f64;
        let ((s1, c1), (s2, c2)) = (self.sinc, self.window);
        let (mut sa, mut ca) = (PI * self.cutoff * ahead).sin_cos();
        let (mut sb, mut cb) = (PI * ahead / self.reach).sin_cos();
        let (mut sum, mut weights) = (0.0, 0.0);
        let around = around.start.saturating_sub(first)..around.end.saturating_sub(first);
        for (n, &v) in held.get(around).unwrap_or_default().iter().enumerate() {
            let x = (ahead - n as f64) * self.cutoff;
            let sinc = if x.abs() < 1e-9 { 1.0 } else { sa / (PI * x) };
            let weight = sinc * self.cutoff * (0.5 + 0.5 * cb);
            sum += weight * f64::from(v);
            weights += weight;
            (sa, ca) = (sa * c1 - ca * s1, ca * c1 + sa * s1);
            (sb, cb) = (sb * c2 - cb * s2, cb * c2 + sb * s2);
        }
        if weights != 0.0 {
            sum /= weights;
        }
        sum as f32
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    const HOURS: Duration = Duration::from_secs(7200);

    /// A WAV file of the given kind, whose chunks may be followed by others.
    fn wav(format: &[u8], data: &[u8]) -> Vec<u8> {
        let chunk = |id: &[u8], body: &[u8]| {
            let size = u32::try_from(body.len()).unwrap().to_le_bytes();
            [id, &size, body, &[0][..body.len() % 2]].concat()
        };
        let chunks = [
            chunk(b"LIST", b"odd"),
            chunk(b"fmt ", format),
            chunk(b"data", data),
        ];
        [&b"RIFF\0\0\0\0WAVE"[..], &chunks.concat()].concat()
    }

    /// What the format chunk of a WAV file says.
    fn format(kind: u16, channels: u16, bits: u16, rate: u32) -> Vec<u8> {
        let mut b = [kind, channels].map(u16::to_le_bytes).concat();
        b.extend([rate, 0].map(u32::to_le_bytes).concat());
        b.extend([0, bits].map(u16::to_le_bytes).concat());
        b
    }

    /// The same few bytes each time.
    struct Dice(u32);

    impl Dice {
        fn roll(&mut self, n: usize) -> usize {
            self.0 = self.0.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (self.0 >> 8) as usize % n
        }

        fn bytes(&mut self, n: usize) -> Vec<u8> {
            (0..n).map(|_| self.roll(256) as u8).collect()
        }
    }

    fn bits(samples: &[f32]) -> Vec<u32> {
        samples.iter().map(|v| v.to_bits()).collect()
    }

    /// Reads a file in pieces and at once, and says whether it is a WAV
    /// file.
    fn same_as_whole(b: &[u8]) -> bool {
        let read = Recording::open(b, HOURS);
        let Ok(want) = Clip::read_wav(b) else {
            assert!(read.is_none());
            return false;
        };
        let read = read.unwrap();
        assert_eq!((read.rate, read.len), (want.rate, want.samples.len()));
        assert_eq!(read.is_finite(), want.samples.iter().all(|v| v.is_finite()));
        assert_eq!(bits(&read.whole().samples), bits(&want.samples));
        true
    }

    #[test]
    fn a_wav_file_is_read_in_pieces_as_at_once() {
        let mut dice = Dice(7);
        let mut kinds = Vec::new();
        for (kind, bits) in [(1, 8), (1, 16), (1, 24), (1, 32), (3, 32), (3, 64)] {
            for channels in [1, 2, 7] {
                kinds.push(format(kind, channels, bits, 44_100));
            }
        }
        // One that says its kind further on, and one with more channels than
        // fit into a piece.
        let mut long = format(0xfffe, 2, 16, 8_000);
        long.extend(b"\x16\0\x10\0\0\0\0\0\x01\0and more");
        kinds.extend([long, format(1, 40_000, 16, 8_000)]);
        for kind in &kinds {
            let data = dice.bytes(3 * PIECE + 5);
            assert!(same_as_whole(&wav(kind, &data)), "{kind:?}");
        }
        assert!(same_as_whole(&wav(&kinds[1], &[])));
        // Whatever is broken in one, it is the same as well.
        let mut read = 0;
        for i in 0..4000 {
            // The last one has more bytes a sample than there are here.
            let mut b = wav(&kinds[i % (kinds.len() - 1)], &dice.bytes(90));
            for _ in 0..=dice.roll(3) {
                let at = dice.roll(80);
                b[at] = [0, 1, 3, 16, 255, dice.roll(256) as u8][dice.roll(6)];
            }
            b.truncate(b.len() - dice.roll(60));
            read += usize::from(same_as_whole(&b));
        }
        assert!((1000..3500).contains(&read), "{read}");
    }

    /// All samples at another rate, asked for a few at a time, and the most
    /// of the recording that were held meanwhile.
    fn in_parts(from: Recording<'_>, rate: u32, most: usize) -> (Vec<f32>, usize) {
        let mut samples = from.at_rate(rate);
        let (mut all, mut part, mut held) = (Vec::new(), Vec::new(), 0);
        while all.len() < samples.len() {
            samples.next(&Cancel::new(), most, &mut part).unwrap();
            assert_eq!(part.len(), most.min(samples.len() - all.len()));
            all.extend(&part);
            held = held.max(samples.held.len());
        }
        samples.next(&Cancel::new(), most, &mut part).unwrap();
        assert!(part.is_empty());
        (all, held)
    }

    #[test]
    fn another_rate_sounds_as_if_it_were_changed_at_once() {
        let mut dice = Dice(3);
        for (rate, len, most) in [
            (44_100, 20_011, 1000),
            (44_100, 2 * HELD + 7, 60_000),
            (48_000, 9_001, 777),
            (22_050, 9_000, 100_000),
            (8_000, 5_000, 4097),
            (15_999, 5_000, 1),
            (16_000, HELD + PIECE, 100_000),
            (3, 9, 5_000),
            (4_000_000_000, 700_000, 1),
            (48_000, 2, 10),
        ] {
            let b = wav(&format(1, 1, 8, rate), &dice.bytes(len));
            let want = Clip::read_wav(&b).unwrap().resample(16_000).unwrap();
            let (got, held) = in_parts(Recording::open(&b, HOURS).unwrap(), 16_000, most);
            assert_eq!(bits(&got), bits(&want.samples), "{len} at {rate}");
            let reach = Filter::new(rate, 16_000, len).reach as usize;
            assert!(held <= HELD + PIECE + 2 * reach + 2, "{held} at {rate}");
        }
        let tone = concat!(env!("CARGO_MANIFEST_DIR"), "/../../testdata/tone.mp3");
        let b = std::fs::read(tone).unwrap();
        let open = || Recording::open(&b, HOURS).unwrap();
        let want = open().whole().resample(16_000).unwrap();
        assert_eq!(
            bits(&in_parts(open(), 16_000, 5_000).0),
            bits(&want.samples)
        );
        // Only as much as was asked for.
        let short = Recording::open(&b, Duration::from_secs(1)).unwrap();
        let rate = short.rate as usize;
        assert_eq!(short.len, rate);
        assert_eq!(short.whole().samples, open().whole().samples[..rate]);
    }

    #[test]
    fn whoever_stops_listening_is_done_at_once() {
        let b = wav(&format(1, 1, 8, 1), &[100; 7200]);
        let mut samples = Recording::open(&b, HOURS).unwrap().at_rate(16_000);
        assert_eq!((samples.len(), samples.seconds()), (115_200_000, 7200.0));
        let gone = Cancel::new();
        gone.cancel();
        let mut part = Vec::new();
        assert!(samples.next(&gone, 480_000, &mut part).is_err());
        samples.next(&Cancel::new(), 10, &mut part).unwrap();
        assert_eq!(part.len(), 10);
    }
}
