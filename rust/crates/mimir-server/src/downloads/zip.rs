// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! A ZIP of files made while it is sent, so a big file never has to fit in
//! memory: each is read, summed and packed a piece at a time. The headers
//! say what Go's archive/zip says for the same files.

use std::fs::File;
use std::io::{self, Read, Write};
use std::vec;

use chrono::{DateTime, Datelike, Timelike, Utc};
use flate2::write::DeflateEncoder;
use flate2::{Compression, Crc};

use super::reply::Make;

/// How much of a file is packed at a time.
const PIECE: usize = 64 << 10;

/// The largest file, and the largest archive: what 32 bits count. Beyond it
/// a ZIP needs another format, which nothing here comes near.
pub const MOST: u64 = u32::MAX as u64;

/// Files anyone may read, and programs anyone may run, as Unix keeps them.
const PLAIN: u32 = 0o100_644;
const PROGRAM: u32 = 0o100_755;

/// Where a file's bytes come from.
pub enum Bytes {
    Here(Vec<u8>),
    /// Opened before the archive is started, so a file that isn't there is
    /// told instead of half an archive.
    File(File),
}

/// One file of an archive.
pub struct Item {
    /// With its folders, in letters every system reads.
    pub name: String,
    pub bytes: Bytes,
    /// It is a program, which a system that knows the difference may run.
    pub program: bool,
}

/// A file as the archive's directory lists it.
struct Entry {
    name: String,
    mode: u32,
    crc: u32,
    size: u32,
    packed: u32,
    offset: u32,
}

/// The file being packed.
struct Open {
    name: String,
    mode: u32,
    offset: u32,
    from: Box<dyn Read + Send>,
    crc: Crc,
    deflate: DeflateEncoder<Vec<u8>>,
    size: u64,
    packed: u64,
}

/// An archive as it is made: see [`Make`].
pub struct Archive {
    items: vec::IntoIter<Item>,
    open: Option<Open>,
    entries: Vec<Entry>,
    made: DateTime<Utc>,
    /// Bytes handed out by the calls before this one.
    sent: u64,
    piece: Vec<u8>,
}

fn small(n: u64) -> io::Result<u32> {
    u32::try_from(n).map_err(|_| io::Error::other("the archive is over 4 GB"))
}

fn short(n: usize) -> io::Result<u16> {
    u16::try_from(n).map_err(|_| io::Error::other("the archive has a name or a list too long"))
}

/// A time as MS-DOS kept it: the time of day, then the date.
fn dos(t: DateTime<Utc>) -> [u8; 4] {
    let part = |n: u32| u16::try_from(n).unwrap_or(0);
    let year = u16::try_from((t.year() - 1980).clamp(0, 127)).unwrap_or(0);
    let time = part(t.hour()) << 11 | part(t.minute()) << 5 | part(t.second() / 2);
    let date = year << 9 | part(t.month()) << 5 | part(t.day());
    let ([a, b], [c, d]) = (time.to_le_bytes(), date.to_le_bytes());
    [a, b, c, d]
}

impl Archive {
    /// The archive of these files, all changed at `made`.
    pub fn new(items: Vec<Item>, made: DateTime<Utc>) -> Archive {
        Archive {
            items: items.into_iter(),
            open: None,
            entries: Vec::new(),
            made,
            sent: 0,
            piece: vec![0; PIECE],
        }
    }

    /// The time to the second, which MS-DOS's can't say, as Unix programs
    /// add it.
    fn seconds(&self) -> [u8; 9] {
        let [a, b, c, d] = u32::try_from(self.made.timestamp())
            .unwrap_or(0)
            .to_le_bytes();
        [0x55, 0x54, 5, 0, 1, a, b, c, d]
    }

    /// Starts a file: its header, whose sums and sizes follow its bytes.
    fn begin(&self, item: Item, out: &mut Vec<u8>) -> io::Result<Open> {
        let offset = small(self.sent.saturating_add(out.len() as u64))?;
        out.extend_from_slice(&0x0403_4b50_u32.to_le_bytes());
        out.extend_from_slice(&[20, 0, 8, 0, 8, 0]);
        out.extend_from_slice(&dos(self.made));
        out.extend_from_slice(&[0; 12]);
        out.extend_from_slice(&short(item.name.len())?.to_le_bytes());
        out.extend_from_slice(&[9, 0]);
        out.extend_from_slice(item.name.as_bytes());
        out.extend_from_slice(&self.seconds());
        Ok(Open {
            name: item.name,
            mode: if item.program { PROGRAM } else { PLAIN },
            offset,
            from: match item.bytes {
                Bytes::Here(b) => Box::new(io::Cursor::new(b)),
                Bytes::File(f) => Box::new(f),
            },
            crc: Crc::new(),
            deflate: DeflateEncoder::new(Vec::new(), Compression::default()),
            size: 0,
            packed: 0,
        })
    }

    /// Ends a file: what is left of it, its sum and its sizes.
    fn end(&mut self, open: Open, out: &mut Vec<u8>) -> io::Result<()> {
        let rest = open.deflate.finish()?;
        out.extend_from_slice(&rest);
        let entry = Entry {
            name: open.name,
            mode: open.mode,
            crc: open.crc.sum(),
            size: small(open.size)?,
            packed: small(open.packed.saturating_add(rest.len() as u64))?,
            offset: open.offset,
        };
        out.extend_from_slice(&0x0807_4b50_u32.to_le_bytes());
        for n in [entry.crc, entry.packed, entry.size] {
            out.extend_from_slice(&n.to_le_bytes());
        }
        self.entries.push(entry);
        Ok(())
    }

    /// The list of the files, which ends the archive.
    fn directory(&self, out: &mut Vec<u8>) -> io::Result<()> {
        let start = self.sent.saturating_add(out.len() as u64);
        for e in &self.entries {
            out.extend_from_slice(&0x0201_4b50_u32.to_le_bytes());
            // Made on Unix, so the mode is read; needs version 2.0.
            out.extend_from_slice(&[20, 3, 20, 0, 8, 0, 8, 0]);
            out.extend_from_slice(&dos(self.made));
            for n in [e.crc, e.packed, e.size] {
                out.extend_from_slice(&n.to_le_bytes());
            }
            out.extend_from_slice(&short(e.name.len())?.to_le_bytes());
            out.extend_from_slice(&[9, 0]);
            // No comment, the first disk, no other marks.
            out.extend_from_slice(&[0; 6]);
            out.extend_from_slice(&(e.mode << 16).to_le_bytes());
            out.extend_from_slice(&e.offset.to_le_bytes());
            out.extend_from_slice(e.name.as_bytes());
            out.extend_from_slice(&self.seconds());
        }
        let size = self
            .sent
            .saturating_add(out.len() as u64)
            .saturating_sub(start);
        let files = short(self.entries.len())?.to_le_bytes();
        out.extend_from_slice(&0x0605_4b50_u32.to_le_bytes());
        out.extend_from_slice(&[0; 4]);
        out.extend_from_slice(&files);
        out.extend_from_slice(&files);
        out.extend_from_slice(&small(size)?.to_le_bytes());
        out.extend_from_slice(&small(start)?.to_le_bytes());
        out.extend_from_slice(&[0, 0]);
        Ok(())
    }

    /// Packs the next piece of the file; false at its end.
    fn pack(piece: &mut [u8], open: &mut Open, out: &mut Vec<u8>) -> io::Result<bool> {
        let n = match open.from.read(piece) {
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => return Ok(true),
            Err(e) => return Err(e),
        };
        let read = piece.get(..n).unwrap_or_default();
        if read.is_empty() {
            return Ok(false);
        }
        open.crc.update(read);
        open.size = open.size.saturating_add(n as u64);
        open.deflate.write_all(read)?;
        let packed = open.deflate.get_mut();
        open.packed = open.packed.saturating_add(packed.len() as u64);
        out.append(packed);
        Ok(true)
    }
}

impl Make for Archive {
    fn more(&mut self, most: usize, out: &mut Vec<u8>) -> io::Result<bool> {
        while out.len() < most {
            let mut open = match self.open.take() {
                Some(open) => open,
                None => match self.items.next() {
                    Some(item) => self.begin(item, out)?,
                    None => {
                        self.directory(out)?;
                        return Ok(false);
                    }
                },
            };
            if Self::pack(&mut self.piece, &mut open, out)? {
                self.open = Some(open);
            } else {
                self.end(open, out)?;
            }
        }
        self.sent = self.sent.saturating_add(out.len() as u64);
        Ok(true)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]
pub(crate) mod tests {
    use super::*;
    use crate::solutions::excel::zip::Zip;
    use chrono::TimeZone;

    /// All of what `make` makes, asked for a little at a time.
    pub(crate) fn whole(mut make: impl Make) -> Vec<u8> {
        let mut all = Vec::new();
        loop {
            let mut piece = Vec::new();
            let more = make.more(1000, &mut piece).unwrap();
            all.extend(piece);
            if !more {
                return all;
            }
        }
    }

    #[test]
    fn files_come_back_as_they_went_in() {
        let big: Vec<u8> = (0..300_000_u32)
            .map(|i| i.wrapping_mul(2_654_435_761).to_le_bytes()[3])
            .collect();
        let at = std::env::temp_dir().join(format!("mimir-zip-{}", uuid::Uuid::new_v4()));
        std::fs::write(&at, &big).unwrap();
        let item = |name: &str, bytes, program| Item {
            name: name.into(),
            bytes,
            program,
        };
        let made = Utc.with_ymd_and_hms(2026, 3, 4, 5, 6, 8).unwrap();
        let zip = whole(Archive::new(
            vec![
                item("a/one.txt", Bytes::Here(b"one".to_vec()), false),
                item("a/run", Bytes::File(File::open(&at).unwrap()), true),
                item("a/none", Bytes::Here(Vec::new()), false),
            ],
            made,
        ));
        std::fs::remove_file(at).unwrap();
        let got = Zip::open(&zip).ok().unwrap();
        let part = |name: &str| got.part(name).ok().unwrap();
        assert_eq!(part("a/one.txt"), b"one");
        assert_eq!(part("a/run"), big);
        assert!(part("a/none").is_empty());
    }

    #[test]
    fn a_time_as_ms_dos_kept_it() {
        let t = Utc.with_ymd_and_hms(2026, 3, 4, 5, 6, 9).unwrap();
        // What Go's timeToMsDosTime gives.
        let time: u16 = 5 << 11 | 6 << 5 | 4;
        let date: u16 = 46 << 9 | 3 << 5 | 4;
        let mut want = time.to_le_bytes().to_vec();
        want.extend(date.to_le_bytes());
        assert_eq!(dos(t).to_vec(), want);
        let before = Utc.with_ymd_and_hms(1970, 1, 1, 0, 0, 0).unwrap();
        assert_eq!(dos(before)[2..], [33, 0]);
    }
}
