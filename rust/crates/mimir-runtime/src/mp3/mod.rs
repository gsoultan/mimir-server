// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Reading MP3 files: MPEG 1, 2 and 2.5, Layer III, of any bitrate but a
//! free one.

mod bits;
mod huffman;
mod layer3;
mod synthesis;

use std::time::Duration;

use ferrostat::audio::Clip;
use layer3::Decoder;
use synthesis::LINES;

/// How far into a file its first frame may start, after its tags.
const LEAD: usize = 64 << 10;

/// Decodes an MP3 file into one channel, for as long as most, or returns
/// `None` if it isn't one. A damaged frame is silent, and what is between
/// frames is skipped.
pub(crate) fn read(file: &[u8], most: Duration) -> Option<Clip> {
    let file = after_tags(file);
    let start = (0..file.len().min(LEAD)).find(|&at| is_frame(file, at, None))?;
    let first = Header::at(file, start)?;
    let most = most.as_secs().saturating_mul(first.rate.into());
    let most = usize::try_from(most).unwrap_or(usize::MAX);
    let mut decoder = Decoder::new(&first);
    // As many as there are if all frames are as long as the first.
    let frames = (file.len() - start) / first.size;
    let guess = frames.saturating_mul(first.granules() * LINES);
    let mut samples = Vec::with_capacity(guess.min(most));
    let mut at = start;
    while samples.len() < most {
        let next = Header::at(file, at).filter(|h| h.goes_with(&first));
        if let Some(header) = next {
            let Some(body) = file.get(at + 4..at + header.size) else {
                break;
            };
            decoder.frame(&header, body, &mut samples);
            at += header.size;
        } else {
            let rest = at..file.len();
            match rest
                .into_iter()
                .find(|&at| is_frame(file, at, Some(&first)))
            {
                Some(found) => at = found,
                None => break,
            }
        }
    }
    samples.truncate(most);
    (!samples.is_empty()).then_some(Clip {
        samples,
        rate: first.rate,
    })
}

/// What follows the tags at the start of a file, which hold its title and
/// often a picture.
fn after_tags(file: &[u8]) -> &[u8] {
    let size = match file {
        [b'T', b'A', b'G', ..] => 128,
        [b'I', b'D', b'3', _, _, _, a, b, c, d, ..] => {
            let size = [a, b, c, d]
                .iter()
                .fold(0, |n, &&b| n << 7 | usize::from(b & 127));
            size + 10
        }
        _ => 0,
    };
    file.get(size..).unwrap_or(&[])
}

/// Whether a frame starts at the given byte, one like first if there is a
/// first, which the next frame or the end of the file follows. One header
/// alone is easily found in any file.
fn is_frame(file: &[u8], at: usize, first: Option<&Header>) -> bool {
    let Some(header) = Header::at(file, at) else {
        return false;
    };
    if first.is_some_and(|f| !header.goes_with(f)) {
        return false;
    }
    let end = at + header.size;
    match Header::at(file, end) {
        Some(next) => next.goes_with(&header),
        None => end == file.len(),
    }
}

/// What the first four bytes of a frame say.
#[derive(Clone, Copy, Debug)]
struct Header {
    version: Version,
    /// Samples a second.
    rate: u32,
    /// The frame's length in bytes.
    size: usize,
    /// A checksum follows, which is skipped.
    checked: bool,
    /// 1 or 2.
    channels: usize,
    /// The channels are stored as their sum and difference.
    summed: bool,
    /// The right channel's high lines are stored as places between left
    /// and right.
    placed: bool,
    /// Of MPEG 2 or 2.5, whose frames hold half as much.
    halved: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Version {
    One,
    Two,
    TwoAndAHalf,
}

impl Header {
    /// The header at the given byte, if there is one.
    fn at(file: &[u8], at: usize) -> Option<Header> {
        let &[sync, kind, speed, mode] = file.get(at..)?.first_chunk()?;
        if sync != 0xff || kind & 0xe6 != 0xe2 {
            return None; // no sync word, or not Layer III
        }
        let version = match kind >> 3 & 3 {
            0 => Version::TwoAndAHalf,
            2 => Version::Two,
            3 => Version::One,
            _ => return None,
        };
        let halved = version != Version::One;
        let kilobits: [u32; 14] = if halved {
            [8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160]
        } else {
            [
                32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320,
            ]
        };
        let bitrate = 1000 * kilobits.get(usize::from(speed >> 4).checked_sub(1)?)?;
        let rate: u32 = [44_100, 48_000, 32_000].get(usize::from(speed >> 2 & 3))?
            >> match version {
                Version::One => 0,
                Version::Two => 1,
                Version::TwoAndAHalf => 2,
            };
        let bytes = if halved { 72 } else { 144 } * bitrate / rate;
        let joint = mode >> 6 == 1;
        let header = Header {
            version,
            rate,
            size: bytes as usize + usize::from(speed >> 1 & 1),
            checked: kind & 1 == 0,
            channels: if mode >> 6 == 3 { 1 } else { 2 },
            summed: joint && mode & 0x20 != 0,
            placed: joint && mode & 0x10 != 0,
            halved,
        };
        // An emphasis of 2 is reserved.
        (mode & 3 != 2 && header.size > 4).then_some(header)
    }

    /// Whether a frame with this header can be of the same recording as
    /// one with the other.
    fn goes_with(&self, other: &Header) -> bool {
        (self.version, self.rate) == (other.version, other.rate)
    }

    /// How many granules of [`LINES`] samples a frame has.
    fn granules(&self) -> usize {
        if self.halved {
            1
        } else {
            2
        }
    }

    /// How many bytes tell of the granules before their data.
    fn side_info(&self) -> usize {
        match (self.halved, self.channels) {
            (false, 1) | (true, 2) => 17,
            (false, _) => 32,
            (true, _) => 9,
        }
    }

    /// How many lines each scale factor band has, for long windows and for
    /// each of three short ones.
    fn band_widths(&self) -> (&'static [u8; 22], &'static [u8; 13]) {
        const HALF: &[u8; 22] = &[
            6, 6, 6, 6, 6, 6, 8, 10, 12, 14, 16, 20, 24, 28, 32, 38, 46, 52, 60, 68, 58, 54,
        ];
        match self.rate {
            44_100 => (
                &[
                    4, 4, 4, 4, 4, 4, 6, 6, 8, 8, 10, 12, 16, 20, 24, 28, 34, 42, 50, 54, 76, 158,
                ],
                &[4, 4, 4, 4, 6, 8, 10, 12, 14, 18, 22, 30, 56],
            ),
            48_000 => (
                &[
                    4, 4, 4, 4, 4, 4, 6, 6, 6, 8, 10, 12, 16, 18, 22, 28, 34, 40, 46, 54, 54, 192,
                ],
                &[4, 4, 4, 4, 6, 6, 10, 12, 14, 16, 20, 26, 66],
            ),
            32_000 => (
                &[
                    4, 4, 4, 4, 4, 4, 6, 6, 8, 10, 12, 16, 20, 24, 30, 38, 46, 56, 68, 84, 102, 26,
                ],
                &[4, 4, 4, 4, 6, 8, 12, 16, 20, 26, 34, 42, 12],
            ),
            22_050 => (HALF, &[4, 4, 4, 6, 6, 8, 10, 14, 18, 26, 32, 42, 18]),
            24_000 => (
                &[
                    6, 6, 6, 6, 6, 6, 8, 10, 12, 14, 16, 18, 22, 26, 32, 38, 46, 54, 62, 70, 76, 36,
                ],
                &[4, 4, 4, 6, 8, 10, 12, 14, 18, 24, 32, 44, 12],
            ),
            8_000 => (
                &[
                    12, 12, 12, 12, 12, 12, 16, 20, 24, 28, 32, 40, 48, 56, 64, 76, 90, 2, 2, 2, 2,
                    2,
                ],
                &[8, 8, 8, 12, 16, 20, 24, 28, 36, 2, 2, 2, 26],
            ),
            // 16,000, 11,025 and 12,000
            _ => (HALF, &[4, 4, 4, 6, 8, 10, 12, 14, 18, 24, 30, 40, 18]),
        }
    }
}
