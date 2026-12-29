// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Reads the files of a ZIP in memory: those stored as they are in place,
//! and compressed ones unpacked.

use std::borrow::Cow;
use std::io::Read;

use flate2::read::DeflateDecoder;
use flate2::Crc;

/// A file in a ZIP.
#[derive(Debug)]
pub(super) struct Entry {
    pub name: String,
    /// Its size once unpacked, as the ZIP says.
    pub size: u64,
    packed: u64,
    /// Where its local header starts.
    at: u64,
    method: u16,
    encrypted: bool,
    crc: u32,
}

/// Why a file of a ZIP can't be read.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Fault {
    /// Its bytes aren't what the ZIP says they are.
    Damaged,
    /// It is packed in a way this can't unpack.
    Unknown(&'static str),
}

const STORED: u16 = 0;
const DEFLATED: u16 = 8;

/// The files a ZIP lists at its end, folders left out. `None` for a file
/// that isn't a whole ZIP, and for one of more than most files their number.
pub(super) fn list(b: &[u8], most: u64) -> Option<Result<Vec<Entry>, u64>> {
    let end = find_end(b)?;
    let (count, mut at) = (end.count, end.directory);
    if count > most {
        return Some(Err(count));
    }
    let mut out = Vec::new();
    for _ in 0..count {
        let h = Fields::at(b, at, 46)?;
        if h.u32(0)? != 0x0201_4b50 {
            return None;
        }
        let (name, extra, comment) = (h.u16(28)?, h.u16(30)?, h.u16(32)?);
        let name_at = at.checked_add(46)?;
        let extra_at = name_at.checked_add(u64::from(name))?;
        let mut e = Entry {
            name: String::from_utf8_lossy(Fields::at(b, name_at, name.into())?.0).into_owned(),
            encrypted: h.u16(8)? & 1 != 0,
            method: h.u16(10)?,
            crc: h.u32(16)?,
            packed: h.u32(20)?.into(),
            size: h.u32(24)?.into(),
            at: h.u32(42)?.into(),
        };
        e.widen(Fields::at(b, extra_at, extra.into())?);
        at = extra_at
            .checked_add(u64::from(extra))?
            .checked_add(u64::from(comment))?;
        if !e.name.ends_with('/') {
            out.push(e);
        }
    }
    Some(Ok(out))
}

/// Where a ZIP lists its files, and how many it says there are.
struct End {
    count: u64,
    directory: u64,
}

fn find_end(b: &[u8]) -> Option<End> {
    /// The end record, and the longest comment after it.
    const SIZE: usize = 22;
    const COMMENT: usize = u16::MAX as usize;
    let last = b.len().checked_sub(SIZE)?;
    let at = (last.saturating_sub(COMMENT)..=last)
        .rev()
        .find(|&at| b.get(at..).is_some_and(|b| b.starts_with(b"PK\x05\x06")))? as u64;
    let h = Fields::at(b, at, SIZE as u64)?;
    let (count, directory) = (h.u16(10)?.into(), h.u32(16)?.into());
    if count != u64::from(u16::MAX) && directory != u64::from(u32::MAX) {
        return Some(End { count, directory });
    }
    // A large ZIP has the numbers in a record of its own, which a locator
    // in front of this one points to.
    let wide = || {
        let locator = Fields::at(b, at.checked_sub(20)?, 20)?;
        let h = Fields::at(b, locator.u64(8)?, 56)?;
        let is = locator.0.starts_with(b"PK\x06\x07") && h.0.starts_with(b"PK\x06\x06");
        Some(End {
            count: h.u64(32).filter(|_| is)?,
            directory: h.u64(48)?,
        })
    };
    Some(wide().unwrap_or(End { count, directory }))
}

/// Little-endian numbers in a part of the ZIP.
#[derive(Clone, Copy)]
struct Fields<'a>(&'a [u8]);

impl<'a> Fields<'a> {
    fn at(b: &'a [u8], at: u64, len: u64) -> Option<Fields<'a>> {
        let start = usize::try_from(at).ok()?;
        let end = usize::try_from(at.checked_add(len)?).ok()?;
        b.get(start..end).map(Fields)
    }

    fn array<const N: usize>(self, at: usize) -> Option<[u8; N]> {
        self.0.get(at..)?.first_chunk().copied()
    }

    fn u16(self, at: usize) -> Option<u16> {
        self.array(at).map(u16::from_le_bytes)
    }

    fn u32(self, at: usize) -> Option<u32> {
        self.array(at).map(u32::from_le_bytes)
    }

    fn u64(self, at: usize) -> Option<u64> {
        self.array(at).map(u64::from_le_bytes)
    }
}

impl Entry {
    /// Takes the sizes and the place that don't fit 32 bits from the extra
    /// fields.
    fn widen(&mut self, extra: Fields<'_>) {
        const WIDE: u16 = 1;
        let mut at = 0;
        while let (Some(id), Some(len)) = (extra.u16(at), extra.u16(at + 2)) {
            at += 4;
            if id == WIDE {
                let full = u64::from(u32::MAX);
                for n in [&mut self.size, &mut self.packed, &mut self.at] {
                    if *n == full {
                        let Some(wide) = extra.u64(at) else { return };
                        *n = wide;
                        at += 8;
                    }
                }
                return;
            }
            at += usize::from(len);
        }
    }

    /// The name after the last slash.
    pub fn base(&self) -> &str {
        self.name.rsplit('/').next().unwrap_or(&self.name)
    }

    /// The folder it is in, "" for the top.
    pub fn folder(&self) -> &str {
        self.name.rsplit_once('/').map_or("", |(dir, _)| dir)
    }

    /// Whether the file is stored as it is.
    pub fn stored(&self) -> bool {
        self.method == STORED
    }

    /// Its bytes, those of the ZIP when stored and a copy when packed. The
    /// copy takes the size the ZIP gives, which the caller has checked, and
    /// no more, though there may be more to unpack.
    pub fn bytes<'a>(&self, zip: &'a [u8]) -> Result<Cow<'a, [u8]>, Fault> {
        if self.encrypted {
            return Err(Fault::Unknown("it has a password"));
        }
        let packed = self.packed_bytes(zip).ok_or(Fault::Damaged)?;
        let out = match self.method {
            STORED if self.packed == self.size => Cow::Borrowed(packed),
            DEFLATED => {
                const LARGE: Fault = Fault::Unknown("it is larger than the memory there is");
                let size = usize::try_from(self.size).map_err(|_| LARGE)?;
                let mut out = Vec::new();
                out.try_reserve_exact(size).map_err(|_| LARGE)?;
                let mut unpacked = DeflateDecoder::new(packed);
                let read = (&mut unpacked).take(self.size).read_to_end(&mut out);
                let more = unpacked.read(&mut [0]);
                if read.is_err() || out.len() != size || !matches!(more, Ok(0)) {
                    return Err(Fault::Damaged);
                }
                Cow::Owned(out)
            }
            STORED => return Err(Fault::Damaged),
            _ => return Err(Fault::Unknown("zip: unsupported compression algorithm")),
        };
        let mut crc = Crc::new();
        crc.update(&out);
        if crc.sum() != self.crc {
            return Err(Fault::Damaged);
        }
        Ok(out)
    }

    fn packed_bytes<'a>(&self, zip: &'a [u8]) -> Option<&'a [u8]> {
        let h = Fields::at(zip, self.at, 30)?;
        if h.u32(0)? != 0x0403_4b50 {
            return None;
        }
        let skip = 30 + u64::from(h.u16(26)?) + u64::from(h.u16(28)?);
        Some(Fields::at(zip, self.at.checked_add(skip)?, self.packed)?.0)
    }
}
