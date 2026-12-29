// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! A workbook's files, as Go's archive/zip and excelize's
//! `ReadZipReader` find them: stored and deflated entries, ZIP64, and a
//! ZIP that something was put before. A part is unpacked only when it is
//! read, whole or (the sheet and its texts) in pieces, so what a workbook
//! takes in memory doesn't grow with what else is packed in it.

use std::collections::HashMap;
use std::io::Read;

use super::xml::{Source, XmlErr};
use super::Bad;

/// Go's `ErrFormat` and the other errors that make excelize's
/// OpenReader fail, for which Go says the file isn't a workbook.
const NOT_WORKBOOK: &str = "it isn't an Excel workbook";

pub fn not_workbook() -> Bad {
    Bad(NOT_WORKBOOK.into())
}

/// The largest part held in memory whole.
const MAX_PART: u64 = 64 << 20;
/// The most a part read in pieces unpacks to.
const MAX_STREAM: u64 = 1 << 30;
/// excelize's `UnzipSizeLimit`: the most a workbook's files may claim to
/// be, all together.
const MAX_CLAIMED: u64 = 1000 << 24;
/// How much is unpacked at a time.
const PIECE: usize = 64 << 10;

const DIR_LEN: usize = 46;
const FILE_LEN: usize = 30;
const LOCATOR_LEN: usize = 20;
/// What a 32-bit size or place holds when ZIP64's extra field has it.
const IN_EXTRA: u64 = u32::MAX as u64;

/// The number of `N` bytes at `at`, least first.
fn number<const N: usize>(b: &[u8], at: usize) -> Option<u64> {
    let s: &[u8; N] = b.get(at..)?.first_chunk()?;
    Some(s.iter().rev().fold(0, |n, b| n << 8 | u64::from(*b)))
}

fn u16_at(b: &[u8], at: usize) -> Option<usize> {
    number::<2>(b, at).and_then(|n| usize::try_from(n).ok())
}

fn signed(b: &[u8], at: usize, sign: &[u8; 4]) -> bool {
    b.get(at..).is_some_and(|b| b.starts_with(sign))
}

/// Go's `findSignatureInBlock`.
fn find_signature(b: &[u8]) -> Option<usize> {
    let last = b.len().checked_sub(22)?;
    let at = (0..=last).rev().find(|i| signed(b, *i, b"PK\x05\x06"))?;
    let comment = u16_at(b, at + 20)?;
    (comment + 22 + at <= b.len()).then_some(at)
}

/// Where the central directory is and how many files it says it lists.
struct Directory {
    records: u64,
    size: u64,
    offset: u64,
    /// Where the record that says so is.
    end: usize,
}

/// Go's `readDirectoryEnd`, but for the place it settles on.
fn directory(b: &[u8]) -> Option<Directory> {
    // The last KiB, then the last 65 KiB.
    let tail = |len: usize| {
        let from = b.len().saturating_sub(len);
        find_signature(b.get(from..)?).map(|p| from + p)
    };
    let end = tail(1024).or_else(|| tail(65 << 10))?;
    let d = Directory {
        records: number::<2>(b, end + 10)?,
        size: number::<4>(b, end + 12)?,
        offset: number::<4>(b, end + 16)?,
        end,
    };
    if d.records != 0xffff && d.size != IN_EXTRA && d.offset != IN_EXTRA {
        return Some(d);
    }
    // ZIP64's own record, which a locator before this one points to.
    let Some(locator) = end.checked_sub(LOCATOR_LEN) else {
        return Some(d);
    };
    let there = signed(b, locator, b"PK\x06\x07")
        && number::<4>(b, locator + 4)? == 0
        && number::<4>(b, locator + 16)? == 1;
    if !there {
        return Some(d);
    }
    let end = usize::try_from(number::<8>(b, locator + 8)?).ok()?;
    if !signed(b, end, b"PK\x06\x06") {
        return None;
    }
    Some(Directory {
        records: number::<8>(b, end.checked_add(32)?)?,
        size: number::<8>(b, end.checked_add(40)?)?,
        offset: number::<8>(b, end.checked_add(48)?)?,
        end,
    })
}

/// How a header of the central directory reads.
enum Header {
    File(Entry, String, usize),
    /// Not a header, or one cut short: the directory ends.
    End,
    /// Go's `io.EOF`, which it doesn't take for the end.
    Nothing,
}

struct Entry {
    deflated: bool,
    /// Go reads only stored and deflated entries.
    known: bool,
    packed: u64,
    size: u64,
    offset: u64,
}

/// Go's `readDirectoryHeader`.
fn header(b: &[u8], at: usize) -> Header {
    let Some(b) = b.get(at..).filter(|b| !b.is_empty()) else {
        return Header::Nothing;
    };
    read_header(b).unwrap_or(Header::End)
}

fn read_header(b: &[u8]) -> Option<Header> {
    let fixed = b.get(..DIR_LEN)?;
    if !fixed.starts_with(b"PK\x01\x02") {
        return None;
    }
    let method = u16_at(b, 10)?;
    let (name_len, extra_len, comment_len) = (u16_at(b, 28)?, u16_at(b, 30)?, u16_at(b, 32)?);
    let len = DIR_LEN + name_len + extra_len + comment_len;
    let var = b.get(DIR_LEN..)?;
    if len > DIR_LEN && var.is_empty() {
        return Some(Header::Nothing);
    }
    b.get(..len)?;
    let mut e = Entry {
        deflated: method == 8,
        known: method == 0 || method == 8,
        packed: number::<4>(b, 20)?,
        size: number::<4>(b, 24)?,
        offset: number::<4>(b, 42)?,
    };
    let extra = var.get(name_len..name_len + extra_len)?;
    zip64(extra, &mut e)?;
    let name = String::from_utf8_lossy(var.get(..name_len)?).into_owned();
    Some(Header::File(e, name, len))
}

/// Takes from the extra field the sizes and place that don't fit in 32
/// bits; None when they should be there and aren't.
fn zip64(mut extra: &[u8], e: &mut Entry) -> Option<()> {
    while let (Some(tag), Some(len)) = (u16_at(extra, 0), u16_at(extra, 2)) {
        let Some(field) = extra.get(4..4 + len) else {
            break;
        };
        if tag == 1 {
            let mut at = 0;
            for v in [&mut e.size, &mut e.packed, &mut e.offset] {
                if *v == IN_EXTRA {
                    *v = number::<8>(field, at)?;
                    at += 8;
                }
            }
        }
        extra = extra.get(4 + len..).unwrap_or_default();
    }
    Some(())
}

/// A part of the workbook, still packed.
#[derive(Clone, Copy)]
struct Part<'a> {
    packed: &'a [u8],
    deflated: bool,
    size: u64,
}

/// The workbook's files by name, names as excelize keeps them.
pub struct Zip<'a>(HashMap<String, Part<'a>>);

impl<'a> Zip<'a> {
    /// Go's `zip.NewReader` and `ReadZipReader`.
    pub fn open(b: &'a [u8]) -> Result<Zip<'a>, Bad> {
        read(b).ok_or_else(not_workbook)
    }

    pub fn has(&self, name: &str) -> bool {
        self.0.contains_key(name)
    }

    /// How large the part says it is.
    pub fn size(&self, name: &str) -> u64 {
        self.0.get(name).map_or(0, |p| p.size)
    }

    /// The part, whole; one that isn't there is empty.
    pub fn part(&self, name: &str) -> Result<Vec<u8>, XmlErr> {
        let Some(part) = self.0.get(name) else {
            return Ok(Vec::new());
        };
        let mut out = Vec::new();
        let mut from = Unpack::new(*part, name, MAX_PART)?;
        while from.step(&mut out)? {}
        Ok(out)
    }

    /// The part in pieces.
    pub fn pieces(&self, name: &str) -> Result<Unpack<'a>, XmlErr> {
        let part = self.0.get(name).copied().unwrap_or(Part {
            packed: &[],
            deflated: false,
            size: 0,
        });
        Unpack::new(part, name, MAX_STREAM)
    }
}

fn read(b: &[u8]) -> Option<Zip<'_>> {
    if b.len() < 8 {
        return None;
    }
    let d = directory(b)?;
    let whole = i64::try_from(b.len()).ok()?;
    let (size, offset) = (i64::try_from(d.size).ok()?, i64::try_from(d.offset).ok()?);
    // What was put before the ZIP moves every place in it.
    let mut before = i64::try_from(d.end)
        .ok()?
        .checked_sub(size)?
        .checked_sub(offset)?;
    let start = before.checked_add(offset)?;
    if start < 0 || start >= whole {
        return None;
    }
    // Some ZIPs say so wrongly: when a header is where it would be with
    // nothing before, nothing is.
    if before > 0 && matches!(header(b, usize::try_from(offset).ok()?), Header::File(..)) {
        before = 0;
    }

    let mut entries = Vec::new();
    let mut at = usize::try_from(before.checked_add(offset)?).ok()?;
    loop {
        match header(b, at) {
            Header::File(e, name, len) => {
                entries.push((e, name));
                at += len;
            }
            Header::End => break,
            Header::Nothing => return None,
        }
    }
    // Only the last 16 bits of the count are sure to be there.
    if u64::try_from(entries.len()).ok()? % 65536 != d.records % 65536 {
        return None;
    }

    let mut files = HashMap::with_capacity(entries.len());
    let mut claimed = 0u64;
    for (e, name) in entries {
        claimed = claimed.checked_add(e.size)?;
        if claimed > MAX_CLAIMED {
            return None;
        }
        let part = find(b, &e, &name, before)?;
        // Of two with one name, the last is kept.
        files.insert(kept_name(&name), part);
    }
    Some(Zip(files))
}

/// The name excelize keeps a file by.
fn kept_name(name: &str) -> String {
    let name = name.replace('\\', "/");
    match name.to_lowercase().as_str() {
        "[content_types].xml" => "[Content_Types].xml".into(),
        "xl/sharedstrings.xml" => "xl/sharedStrings.xml".into(),
        _ => name,
    }
}

/// Go's `File.Open`: where an entry's bytes are.
fn find<'a>(b: &'a [u8], e: &Entry, name: &str, before: i64) -> Option<Part<'a>> {
    let at = i64::try_from(e.offset).ok()?.checked_add(before)?;
    let local = b.get(usize::try_from(at).ok()?..)?;
    let fixed = local.get(..FILE_LEN)?;
    if !fixed.starts_with(b"PK\x03\x04") {
        return None;
    }
    let skip = FILE_LEN + u16_at(fixed, 26)? + u16_at(fixed, 28)?;
    if name.ends_with('/') {
        return Some(Part {
            packed: &[],
            deflated: false,
            size: 0,
        });
    }
    if !e.known {
        return None;
    }
    let rest = local.get(skip..).unwrap_or_default();
    let len = usize::try_from(e.packed).unwrap_or(usize::MAX);
    Some(Part {
        packed: rest.get(..len).unwrap_or(rest),
        deflated: e.deflated,
        size: e.size,
    })
}

/// A part being unpacked. It must give as many bytes as it says it holds;
/// Go reads part of one that doesn't, and then finds its XML broken.
pub struct Unpack<'a> {
    from: Packed<'a>,
    left: u64,
}

enum Packed<'a> {
    Stored(&'a [u8]),
    Deflated(flate2::bufread::DeflateDecoder<&'a [u8]>),
}

impl<'a> Unpack<'a> {
    fn new(part: Part<'a>, name: &str, max: u64) -> Result<Unpack<'a>, XmlErr> {
        if part.size > max {
            return Err(XmlErr::Refused(format!(
                "{name} in it is bigger than {} MB",
                max >> 20
            )));
        }
        Ok(Unpack {
            from: if part.deflated {
                Packed::Deflated(flate2::bufread::DeflateDecoder::new(part.packed))
            } else {
                Packed::Stored(part.packed)
            },
            left: part.size,
        })
    }

    /// Adds the next piece to `out`; false at the end.
    fn step(&mut self, out: &mut Vec<u8>) -> Result<bool, XmlErr> {
        let broken = || XmlErr::Refused(NOT_WORKBOOK.into());
        let got = match &mut self.from {
            Packed::Stored(rest) => {
                let (piece, after) = rest.split_at(rest.len().min(PIECE));
                out.extend_from_slice(piece);
                *rest = after;
                piece.len()
            }
            Packed::Deflated(from) => {
                let limit = u64::try_from(PIECE).unwrap_or(u64::MAX);
                let mut piece = from.by_ref().take(limit);
                piece.read_to_end(out).map_err(|_| broken())?
            }
        };
        let n = u64::try_from(got).unwrap_or(u64::MAX);
        self.left = self.left.checked_sub(n).ok_or_else(broken)?;
        if got == 0 && self.left > 0 {
            return Err(broken());
        }
        Ok(got > 0)
    }
}

impl Source for Unpack<'_> {
    fn next(&mut self, out: &mut Vec<u8>) -> Result<(), XmlErr> {
        self.step(out).map(|_| ())
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
pub(super) mod tests {
    use super::*;

    /// A ZIP of stored entries.
    pub fn stored(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut dir = Vec::new();
        for (name, data) in files {
            let off = u32::try_from(out.len()).unwrap();
            let n = u16::try_from(name.len()).unwrap();
            let len = u32::try_from(data.len()).unwrap();
            let crc = kinetio_http::compress::crc32(0, data);
            out.extend_from_slice(b"PK\x03\x04\x14\x00\x00\x00\x00\x00\x00\x00\x00\x00");
            out.extend_from_slice(&crc.to_le_bytes());
            out.extend_from_slice(&len.to_le_bytes());
            out.extend_from_slice(&len.to_le_bytes());
            out.extend_from_slice(&n.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(name.as_bytes());
            out.extend_from_slice(data);
            dir.extend_from_slice(b"PK\x01\x02\x14\x00\x14\x00\x00\x00\x00\x00\x00\x00\x00\x00");
            dir.extend_from_slice(&crc.to_le_bytes());
            dir.extend_from_slice(&len.to_le_bytes());
            dir.extend_from_slice(&len.to_le_bytes());
            dir.extend_from_slice(&n.to_le_bytes());
            dir.extend_from_slice(&[0; 12]);
            dir.extend_from_slice(&off.to_le_bytes());
            dir.extend_from_slice(name.as_bytes());
        }
        let at = u32::try_from(out.len()).unwrap();
        let count = u16::try_from(files.len()).unwrap();
        out.extend_from_slice(&dir);
        out.extend_from_slice(b"PK\x05\x06\x00\x00\x00\x00");
        out.extend_from_slice(&count.to_le_bytes());
        out.extend_from_slice(&count.to_le_bytes());
        out.extend_from_slice(&u32::try_from(dir.len()).unwrap().to_le_bytes());
        out.extend_from_slice(&at.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out
    }

    #[test]
    fn reads_files_as_go_reads_them() {
        let z = stored(&[
            ("[content_types].XML", b"ct"),
            ("xl\\SharedStrings.xml", b"ss"),
            ("a/", b""),
            ("x.xml", b"1"),
            ("x.xml", b"2"),
        ]);
        let part = |b: &[u8], name: &str| Zip::open(b).unwrap().part(name).unwrap();
        assert_eq!(part(&z, "[Content_Types].xml"), b"ct");
        assert_eq!(part(&z, "xl/sharedStrings.xml"), b"ss");
        assert_eq!(part(&z, "a/"), b"");
        assert_eq!(part(&z, "x.xml"), b"2");
        let bad = |b: &[u8]| Zip::open(b).err();
        assert_eq!(bad(b"PK\x03\x04 not a zip at all"), Some(not_workbook()));
        assert_eq!(bad(&z[..z.len() - 3]), Some(not_workbook()));

        // Something before the ZIP, with its places as they were.
        let mut moved = b"#!/bin/sh\n".to_vec();
        moved.extend_from_slice(&z);
        assert_eq!(part(&moved, "x.xml"), b"2");
    }

    /// A part whose size isn't what the directory says, and one that is
    /// too big, are refused when they are read.
    #[test]
    fn refuses_parts_that_are_not_what_they_say() {
        let z = stored(&[("x.xml", b"12345")]);
        let dir = z.windows(4).position(|w| w == b"PK\x01\x02").unwrap();
        let sized = |size: u32| {
            let mut z = z.clone();
            z[dir + 24..dir + 28].copy_from_slice(&size.to_le_bytes());
            Zip::open(&z).unwrap().part("x.xml").unwrap_err()
        };
        for size in [4, 6] {
            assert_eq!(sized(size), XmlErr::Refused(NOT_WORKBOOK.into()));
        }
        assert_eq!(
            sized(100 << 20).to_string(),
            "x.xml in it is bigger than 64 MB"
        );
    }

    #[test]
    fn reads_the_sizes_zip64_keeps_apart() {
        let mut z = stored(&[("x.xml", b"12345")]);
        let dir = z.windows(4).position(|w| w == b"PK\x01\x02").unwrap();
        z[dir + 24..dir + 28].copy_from_slice(&[0xff; 4]);
        z[dir + 30..dir + 32].copy_from_slice(&12u16.to_le_bytes());
        let extra = [1, 0, 8, 0, 5, 0, 0, 0, 0, 0, 0, 0];
        let at = dir + 46 + 5;
        z.splice(at..at, extra);
        let end = z.len() - 22;
        let size = u32::from_le_bytes(z[end + 12..end + 16].try_into().unwrap()) + 12;
        z[end + 12..end + 16].copy_from_slice(&size.to_le_bytes());
        assert_eq!(Zip::open(&z).unwrap().part("x.xml").unwrap(), b"12345");
    }
}
