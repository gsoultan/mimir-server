// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! A ZIP archive as Go's archive/zip `Writer` writes one through
//! `CreateHeader`: each file's local header with a data descriptor after
//! the data, no times, no extra fields, then the central directory and
//! its end record. Archives this small never need Zip64.

pub const STORE: u16 = 0;
pub const DEFLATE: u16 = 8;

struct Entry {
    name: String,
    flags: u16,
    method: u16,
    crc: u32,
    size: u32,
    compressed: u32,
    offset: u32,
}

#[derive(Default)]
pub struct Writer {
    out: Vec<u8>,
    /// How much of the archive was taken before what `out` holds.
    taken: usize,
    dir: Vec<Entry>,
}

/// Whether the name needs the UTF-8 flag (it holds a byte outside the ASCII
/// most code pages share).
fn needs_utf8(name: &str) -> bool {
    name.chars()
        .any(|r| (r as u32) < 0x20 || (r as u32) > 0x7d || r == '\\')
}

impl Writer {
    pub fn new() -> Writer {
        Writer::default()
    }

    /// Adds a file: `data` is what is stored, already compressed when
    /// `method` says so, `raw` what it holds.
    pub fn add(&mut self, name: &str, method: u16, raw: &[u8], data: &[u8]) {
        let mut flags = 0x8; // a data descriptor follows the data
        if needs_utf8(name) {
            flags |= 0x800;
        }
        let e = Entry {
            name: name.to_owned(),
            flags,
            method,
            crc: crc32(raw),
            size: raw.len() as u32,
            compressed: data.len() as u32,
            offset: self.size() as u32,
        };
        let o = &mut self.out;
        o.extend_from_slice(&0x0403_4b50_u32.to_le_bytes());
        o.extend_from_slice(&20_u16.to_le_bytes()); // version needed
        o.extend_from_slice(&e.flags.to_le_bytes());
        o.extend_from_slice(&e.method.to_le_bytes());
        o.extend_from_slice(&[0; 4]); // time and date
        o.extend_from_slice(&[0; 12]); // CRC and sizes, in the descriptor
        o.extend_from_slice(&(e.name.len() as u16).to_le_bytes());
        o.extend_from_slice(&[0; 2]); // extra
        o.extend_from_slice(e.name.as_bytes());
        o.extend_from_slice(data);
        o.extend_from_slice(&0x0807_4b50_u32.to_le_bytes());
        o.extend_from_slice(&e.crc.to_le_bytes());
        o.extend_from_slice(&e.compressed.to_le_bytes());
        o.extend_from_slice(&e.size.to_le_bytes());
        self.dir.push(e);
    }

    /// How large the archive is so far.
    pub fn size(&self) -> usize {
        self.taken + self.out.len()
    }

    /// What came to the archive since the last time, to be written elsewhere.
    pub fn take(&mut self) -> Vec<u8> {
        let out = std::mem::take(&mut self.out);
        self.taken += out.len();
        out
    }

    /// The central directory and the end record; the archive, or what of it
    /// wasn't taken yet.
    pub fn finish(mut self) -> Vec<u8> {
        let mut start = self.size() as u32;
        let taken = self.taken;
        let o = &mut self.out;
        for e in &self.dir {
            o.extend_from_slice(&0x0201_4b50_u32.to_le_bytes());
            o.extend_from_slice(&20_u16.to_le_bytes()); // made by
            o.extend_from_slice(&20_u16.to_le_bytes()); // needed
            o.extend_from_slice(&e.flags.to_le_bytes());
            o.extend_from_slice(&e.method.to_le_bytes());
            o.extend_from_slice(&[0; 4]); // time and date
            o.extend_from_slice(&e.crc.to_le_bytes());
            o.extend_from_slice(&e.compressed.to_le_bytes());
            o.extend_from_slice(&e.size.to_le_bytes());
            o.extend_from_slice(&(e.name.len() as u16).to_le_bytes());
            o.extend_from_slice(&[0; 8]); // extra, comment, disk, internal attributes
            o.extend_from_slice(&[0; 4]); // external attributes
            o.extend_from_slice(&e.offset.to_le_bytes());
            o.extend_from_slice(e.name.as_bytes());
        }
        let mut size = (taken + o.len()) as u32 - start;
        let records = (self.dir.len().min(0xffff) as u16).to_le_bytes();
        if self.dir.len() >= 0xffff {
            // More files than the end record counts: Go adds a zip64 one.
            let end = (taken + o.len()) as u64;
            o.extend_from_slice(&0x0606_4b50_u32.to_le_bytes());
            o.extend_from_slice(&44_u64.to_le_bytes()); // what follows
            o.extend_from_slice(&45_u16.to_le_bytes()); // made by
            o.extend_from_slice(&45_u16.to_le_bytes()); // needed
            o.extend_from_slice(&[0; 8]); // disk numbers
            for n in [
                self.dir.len() as u64,
                self.dir.len() as u64,
                u64::from(size),
                u64::from(start),
            ] {
                o.extend_from_slice(&n.to_le_bytes());
            }
            o.extend_from_slice(&0x0706_4b50_u32.to_le_bytes());
            o.extend_from_slice(&[0; 4]); // disk
            o.extend_from_slice(&end.to_le_bytes());
            o.extend_from_slice(&1_u32.to_le_bytes()); // disks
            (size, start) = (u32::MAX, u32::MAX);
        }
        o.extend_from_slice(&0x0605_4b50_u32.to_le_bytes());
        o.extend_from_slice(&[0; 4]); // disk numbers
        o.extend_from_slice(&records);
        o.extend_from_slice(&records);
        o.extend_from_slice(&size.to_le_bytes());
        o.extend_from_slice(&start.to_le_bytes());
        o.extend_from_slice(&[0; 2]); // comment
        self.out
    }
}

/// CRC-32 (IEEE), as Go's hash/crc32.
pub fn crc32(data: &[u8]) -> u32 {
    static TABLE: std::sync::OnceLock<[u32; 256]> = std::sync::OnceLock::new();
    let table = TABLE.get_or_init(|| {
        let mut t = [0_u32; 256];
        for (i, v) in t.iter_mut().enumerate() {
            let mut c = i as u32;
            for _ in 0..8 {
                c = if c & 1 == 1 {
                    0xedb8_8320 ^ (c >> 1)
                } else {
                    c >> 1
                };
            }
            *v = c;
        }
        t
    });
    !data
        .iter()
        .fold(!0_u32, |c, &b| table[usize::from((c as u8) ^ b)] ^ (c >> 8))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn an_archive_taken_in_pieces_is_the_same() {
        let body = |i: usize| format!("file {i}").into_bytes();
        for n in [3, 70_000] {
            let (mut whole, mut parts, mut got) = (Writer::new(), Writer::new(), Vec::new());
            for i in 0..n {
                let (name, b) = (format!("d/{i}"), body(i));
                whole.add(&name, STORE, &b, &b);
                parts.add(&name, STORE, &b, &b);
                if i % 7 == 0 {
                    got.extend(parts.take());
                    assert_eq!(parts.size(), got.len());
                }
            }
            got.extend(parts.finish());
            assert!(got == whole.finish());
        }
    }

    #[test]
    fn crc() {
        assert_eq!(crc32(b""), 0);
        assert_eq!(
            crc32(b"The quick brown fox jumps over the lazy dog"),
            0x414f_a339
        );
    }
}
