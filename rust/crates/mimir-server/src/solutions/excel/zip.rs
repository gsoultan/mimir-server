// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! A workbook's files, as Go's archive/zip and excelize's
//! `ReadZipReader` read them: stored and deflated entries, every one
//! read whole. What Go would read in a way that depends on how it
//! buffers (sizes that don't match, ZIP64, encryption, prefixed data)
//! is left to the Go server.

use std::collections::HashMap;

use kinetio_http::compress::{inflate, InflateError};

use super::Bad;

/// Go's `ErrFormat` and the other errors that make excelize's
/// OpenReader fail, for which Go says the file isn't a workbook.
fn not_workbook() -> Bad {
    Bad::Why("it isn't an Excel workbook".into())
}

fn not_here() -> Bad {
    Bad::NotHere("This Excel file is read by the Go server.".into())
}

/// The largest file in a workbook read here (Go reads larger ones).
const MAX_ENTRY: u64 = 64 << 20;
/// The most a workbook may hold, unpacked, to be read here.
const MAX_TOTAL: u64 = 512 << 20;
/// excelize's `StreamChunkSize`: sheets and shared strings larger than
/// this Go reads from a temporary file.
pub const STREAM_CHUNK: u64 = 16 << 20;

fn u16_at(b: &[u8], at: usize) -> Option<u16> {
    let s = b.get(at..at + 2)?;
    Some(u16::from_le_bytes([*s.first()?, *s.get(1)?]))
}

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    let s = b.get(at..at + 4)?;
    Some(u32::from_le_bytes([
        *s.first()?,
        *s.get(1)?,
        *s.get(2)?,
        *s.get(3)?,
    ]))
}

/// Go's `findSignatureInBlock`.
fn find_signature(b: &[u8]) -> Option<usize> {
    let mut i = b.len().checked_sub(22)?;
    loop {
        if b.get(i..i + 4) == Some(b"PK\x05\x06") {
            let n = usize::from(u16_at(b, i + 20)?);
            if n + 22 + i > b.len() {
                return None;
            }
            return Some(i);
        }
        i = i.checked_sub(1)?;
    }
}

struct Entry {
    name: String,
    flags: u16,
    method: u16,
    csize: u64,
    usize: u64,
    offset: u64,
}

/// The workbook's files by name, names as excelize keeps them.
pub fn files(b: &[u8]) -> Result<HashMap<String, Vec<u8>>, Bad> {
    if b.len() < 8 {
        return Err(not_workbook());
    }
    let size = b.len();
    // readDirectoryEnd: the last 1 KiB, then the last 65 KiB.
    let mut end = None;
    for len in [1024usize, 65 * 1024] {
        let len = len.min(size);
        let block = b.get(size - len..).unwrap_or_default();
        if let Some(p) = find_signature(block) {
            end = Some(size - len + p);
            break;
        }
        if len == size {
            break;
        }
    }
    let Some(eocd) = end else {
        return Err(not_workbook());
    };
    let records = u16_at(b, eocd + 10).ok_or_else(not_workbook)?;
    let dir_size = u32_at(b, eocd + 12).ok_or_else(not_workbook)?;
    let dir_offset = u32_at(b, eocd + 16).ok_or_else(not_workbook)?;
    if records == 0xffff || dir_size == u32::MAX || dir_offset == u32::MAX {
        return Err(not_here());
    }
    let base =
        i64::try_from(eocd).unwrap_or(i64::MAX) - i64::from(dir_size) - i64::from(dir_offset);
    let o = base + i64::from(dir_offset);
    if o < 0 || o >= i64::try_from(size).unwrap_or(i64::MAX) {
        return Err(not_workbook());
    }
    if base != 0 {
        return Err(not_here());
    }

    // The central directory, header after header until one is bad.
    let mut entries = Vec::new();
    let mut at = usize::try_from(dir_offset).map_err(|_| not_here())?;
    loop {
        let rest = size.saturating_sub(at);
        if rest == 0 {
            // io.ReadFull reading nothing: Go's io.EOF, an error.
            return Err(not_workbook());
        }
        if rest < 46 {
            break;
        }
        if u32_at(b, at) != Some(0x0201_4b50) {
            break;
        }
        let field = |off: usize| u16_at(b, at + off).unwrap_or(0);
        let word = |off: usize| u32_at(b, at + off).unwrap_or(0);
        let (flags, method) = (field(8), field(10));
        let (csize, usize_, name_len, extra_len, comment_len) =
            (word(20), word(24), field(28), field(30), field(32));
        let offset = word(42);
        let var = usize::from(name_len) + usize::from(extra_len) + usize::from(comment_len);
        let after = size.saturating_sub(at + 46);
        if var > 0 && after == 0 {
            return Err(not_workbook());
        }
        if after < var {
            break;
        }
        if csize == u32::MAX || usize_ == u32::MAX || offset == u32::MAX {
            return Err(not_here());
        }
        let raw = b
            .get(at + 46..at + 46 + usize::from(name_len))
            .unwrap_or_default();
        let Ok(name) = std::str::from_utf8(raw) else {
            return Err(not_here());
        };
        entries.push(Entry {
            name: name.to_owned(),
            flags,
            method,
            csize: u64::from(csize),
            usize: u64::from(usize_),
            offset: u64::from(offset),
        });
        at += 46 + var;
    }
    if entries.len() % 65536 != usize::from(records) {
        return Err(not_workbook());
    }

    // ReadZipReader: every file read whole, names as excelize keeps them.
    let mut out = HashMap::new();
    let mut total = 0u64;
    for e in entries {
        total += e.usize;
        if e.usize > MAX_ENTRY || total > MAX_TOTAL {
            return Err(not_here());
        }
        let mut name = e.name.replace('\\', "/");
        let lower = name.to_ascii_lowercase();
        if lower == "[content_types].xml" {
            name = "[Content_Types].xml".into();
        } else if lower == "xl/sharedstrings.xml" {
            name = "xl/sharedStrings.xml".into();
        }
        if (name.eq_ignore_ascii_case("xl/sharedStrings.xml")
            || lower.starts_with("xl/worksheets/sheet"))
            && e.usize > STREAM_CHUNK
        {
            return Err(not_here());
        }
        let data = read(b, &e)?;
        if out.insert(name, data).is_some() {
            return Err(not_here());
        }
    }
    Ok(out)
}

/// Go's `readFile` for one entry.
fn read(b: &[u8], e: &Entry) -> Result<Vec<u8>, Bad> {
    let at = usize::try_from(e.offset).map_err(|_| not_here())?;
    if b.len() < at + 30 {
        return Err(not_workbook());
    }
    if u32_at(b, at) != Some(0x0403_4b50) {
        return Err(not_workbook());
    }
    let name_len = usize::from(u16_at(b, at + 26).unwrap_or(0));
    let extra_len = usize::from(u16_at(b, at + 28).unwrap_or(0));
    if e.name.ends_with('/') {
        return Ok(Vec::new());
    }
    if e.method != 0 && e.method != 8 {
        return Err(not_workbook());
    }
    if e.flags & 1 != 0 {
        return Err(not_here());
    }
    let start = at + 30 + name_len + extra_len;
    let csize = usize::try_from(e.csize).map_err(|_| not_here())?;
    let want = usize::try_from(e.usize).map_err(|_| not_here())?;
    let Some(body) = b.get(start..start + csize) else {
        return Err(not_here());
    };
    if e.method == 0 {
        if csize != want {
            return Err(not_here());
        }
        return Ok(body.to_vec());
    }
    let mut out = Vec::with_capacity(want);
    match inflate(body, &mut out, want) {
        Ok(_) if out.len() == want => Ok(out),
        Ok(_) | Err(InflateError::TooLarge) => Err(not_here()),
        Err(InflateError::Corrupt) => Err(not_workbook()),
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
        ]);
        let f = files(&z).unwrap();
        assert_eq!(f["[Content_Types].xml"], b"ct");
        assert_eq!(f["xl/sharedStrings.xml"], b"ss");
        assert_eq!(f["a/"], b"");
        assert_eq!(
            files(b"PK\x03\x04 not a zip at all").unwrap_err(),
            not_workbook()
        );
        let mut cut = z.clone();
        cut.truncate(z.len() - 3);
        assert_eq!(files(&cut).unwrap_err(), not_workbook());
        let dup = stored(&[("x.xml", b"1"), ("x.xml", b"2")]);
        assert!(matches!(files(&dup), Err(Bad::NotHere(_))));
    }
}
