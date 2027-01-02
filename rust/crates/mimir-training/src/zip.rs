// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Reading and writing ZIP files: stored and deflated entries, ZIP64 for long
//! lists, every size checked against the file.

use std::borrow::Cow;
use std::io::{self, Read, Write};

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

/// How much is read beyond what an entry's own numbers say, for what stands
/// beside its name where it is, which the list doesn't tell.
const BESIDE: usize = 4 << 10;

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

    /// Where it is in its ZIP, with room for what else may be written beside
    /// its name there.
    pub fn place(&self) -> std::ops::Range<u64> {
        let from = self.at as u64;
        let names = (self.name.len() + BESIDE) as u64;
        from..from
            .saturating_add(LOCAL_LEN as u64 + names)
            .saturating_add(self.packed as u64)
    }

    /// Reads it from a part of its ZIP that starts at byte `from`, as
    /// [`read`] does.
    pub fn read_from(&self, part: &[u8], from: u64, most: usize) -> Told<Vec<u8>> {
        let from = usize::try_from(from).map_err(|_| Bad::TooBig)?;
        let here = Entry {
            at: self.at.checked_sub(from).ok_or(Bad::Broken)?,
            ..self.clone()
        };
        read(part, &here, most)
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
    /// How much further on everything is than the ZIP says, as something may
    /// stand before it.
    off: usize,
}

/// Finds the end of the list, which only a comment may follow.
fn end_of(b: &[u8]) -> Option<usize> {
    let last = b.len().checked_sub(END_LEN)?;
    (last.saturating_sub(MAX_COMMENT)..=last).rev().find(|&at| {
        u32_at(b, at) == Some(END)
            && u16_at(b, at + 20).is_some_and(|n| at + END_LEN + usize::from(n) <= b.len())
    })
}

/// Finds the list of a ZIP that ends with b, after `before` bytes that aren't
/// here.
fn directory(b: &[u8], before: usize) -> Option<Directory> {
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
            .and_then(|at| size(u64_at(b, at + 8)?)?.checked_sub(before))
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
    let here = offset.checked_sub(before).and_then(|at| u32_at(b, at));
    let at = if here == Some(CENTRAL) {
        offset
    } else {
        before.checked_add(ends)?.checked_sub(len)?
    };
    Some(Directory {
        at,
        files: size(files)?,
        off: at.saturating_sub(offset),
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

/// So many lines of the list, from a place on; no more than most of them.
fn lines(b: &[u8], mut at: usize, files: usize, most: usize) -> Told<Vec<Entry>> {
    if files > most {
        return Err(Bad::TooMany);
    }
    let mut out: Vec<Entry> = Vec::with_capacity(files.min(b.len() / CENTRAL_LEN));
    while out.len() < files {
        let e = line(b, at).ok_or(Bad::NotZip)?;
        at = e.line.end;
        out.push(e);
    }
    Ok(out)
}

/// What the end of a ZIP that is somewhere else says.
#[derive(Debug, PartialEq)]
pub enum Listed {
    /// The files in it, in order.
    Files(Vec<Entry>),
    /// This many bytes of its end are needed to read the list.
    Needs(u64),
}

/// The files that a ZIP of `size` bytes lists, of which `end` are the last;
/// no more than most of them.
pub fn listed(end: &[u8], size: u64, most: usize) -> Told<Listed> {
    let whole = usize::try_from(size).map_err(|_| Bad::TooBig)?;
    let before = whole.checked_sub(end.len()).ok_or(Bad::Broken)?;
    let dir = directory(end, before).ok_or(Bad::NotZip)?;
    let Some(at) = dir.at.checked_sub(before) else {
        // Nothing is before the whole of it.
        let needs = whole.saturating_sub(dir.at);
        return Ok(Listed::Needs(needs as u64));
    };
    let mut files = lines(end, at, dir.files, most)?;
    for e in &mut files {
        e.at = e.at.checked_add(dir.off).ok_or(Bad::NotZip)?;
    }
    Ok(Listed::Files(files))
}

/// The files a ZIP lists, in order; no more than most of them.
pub fn entries(b: &[u8], most: usize) -> Told<Vec<Entry>> {
    let dir = directory(b, 0).ok_or(Bad::NotZip)?;
    let mut out = lines(b, dir.at, dir.files, most)?;
    // Where the ZIP starts, from where its list is and says it is.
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
}

/// The names and comments of an entry are in UTF-8.
const UTF8: u16 = 1 << 11;

/// The ZIP b with what entry `with` holds replaced, and every other entry
/// as it is packed.
pub fn replace<'a>(b: &'a [u8], with: &Entry, body: Vec<u8>) -> Told<NewZip<'a>> {
    let mut new = NewZip::default();
    let mut body = Some(body);
    for e in &entries(b, usize::MAX)? {
        let body = body.take_if(|_| e.line == with.line);
        new.add(b, e, Change::default(), body)?;
    }
    new.finish()
}

/// The ZIP b with every entry changed as `change` says. What an entry holds
/// stays as it is packed.
pub fn rewrite<'a, 'n>(b: &'a [u8], change: impl Fn(&Entry) -> Change<'n>) -> Told<NewZip<'a>> {
    let mut new = NewZip::default();
    for e in &entries(b, usize::MAX)? {
        new.add(b, e, change(e), None)?;
    }
    new.finish()
}

/// The ZIP b with entries of ZIP `other` after its own, each under the name
/// beside it. What they hold stays as it is packed.
pub fn join<'a>(b: &'a [u8], other: &'a [u8], more: &[(&Entry, String)]) -> Told<NewZip<'a>> {
    let mut new = NewZip::default();
    for e in &entries(b, usize::MAX)? {
        new.add(b, e, Change::default(), None)?;
    }
    for (e, name) in more {
        let change = Change {
            name: Some(name),
            comment: Some(""),
        };
        new.add(other, e, change, None)?;
    }
    new.finish()
}

/// A ZIP made of others. What its files hold stays where it is until the ZIP
/// is written, so a large one takes little memory.
#[derive(Clone, Debug, Default)]
pub struct NewZip<'a> {
    /// What comes before each file, one after the other.
    heads: Vec<u8>,
    /// Where what comes before a file ends in those, and what the file holds.
    files: Vec<(usize, Cow<'a, [u8]>)>,
    /// The list of the files, which comes after them, and its end.
    list: Vec<u8>,
    len: usize,
}

impl<'a> NewZip<'a> {
    /// How many bytes it has.
    #[allow(clippy::len_without_is_empty)] // it always has an end
    pub fn len(&self) -> usize {
        self.len
    }

    /// Writes it from its start to its end.
    pub fn write_to(&self, to: &mut impl Write) -> io::Result<()> {
        let mut from = 0;
        for (end, body) in &self.files {
            to.write_all(self.heads.get(from..*end).unwrap_or_default())?;
            to.write_all(body)?;
            from = *end;
        }
        to.write_all(&self.list)
    }

    /// The whole of it, in memory.
    pub fn to_vec(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.len);
        // Writing to memory can't fail.
        let _ = self.write_to(&mut out);
        out
    }

    /// Its files as [`entries`] reads them once it is written, apart from
    /// where they are.
    pub fn entries(&self) -> Told<Vec<Entry>> {
        let mut out = Vec::with_capacity(self.files.len());
        let mut at = 0;
        while out.len() < self.files.len() {
            let e = line(&self.list, at).ok_or(Bad::NotZip)?;
            at = e.line.end;
            out.push(e);
        }
        Ok(out)
    }

    /// Adds entry e of ZIP b, with what `new` says changed, and what it holds
    /// where there is a `body`.
    fn add(&mut self, b: &'a [u8], e: &Entry, new: Change<'_>, body: Option<Vec<u8>>) -> Told<()> {
        let too_long = |_| Bad::TooBig;
        let line = b.get(e.line.clone()).ok_or(Bad::NotZip)?;
        // The sizes are written before the file, not after it.
        let mut flags = e.flags & !8;
        let (method, crc, full, body) = match body {
            Some(body) => {
                flags &= !1;
                (0, crc32(&body), body.len() as u64, Cow::Owned(body))
            }
            None => (e.method, e.crc, e.size, Cow::Borrowed(packed(b, e)?)),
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
        let at = u32::try_from(self.len).map_err(too_long)?;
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

        let list = &mut self.list;
        list.extend(CENTRAL.to_le_bytes());
        list.extend(line.get(4..6).ok_or(Bad::NotZip)?);
        list.extend(&common);
        list.extend(comment_len.to_le_bytes());
        list.extend([0; 4]);
        list.extend(line.get(38..42).ok_or(Bad::NotZip)?);
        list.extend(at.to_le_bytes());
        list.extend(title);
        list.extend(comment);

        let from = self.heads.len();
        self.heads.extend(LOCAL.to_le_bytes());
        self.heads.extend(&common);
        self.heads.extend(title);
        self.len += self.heads.len() - from + body.len();
        self.files.push((self.heads.len(), body));
        Ok(())
    }

    /// Ends its list.
    fn finish(mut self) -> Told<NewZip<'a>> {
        let too_long = |_| Bad::TooBig;
        let files = u16::try_from(self.files.len()).map_err(too_long)?;
        let at = u32::try_from(self.len).map_err(too_long)?;
        let len = u32::try_from(self.list.len()).map_err(too_long)?;
        self.list.extend(END.to_le_bytes());
        self.list.extend([0; 4]);
        self.list.extend(files.to_le_bytes());
        self.list.extend(files.to_le_bytes());
        self.list.extend(len.to_le_bytes());
        self.list.extend(at.to_le_bytes());
        self.list.extend([0; 2]);
        self.len += self.list.len();
        Ok(self)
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
#[allow(clippy::unwrap_used, clippy::panic)]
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
        let n = files.len().min(0xffff) as u16;
        let (at, len) = (out.len() as u32, lines.len() as u32);
        out.extend(lines);
        if n == 0xffff {
            // More than the short record counts.
            let wide = (at + len) as u64;
            out.extend(END64.to_le_bytes());
            out.extend(44u64.to_le_bytes());
            out.extend([0; 12]);
            for n in [
                files.len() as u64,
                files.len() as u64,
                len.into(),
                at.into(),
            ] {
                out.extend(n.to_le_bytes());
            }
            out.extend(LOCATOR64.to_le_bytes());
            out.extend([0; 4]);
            out.extend(wide.to_le_bytes());
            out.extend([1, 0, 0, 0]);
        }
        out.extend(END.to_le_bytes());
        out.extend([0; 4]);
        out.extend(n.to_le_bytes());
        out.extend(n.to_le_bytes());
        out.extend(len.to_le_bytes());
        out.extend(at.to_le_bytes());
        out.extend([0; 2]);
        out
    }

    /// A ZIP as it is once it is written.
    pub(crate) fn written(new: &NewZip) -> Vec<u8> {
        let out = new.to_vec();
        assert_eq!(out.len(), new.len());
        out
    }

    fn deflate(b: &[u8]) -> Vec<u8> {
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

        let new = replace(&z, &list[1], b"new".to_vec()).unwrap();
        let told = new.entries().unwrap();
        let new = written(&new);
        let list = entries(&new, 10).unwrap();
        // What it says of its files is so once it is written.
        let as_told = |e: &Entry| (e.name.clone(), e.comment.clone(), e.stamp(), e.at);
        assert!(told.iter().map(as_told).eq(list.iter().map(as_told)));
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

    /// The files in a ZIP that is elsewhere, of which `first` bytes of the end
    /// are read first, each read with only what is around it.
    fn from_afar(z: &[u8], first: usize) -> Vec<(String, Vec<u8>)> {
        let end = |n: usize| &z[z.len() - n.min(z.len())..];
        let size = z.len() as u64;
        let list = match listed(end(first), size, 100_000).unwrap() {
            Listed::Files(files) => files,
            Listed::Needs(n) => match listed(end(n as usize), size, 100_000).unwrap() {
                Listed::Files(files) => files,
                Listed::Needs(more) => panic!("needed {n}, then {more}"),
            },
        };
        (list.into_iter())
            .map(|e| {
                let at = e.place();
                let (from, to) = (at.start as usize, (at.end as usize).min(z.len()));
                let body = e.read_from(&z[from..to], at.start, 1 << 20).unwrap();
                (e.name, body)
            })
            .collect()
    }

    #[test]
    fn a_zip_elsewhere_is_read_from_its_end() {
        let long = b"id,answer\n".repeat(500);
        let files: [(&str, &[u8]); 3] = [("a.txt", b"hello"), ("d/data.csv", &long), ("e", b"")];
        let z = zip(&files);
        let want: Vec<(String, Vec<u8>)> = files.map(|(n, b)| (n.to_owned(), b.to_vec())).into();
        for first in [END_LEN, END_LEN + 30, 200, z.len(), 1 << 20] {
            assert_eq!(from_afar(&z, first), want, "{first}");
        }
        // Something before it.
        let mut after = b"#!/bin/sh\n".to_vec();
        after.extend(&z);
        for first in [END_LEN, after.len()] {
            assert_eq!(from_afar(&after, first), want);
        }
        // More files than the short record counts.
        let names: Vec<String> = (0..80_000).map(|i| format!("{i}")).collect();
        let many: Vec<(&str, &[u8])> = names.iter().map(|n| (n.as_str(), n.as_bytes())).collect();
        let all = zip(&many);
        let (end, size) = (|n: usize| &all[all.len() - n..], all.len() as u64);
        let Listed::Needs(n) = listed(end(100), size, 100_000).unwrap() else {
            panic!("the list is longer");
        };
        let Listed::Files(files) = listed(end(n as usize), size, 100_000).unwrap() else {
            panic!("all of it is there");
        };
        let last = files.last().unwrap();
        let from = last.place().start;
        let body = last.read_from(&all[from as usize..], from, 10).unwrap();
        assert_eq!((files.len(), body.as_slice()), (80_000, &b"79999"[..]));
        assert_eq!(listed(&all, all.len() as u64, 79_999), Err(Bad::TooMany));
        assert_eq!(listed(b"id,answer", 9, 10), Err(Bad::NotZip));
        assert_eq!(listed(&z, 9, 10), Err(Bad::Broken));
    }

    #[test]
    fn a_file_far_into_a_large_zip_is_found() {
        // A ZIP of 6 GB with one file, 5 GB from its start.
        let (at, size) = (5u64 << 30, 6u64 << 30);
        let mut end = CENTRAL.to_le_bytes().to_vec();
        end.extend([45, 3, 45, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        end.extend(crc32(b"far").to_le_bytes());
        end.extend([3u32.to_le_bytes(), 3u32.to_le_bytes()].concat());
        end.extend([1, 0, 12, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        end.extend([0xff; 4]);
        end.push(b'f');
        end.extend([1, 0, 8, 0]);
        end.extend(at.to_le_bytes());
        let len = end.len() as u64;
        let list = size - len - 56 - 20 - 22;
        end.extend(END64.to_le_bytes());
        end.extend(44u64.to_le_bytes());
        end.extend([0; 12]);
        for n in [1, 1, len, list] {
            end.extend(n.to_le_bytes());
        }
        end.extend(LOCATOR64.to_le_bytes());
        end.extend([0; 4]);
        end.extend((list + len).to_le_bytes());
        end.extend([1, 0, 0, 0]);
        end.extend(END.to_le_bytes());
        end.extend([0xff; 16]);
        end.extend([0; 2]);

        let needs = listed(&end[len as usize..], size, 10).unwrap();
        assert_eq!(needs, Listed::Needs(end.len() as u64));
        let Listed::Files(files) = listed(&end, size, 10).unwrap() else {
            panic!("all of it is there");
        };
        assert_eq!((files.len(), files[0].place().start), (1, at));
        let mut part = LOCAL.to_le_bytes().to_vec();
        part.extend([0; 22]);
        part.extend([1, 0, 2, 0]);
        part.extend(b"f..far");
        assert_eq!(files[0].read_from(&part, at, 10).unwrap(), b"far");
        assert_eq!(files[0].read_from(&part, at + 1, 10), Err(Bad::Broken));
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
                for from in [0, 20] {
                    let end = bad.get(from..).unwrap_or_default();
                    if let Ok(Listed::Files(all)) = listed(end, bad.len() as u64, 100) {
                        for e in all {
                            let _ = (e.place(), e.read_from(end, from as u64, 1 << 16));
                        }
                    }
                }
                for e in entries(&bad, 1).unwrap_or_default() {
                    let _ = replace(&bad, &e, b"x".to_vec()).map(|new| written(&new));
                }
                let _ = rewrite(&bad, |_| Change::default()).map(|new| written(&new));
            }
            for e in entries(&z[..i], 100).unwrap_or_default() {
                let _ = read(&z[..i], &e, 1 << 16);
            }
        }
    }
}
