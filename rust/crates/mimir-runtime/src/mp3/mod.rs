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

use layer3::Decoder;
use synthesis::LINES;

/// How far into a file its first frame may start, after its tags.
const LEAD: usize = 64 << 10;

/// An MP3 file, decoded frame after frame into one channel. A damaged frame
/// is silent, and what is between frames is skipped.
pub(crate) struct Reader<'a> {
    /// The file after its tags.
    file: &'a [u8],
    first: Header,
    /// Where the next frame is looked for.
    at: usize,
    /// How many samples are still to come.
    left: usize,
    decoder: Decoder,
}

impl<'a> Reader<'a> {
    /// Finds the frames of a file, for as long as `most`; `None` if it isn't
    /// an MP3 file. It only looks at their headers.
    pub(crate) fn open(file: &'a [u8], most: Duration) -> Option<Reader<'a>> {
        let file = after_tags(file);
        let start = (0..file.len().min(LEAD)).find(|&at| is_frame(file, at, None))?;
        let first = Header::at(file, start)?;
        let most = most.as_secs().saturating_mul(first.rate.into());
        let most = usize::try_from(most).unwrap_or(usize::MAX);
        let mut reader = Reader {
            file,
            first,
            at: start,
            left: 0,
            decoder: Decoder::new(&first),
        };
        let mut at = start;
        while reader.left < most {
            let Some((header, _, end)) = reader.frame(at) else {
                break;
            };
            reader.left += header.granules() * LINES;
            at = end;
        }
        reader.left = reader.left.min(most);
        (reader.left > 0).then_some(reader)
    }

    /// Samples a second.
    pub(crate) fn rate(&self) -> u32 {
        self.first.rate
    }

    /// How many samples are still to come.
    pub(crate) fn left(&self) -> usize {
        self.left
    }

    /// Adds the samples of the next frame to `out`; false at the end.
    pub(crate) fn more(&mut self, out: &mut Vec<f32>) -> bool {
        if self.left == 0 {
            return false;
        }
        let Some((header, body, end)) = self.frame(self.at) else {
            return false;
        };
        let before = out.len();
        self.decoder.frame(&header, body, out);
        out.truncate(before + self.left);
        self.left -= out.len() - before;
        self.at = end;
        true
    }

    /// The next frame from byte `at` on: its header, what follows that, and
    /// where it ends. The last one of a file cut short is left out.
    fn frame(&self, at: usize) -> Option<(Header, &'a [u8], usize)> {
        let fits = |h: &Header| h.goes_with(&self.first);
        let (at, header) = match Header::at(self.file, at).filter(fits) {
            Some(header) => (at, header),
            None => {
                let mut rest = at..self.file.len();
                let at = rest.find(|&at| is_frame(self.file, at, Some(&self.first)))?;
                (at, Header::at(self.file, at)?)
            }
        };
        let end = at + header.size;
        Some((header, self.file.get(at + 4..end)?, end))
    }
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
