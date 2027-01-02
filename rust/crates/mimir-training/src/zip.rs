// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Reading and writing ZIP files: stored and deflated entries, ZIP64 for long
//! lists, every size checked against the file.

use std::io::Read;

use ferrostat::codec::Gunzip;

/// The marks each part of a ZIP starts with.
const LOCAL: u32 = 0x0403_4b50;
const CENTRAL: u32 = 0x0201_4b50;
const END: u32 = 0x0605_4b50;
const END64: u32 = 0x0606_4b50;
const LOCATOR64: u32 = 0x0706_4b50;

/// How long each part is, without its names and extras.
const LOCAL_LEN: usize = 30;
const CENTRAL_LEN: usize = 46;
const END_LEN: usize = 22;
const LOCATOR64_LEN: usize = 20;

/// The longest comment a ZIP may end with.
const MAX_COMMENT: usize = u16::MAX as usize;

/// Why a ZIP, or an entry in it, can't be read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bad {
    /// The file isn't a ZIP.
    NotZip,
    /// More files than asked for.
    TooMany,
    /// An entry that doesn't hold what the list says.
    Broken,
    /// An entry packed in a way not read here.
    Packing,
    /// An entry that holds more than the most asked for.
    TooBig,
}

impl std::fmt::Display for Bad {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Bad::NotZip => "zip: not a valid zip file",
            Bad::TooMany => "zip: too many files",
            Bad::Broken => "zip: checksum error",
            Bad::Packing => "zip: unsupported compression algorithm",
            Bad::TooBig => "zip: too big",
        })
    }
}

type Told<T> = Result<T, Bad>;

/// Little-endian numbers at a place, and None past the end.
fn u16_at(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(*b.get(at..)?.first_chunk()?))
}

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(*b.get(at..)?.first_chunk()?))
}

fn u64_at(b: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_le_bytes(*b.get(at..)?.first_chunk()?))
}

fn size(v: u64) -> Option<usize> {
    usize::try_from(v).ok()
}

/// One file in a ZIP's list.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub name: String,
    /// What the list says about it besides its name.
    pub comment: String,
    /// It is a folder, not a file.
    pub folder: bool,
    method: u16,
    flags: u16,
    crc: u32,
    packed: usize,
    /// How many bytes the file has unpacked.
    pub size: u64,
    /// Where its local header is in the ZIP.
    at: usize,
    /// Its line in the list.
    line: std::ops::Range<usize>,
}

impl Entry {
    /// Its size and its checksum.
    pub fn stamp(&self) -> (u64, u32) {
        (self.size, self.crc)
    }

    /// How many bytes it takes in the ZIP, about.
    pub fn packed_len(&self) -> usize {
        self.packed + 2 * self.name.len() + CENTRAL_LEN
    }

    /// Whether both hold the same, as far as their sizes and checksums say.
    pub fn is_like(&self, other: &Entry) -> bool {
        self.stamp() == other.stamp()
    }
}

/// Where the list of files is, and how many there are.
struct Directory {
    at: usize,
    files: usize,
}

/// Finds the end of the list, which only a comment may follow.
fn end_of(b: &[u8]) -> Option<usize> {
    let last = b.len().checked_sub(END_LEN)?;
    (last.saturating_sub(MAX_COMMENT)..=last).rev().find(|&at| {
        u32_at(b, at) == Some(END)
            && u16_at(b, at + 20).is_some_and(|n| at + END_LEN + usize::from(n) <= b.len())
    })
}

fn directory(b: &[u8]) -> Option<Directory> {
    let end = end_of(b)?;
    let mut files = u64::from(u16_at(b, end + 10)?);
    let mut len = u64::from(u32_at(b, end + 12)?);
    let mut offset = u64::from(u32_at(b, end + 16)?);
    let mut ends = end;
    if files == 0xffff || len == 0xffff_ffff || offset == 0xffff_ffff {
        // A long list keeps its numbers in a wider record before this one.
        let wide = end
            .checked_sub(LOCATOR64_LEN)
            .filter(|&at| u32_at(b, at) == Some(LOCATOR64))
            .and_then(|at| size(u64_at(b, at + 8)?))
            .filter(|&at| u32_at(b, at) == Some(END64));
        if let Some(at) = wide {
            files = u64_at(b, at.checked_add(32)?)?;
            len = u64_at(b, at.checked_add(40)?)?;
            offset = u64_at(b, at.checked_add(48)?)?;
            ends = at;
        }
    }
    let (len, offset) = (size(len)?, size(offset)?);
    // Something may stand before the ZIP itself, and the places in it
    // count from where it starts; the list then ends where its end is.
    let at = if u32_at(b, offset) == Some(CENTRAL) {
        offset
    } else {
        ends.checked_sub(len)?
    };
    Some(Directory {
        at,
        files: size(files)?,
    })
}

/// Reads an entry's wide numbers from its extras, in the order they are
/// kept: only those that didn't fit.
fn widen(extra: &[u8], numbers: [&mut u64; 3]) {
    let mut at = 0;
    while let (Some(id), Some(len)) = (u16_at(extra, at), u16_at(extra, at + 2)) {
        let from = at + 4;
        if id == 1 {
            let mut from = from;
            for n in numbers {
                if *n == 0xffff_ffff {
                    if let Some(v) = u64_at(extra, from) {
                        *n = v;
                    }
                    from += 8;
                }
            }
            return;
        }
        at = from + usize::from(len);
    }
}

/// Reads the line of the list at a place.
fn line(b: &[u8], at: usize) -> Option<Entry> {
    if u32_at(b, at)? != CENTRAL {
        return None;
    }
    let half = |off: usize| u16_at(b, at + off).map(usize::from);
    let (name_len, extra_len, comment_len) = (half(28)?, half(30)?, half(32)?);
    let name_at = at + CENTRAL_LEN;
    let extra_at = name_at + name_len;
    let end = extra_at + extra_len + comment_len;
    let name = String::from_utf8_lossy(b.get(name_at..extra_at)?).into_owned();
    let mut full = u64::from(u32_at(b, at + 24)?);
    let mut packed = u64::from(u32_at(b, at + 20)?);
    let mut offset = u64::from(u32_at(b, at + 42)?);
    let extra = b.get(extra_at..extra_at + extra_len)?;
    let comment = String::from_utf8_lossy(b.get(extra_at + extra_len..end)?).into_owned();
    widen(extra, [&mut full, &mut packed, &mut offset]);
    let attributes = u32_at(b, at + 38)?;
    // Who made the entry says how its attributes tell a folder.
    let folder = match b.get(at + 5)? {
        3 | 19 => (attributes >> 16) & 0xf000 == 0x4000,
        0 | 10 | 11 => attributes & 0x10 != 0,
        _ => false,
    };
    Some(Entry {
        folder: folder || name.ends_with('/'),
        name,
        comment,
        flags: u16_at(b, at + 8)?,
        method: u16_at(b, at + 10)?,
        crc: u32_at(b, at + 16)?,
        packed: size(packed)?,
        size: full,
        at: size(offset)?,
        line: at..end,
    })
}

/// The files a ZIP lists, in order; no more than most of them.
pub fn entries(b: &[u8], most: usize) -> Told<Vec<Entry>> {
    let dir = directory(b).ok_or(Bad::NotZip)?;
    if dir.files > most {
        return Err(Bad::TooMany);
    }
    // Where the ZIP starts, from where its list is and says it is.
    let mut out: Vec<Entry> = Vec::with_capacity(dir.files.min(b.len() / CENTRAL_LEN));
    let mut at = dir.at;
    while out.len() < dir.files {
        let Some(e) = line(b, at) else {
            return Err(Bad::NotZip);
        };
        at = e.line.end;
        out.push(e);
    }
    let base = out.first().map_or(0, |first| {
        // Every local header starts with its mark; when the first isn't
        // where it says, something stands before the ZIP.
        if u32_at(b, first.at) == Some(LOCAL) {
            0
        } else {
            before(b).unwrap_or(0)
        }
    });
    if base > 0 {
        for e in &mut out {
            e.at = e.at.checked_add(base).ok_or(Bad::NotZip)?;
        }
    }
    Ok(out)
}

/// How many bytes stand before a ZIP in its file.
fn before(b: &[u8]) -> Option<usize> {
    let end = end_of(b)?;
    let (len, offset) = (u32_at(b, end + 12)?, u32_at(b, end + 16)?);
    end.checked_sub(size(u64::from(len))?)?
        .checked_sub(size(u64::from(offset))?)
}

/// The bytes an entry is packed in.
fn packed<'a>(b: &'a [u8], e: &Entry) -> Told<&'a [u8]> {
    let find = || {
        if u32_at(b, e.at)? != LOCAL {
            return None;
        }
        let names = usize::from(u16_at(b, e.at + 26)?) + usize::from(u16_at(b, e.at + 28)?);
        let from = e.at + LOCAL_LEN + names;
        b.get(from..from.checked_add(e.packed)?)
    };
    find().ok_or(Bad::Broken)
}

/// Reads a whole entry, no more than most bytes of it.
pub fn read(b: &[u8], e: &Entry, most: usize) -> Told<Vec<u8>> {
    let from = packed(b, e)?;
    if e.flags & 1 != 0 {
        return Err(Bad::Packing); // it needs a password
    }
    if e.size > most as u64 {
        return Err(Bad::TooBig);
    }
    let out = match e.method {
        0 => from.to_vec(),
        8 => {
            // A deflated entry is a gzip file without its first and last
            // bytes, and the list knows what those are.
            let head: &[u8] = &[0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 0xff];
            let mut tail = [0; 8];
            let (crc, len) = tail.split_at_mut(4);
            crc.copy_from_slice(&e.crc.to_le_bytes());
            len.copy_from_slice(&(e.size as u32).to_le_bytes());
            let mut out = Vec::new();
            Gunzip::new(head.chain(from).chain(tail.as_slice()))
                .take(most as u64 + 1)
                .read_to_end(&mut out)
                .map_err(|_| Bad::Broken)?;
            return if out.len() as u64 == e.size {
                Ok(out)
            } else {
                Err(Bad::Broken)
            };
        }
        _ => return Err(Bad::Packing),
    };
    if out.len() as u64 != e.size || (e.crc != 0 && e.crc != crc32(&out)) {
        return Err(Bad::Broken);
    }
    Ok(out)
}

/// The checksum a ZIP keeps of each file.
fn crc32(b: &[u8]) -> u32 {
    const TABLE: [u32; 256] = {
        let mut t = [0; 256];
        let mut i = 0;
        while i < 256 {
            let mut c = i as u32;
            let mut bit = 0;
            while bit < 8 {
                c = if c & 1 == 1 {
                    0xedb8_8320 ^ (c >> 1)
                } else {
                    c >> 1
                };
                bit += 1;
            }
            t[i] = c;
            i += 1;
        }
        t
    };
    !b.iter().fold(!0, |c, &v| {
        let at = ((c ^ u32::from(v)) & 0xff) as usize;
        TABLE.get(at).copied().unwrap_or_default() ^ (c >> 8)
    })
}

/// What is new about an entry of a ZIP; None for what stays.
#[derive(Clone, Copy, Debug, Default)]
pub struct Change<'a> {
    pub name: Option<&'a str>,
    pub comment: Option<&'a str>,
    pub body: Option<&'a [u8]>,
}

/// The names and comments of an entry are in UTF-8.
const UTF8: u16 = 1 << 11;

/// The ZIP b with what one entry holds replaced, and every other entry
/// copied as it is packed.
pub fn replace(b: &[u8], name: &str, with: &[u8]) -> Told<Vec<u8>> {
    rewrite(b, |e| Change {
        body: (e.name == name).then_some(with),
        ..Change::default()
    })
}

/// The ZIP b with every entry changed as `change` says. What an entry holds
/// is copied as it is packed, unless that is new too.
pub fn rewrite<'a>(b: &[u8], change: impl Fn(&Entry) -> Change<'a>) -> Told<Vec<u8>> {
    let list = entries(b, usize::MAX)?;
    let mut out = Written::with_capacity(b.len());
    for e in &list {
        out.copy(b, e, change(e))?;
    }
    out.finish()
}

/// The ZIP b with entries of ZIP `other` after its own, each under the name
/// beside it. What they hold is copied as it is packed.
pub fn join(b: &[u8], other: &[u8], more: &[(&Entry, String)]) -> Told<Vec<u8>> {
    let extra: usize = more.iter().map(|(e, name)| e.packed + name.len()).sum();
    let mut out = Written::with_capacity(b.len().saturating_add(extra));
    for e in &entries(b, usize::MAX)? {
        out.copy(b, e, Change::default())?;
    }
    for (e, name) in more {
        let change = Change {
            name: Some(name),
            comment: Some(""),
            body: None,
        };
        out.copy(other, e, change)?;
    }
    out.finish()
}

/// A ZIP being written.
#[derive(Default)]
struct Written {
    out: Vec<u8>,
    /// The list of its files, which comes after them.
    lines: Vec<u8>,
    files: usize,
}

impl Written {
    fn with_capacity(bytes: usize) -> Written {
        Written {
            out: Vec::with_capacity(bytes),
            ..Written::default()
        }
    }

    /// Adds entry e of ZIP b, with what `new` says changed.
    fn copy(&mut self, b: &[u8], e: &Entry, new: Change<'_>) -> Told<()> {
        let too_long = |_| Bad::TooBig;
        let (out, lines) = (&mut self.out, &mut self.lines);
        let body = match new.body {
            Some(body) => body,
            None => packed(b, e)?,
        };
        let line = b.get(e.line.clone()).ok_or(Bad::NotZip)?;
        // The sizes are written before the file, not after it.
        let mut flags = e.flags & !8;
        let (method, crc, full) = match new.body {
            Some(body) => {
                flags &= !1;
                (0, crc32(body), body.len() as u64)
            }
            None => (e.method, e.crc, e.size),
        };
        // The bytes of a name and a comment are in the letters of whoever
        // made the ZIP, so those that stay are copied as they are, and both
        // are written anew when one of them is new.
        let (title, comment) = match (new.name, new.comment) {
            (None, None) => as_written(line).ok_or(Bad::NotZip)?,
            (name, comment) => {
                flags |= UTF8;
                (
                    name.unwrap_or(&e.name).as_bytes(),
                    comment.unwrap_or(&e.comment).as_bytes(),
                )
            }
        };
        let at = u32::try_from(out.len()).map_err(too_long)?;
        let sizes = [
            u32::try_from(body.len()).map_err(too_long)?,
            u32::try_from(full).map_err(too_long)?,
        ];
        let when = line.get(12..16).ok_or(Bad::NotZip)?;
        let title_len = u16::try_from(title.len()).map_err(too_long)?;
        let comment_len = u16::try_from(comment.len()).map_err(too_long)?;
        let mut common = Vec::with_capacity(26);
        common.extend(20u16.to_le_bytes());
        common.extend(flags.to_le_bytes());
        common.extend(u16::to_le_bytes(method));
        common.extend(when);
        common.extend(crc.to_le_bytes());
        common.extend(sizes.iter().flat_map(|n| n.to_le_bytes()));
        common.extend(title_len.to_le_bytes());
        common.extend(0u16.to_le_bytes());

        out.extend(LOCAL.to_le_bytes());
        out.extend(&common);
        out.extend(title);
        out.extend(body);

        lines.extend(CENTRAL.to_le_bytes());
        lines.extend(line.get(4..6).ok_or(Bad::NotZip)?);
        lines.extend(&common);
        lines.extend(comment_len.to_le_bytes());
        lines.extend([0; 4]);
        lines.extend(line.get(38..42).ok_or(Bad::NotZip)?);
        lines.extend(at.to_le_bytes());
        lines.extend(title);
        lines.extend(comment);
        self.files += 1;
        Ok(())
    }

    fn finish(self) -> Told<Vec<u8>> {
        let too_long = |_| Bad::TooBig;
        let Written {
            mut out,
            lines,
            files,
        } = self;
        let files = u16::try_from(files).map_err(too_long)?;
        let at = u32::try_from(out.len()).map_err(too_long)?;
        let len = u32::try_from(lines.len()).map_err(too_long)?;
        out.extend(lines);
        out.extend(END.to_le_bytes());
        out.extend([0; 4]);
        out.extend(files.to_le_bytes());
        out.extend(files.to_le_bytes());
        out.extend(len.to_le_bytes());
        out.extend(at.to_le_bytes());
        out.extend([0; 2]);
        Ok(out)
    }
}

/// The name and the comment in a line of the list, byte for byte.
fn as_written(line: &[u8]) -> Option<(&[u8], &[u8])> {
    let len = |at| u16_at(line, at).map(usize::from);
    let (name, rest) = line.get(CENTRAL_LEN..)?.split_at_checked(len(28)?)?;
    Some((name, rest.get(len(30)?..)?))
}

/// Makes ZIP files for tests.
#[cfg(test)]
#[allow(clippy::unwrap_used)]
pub(crate) mod tests {
    use super::*;

    /// A ZIP of stored files.
    pub(crate) fn zip(files: &[(&str, &[u8])]) -> Vec<u8> {
        // A ZIP of empty files, filled one by one.
        let mut lines = Vec::new();
        let mut out = Vec::new();
        for (name, body) in files {
            let packed = deflate(body);
            let mut common = Vec::new();
            for n in [20u16, 0, 8, 0, 0x21] {
                common.extend(n.to_le_bytes());
            }
            for n in [crc32(body), packed.len() as u32, body.len() as u32] {
                common.extend(n.to_le_bytes());
            }
            common.extend((name.len() as u16).to_le_bytes());
            common.extend([0; 2]);
            lines.extend(CENTRAL.to_le_bytes());
            lines.extend([20, 3]);
            lines.extend(&common);
            lines.extend([0; 10]);
            lines.extend((out.len() as u32).to_le_bytes());
            lines.extend(name.as_bytes());
            out.extend(LOCAL.to_le_bytes());
            out.extend(&common);
            out.extend(name.as_bytes());
            out.extend(packed);
        }
        let (n, at, len) = (files.len() as u16, out.len() as u32, lines.len() as u32);
        out.extend(lines);
        out.extend(END.to_le_bytes());
        out.extend([0; 4]);
        out.extend(n.to_le_bytes());
        out.extend(n.to_le_bytes());
        out.extend(len.to_le_bytes());
        out.extend(at.to_le_bytes());
        out.extend([0; 2]);
        out
    }

    fn deflate(b: &[u8]) -> Vec<u8> {
        use std::io::Write;
        let mut w = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::fast());
        w.write_all(b).unwrap();
        w.finish().unwrap()
    }

    #[test]
    fn files_are_read_and_replaced() {
        let long = b"id,answer\n".repeat(500);
        let z = zip(&[("a.txt", b"hello"), ("d/data.csv", &long), ("empty", b"")]);
        let list = entries(&z, 10).unwrap();
        assert_eq!(list.len(), 3);
        assert_eq!(read(&z, &list[1], 1 << 20).unwrap(), long);
        assert_eq!(read(&z, &list[1], 10), Err(Bad::TooBig));
        assert_eq!(entries(&z, 2), Err(Bad::TooMany));

        let new = replace(&z, "d/data.csv", b"new").unwrap();
        let list = entries(&new, 10).unwrap();
        let all: Vec<Vec<u8>> = list
            .iter()
            .map(|e| read(&new, e, 1 << 20).unwrap())
            .collect();
        assert_eq!(all, [b"hello".to_vec(), b"new".to_vec(), Vec::new()]);

        // Something before the ZIP, as a program that unpacks itself has.
        let mut after = b"#!/bin/sh\n".to_vec();
        after.extend(&z);
        let list = entries(&after, 10).unwrap();
        assert_eq!(read(&after, &list[0], 100).unwrap(), b"hello");
    }

    #[test]
    fn a_broken_zip_never_panics() {
        let z = zip(&[("a.txt", b"hello hello hello"), ("b/c.txt", b"more")]);
        assert_eq!(entries(b"id,answer", 10), Err(Bad::NotZip));
        for i in 0..z.len() {
            for v in [0, 0xff, 0x7f] {
                let mut bad = z.clone();
                bad[i] = v;
                for e in entries(&bad, 100).unwrap_or_default() {
                    let _ = read(&bad, &e, 1 << 16);
                }
                let _ = replace(&bad, "a.txt", b"x");
            }
            for e in entries(&z[..i], 100).unwrap_or_default() {
                let _ = read(&z[..i], &e, 1 << 16);
            }
        }
    }
}
