// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Unpacking a PDF's streams. A stream broken part way gives what could be
//! read of it, as every reader does, and none gives more than it is asked.

use flate2::{Decompress, FlushDecompress, Status};

use super::object::{Dict, Obj};

/// Unpacks b by the filter called name, to at most most bytes. None for a
/// filter whose output is a picture, or that isn't known.
pub fn unpack(name: &[u8], b: &[u8], parms: Option<&Dict>, most: usize) -> Option<Vec<u8>> {
    let out = match name {
        b"FlateDecode" | b"Fl" => predicted(flate(b, most), parms),
        b"LZWDecode" | b"LZW" => {
            let early = parms.is_none_or(|p| *p.get("EarlyChange") != Obj::Num(0.0));
            predicted(lzw(b, early, most), parms)
        }
        b"ASCII85Decode" | b"A85" => ascii85(b, most),
        b"ASCIIHexDecode" | b"AHx" => ascii_hex(b, most),
        b"RunLengthDecode" | b"RL" => run_length(b, most),
        b"Crypt" => b.get(..most).unwrap_or(b).to_vec(),
        _ => return None,
    };
    Some(out)
}

fn flate(b: &[u8], most: usize) -> Vec<u8> {
    let zlib = inflate(b, true, most);
    if !zlib.is_empty() || b.len() < 3 {
        return zlib;
    }
    // Written without its header, or with a broken one.
    inflate(b.get(2..).unwrap_or_default(), false, most)
}

/// Unpacks b, to at most most bytes, as far as it can be read.
pub fn inflate(b: &[u8], zlib: bool, most: usize) -> Vec<u8> {
    let mut d = Decompress::new(zlib);
    let mut out = Vec::with_capacity(b.len().saturating_mul(3).clamp(1024, 1 << 20).min(most));
    loop {
        let read = usize::try_from(d.total_in()).unwrap_or(usize::MAX);
        let had = out.len();
        if had >= most {
            return out;
        }
        if out.capacity() == had {
            out.reserve_exact(had.clamp(1024, 16 << 20).min(most - had));
        }
        let rest = b.get(read..).unwrap_or_default();
        match d.decompress_vec(rest, &mut out, FlushDecompress::None) {
            Ok(Status::Ok) if out.len() > had || out.len() == out.capacity() => {}
            _ => break,
        }
    }
    out.truncate(most);
    out
}

fn lzw(b: &[u8], early: bool, most: usize) -> Vec<u8> {
    const CLEAR: usize = 256;
    const END: usize = 257;
    let mut out: Vec<u8> = Vec::new();
    // Each code's bytes, as where they were last written in out.
    let mut table: Vec<(usize, usize)> = Vec::new();
    let mut last: Option<(usize, usize)> = None;
    let (mut width, mut held, mut bits) = (9u32, 0u32, 0u32);
    for &c in b {
        held = held << 8 | u32::from(c);
        bits += 8;
        if bits < width {
            continue;
        }
        bits -= width;
        let code = (held >> bits & ((1 << width) - 1)) as usize;
        held &= (1 << bits) - 1;
        match code {
            CLEAR => {
                table.clear();
                last = None;
                width = 9;
                continue;
            }
            END => break,
            _ => {}
        }
        let start = out.len();
        let from = if code < 256 {
            out.push(code as u8);
            None
        } else {
            match (table.get(code - 258).copied(), last) {
                (Some(place), _) => Some(place),
                // The code being made just now: the last one and its first.
                (None, Some((at, len))) if code - 258 == table.len() => Some((at, len + 1)),
                _ => break,
            }
        };
        if let Some((at, len)) = from {
            for i in at..at + len {
                let c = out.get(i).copied().unwrap_or(0);
                out.push(c);
            }
        }
        if out.len() > most {
            break;
        }
        if let Some((at, len)) = last {
            if table.len() < 4096 - 258 {
                table.push((at, len + 1));
            }
        }
        last = Some((start, out.len() - start));
        let next = table.len() + 258 + usize::from(early) + 1;
        width = match next {
            n if n > 2048 => 12,
            n if n > 1024 => 11,
            n if n > 512 => 10,
            _ => 9,
        };
    }
    out.truncate(most);
    out
}

fn ascii85(b: &[u8], most: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity((b.len() / 5 * 4).min(most));
    let (mut v, mut n) = (0u32, 0usize);
    for &c in b {
        match c {
            b'~' => break,
            // A z is four bytes, so it can grow.
            _ if out.len() >= most => break,
            b'z' if n == 0 => out.extend([0; 4]),
            b'!'..=b'u' => {
                v = v.wrapping_mul(85).wrapping_add(u32::from(c - b'!'));
                n += 1;
                if n == 5 {
                    out.extend(v.to_be_bytes());
                    (v, n) = (0, 0);
                }
            }
            _ => {}
        }
    }
    if n > 1 {
        for _ in n..5 {
            v = v.wrapping_mul(85).wrapping_add(84);
        }
        out.extend(v.to_be_bytes().into_iter().take(n - 1));
    }
    out.truncate(most);
    out
}

fn ascii_hex(b: &[u8], most: usize) -> Vec<u8> {
    let digits = b.iter().take_while(|&&c| c != b'>');
    let mut digits = digits.filter_map(|&c| u8::try_from(char::from(c).to_digit(16)?).ok());
    let mut out = Vec::new();
    while out.len() < most {
        let Some(high) = digits.next() else { break };
        out.push(high << 4 | digits.next().unwrap_or(0));
    }
    out
}

fn run_length(b: &[u8], most: usize) -> Vec<u8> {
    let mut out = Vec::new();
    let mut at = 0;
    while let Some(&n) = b.get(at) {
        at += 1;
        let n = usize::from(n);
        if n == 128 || out.len() > most {
            break;
        }
        if n < 128 {
            let end = b.len().min(at + n + 1);
            out.extend_from_slice(b.get(at..end).unwrap_or_default());
            at = end;
        } else if let Some(&c) = b.get(at) {
            out.resize(out.len() + 257 - n, c);
            at += 1;
        }
    }
    out.truncate(most);
    out
}

/// Undoes the prediction from the neighbours that a packer did first, in
/// place: a picture or a table may be as large as anything unpacked, and
/// isn't held twice.
fn predicted(mut b: Vec<u8>, parms: Option<&Dict>) -> Vec<u8> {
    let Some(p) = parms else { return b };
    let or = |k: &str, d: usize| p.get(k).size().filter(|&n| n > 0).unwrap_or(d);
    let kind = or("Predictor", 1);
    if kind < 2 {
        return b;
    }
    let bits = or("Colors", 1).min(64) * or("BitsPerComponent", 8).min(32);
    let row = or("Columns", 1)
        .min(1 << 24)
        .saturating_mul(bits)
        .div_ceil(8);
    let step = bits.div_ceil(8);
    if kind == 2 {
        return left_added(b, row, step, or("BitsPerComponent", 8));
    }
    // PNG's: each row starts with how it was predicted. Without that byte it
    // moves up to where the last one ends.
    let (mut from, mut start) = (0, 0);
    while let Some(&how) = b.get(from) {
        let line = from + 1..b.len().min(from + 1 + row);
        let len = line.len();
        b.copy_within(line, start);
        let (done, line) = b.split_at_mut(start);
        let above = start.checked_sub(row).and_then(|at| done.get(at..));
        row_added(line.get_mut(..len).unwrap_or_default(), above, step, how);
        from += 1 + len;
        start += len;
    }
    b.truncate(start);
    b
}

/// Adds to each byte of a row what was guessed for it from the one a step to
/// its left, the one above it and the one above that.
fn row_added(line: &mut [u8], above: Option<&[u8]>, step: usize, how: u8) {
    let above = above.unwrap_or_default();
    for i in 0..line.len() {
        let up = above.get(i).copied().unwrap_or(0);
        let (left, corner) = match i.checked_sub(step) {
            Some(i) => (line.get(i), above.get(i)),
            None => (None, None),
        };
        let (left, corner) = (left.copied(), corner.copied());
        let (left, corner) = (left.unwrap_or(0), corner.unwrap_or(0));
        let guess = match how {
            1 => left,
            2 => up,
            3 => ((u16::from(left) + u16::from(up)) / 2) as u8,
            4 => paeth(left, up, corner),
            _ => 0,
        };
        if let Some(x) = line.get_mut(i) {
            *x = x.wrapping_add(guess);
        }
    }
}

fn paeth(a: u8, b: u8, c: u8) -> u8 {
    let (x, y, z) = (i16::from(a), i16::from(b), i16::from(c));
    let p = x + y - z;
    let (da, db, dc) = ((p - x).abs(), (p - y).abs(), (p - z).abs());
    if da <= db && da <= dc {
        a
    } else if db <= dc {
        b
    } else {
        c
    }
}

/// Undoes TIFF's prediction, each number the difference from the one to its
/// left. Only that of whole bytes, which text and tables are in.
fn left_added(mut b: Vec<u8>, row: usize, step: usize, bits: usize) -> Vec<u8> {
    if bits != 8 {
        return b;
    }
    for line in b.chunks_mut(row.max(1)) {
        for i in step..line.len() {
            let left = line.get(i - step).copied().unwrap_or(0);
            if let Some(x) = line.get_mut(i) {
                *x = x.wrapping_add(left);
            }
        }
    }
    b
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::io::Write;

    use super::super::object::Lexer;
    use super::*;

    fn zlib(b: &[u8]) -> Vec<u8> {
        let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        z.write_all(b).unwrap();
        z.finish().unwrap()
    }

    #[test]
    fn flate_is_read_as_far_as_it_goes() {
        let text = b"All work and no play. ".repeat(500);
        let z = zlib(&text);
        assert_eq!(flate(&z, 1 << 20), text);
        assert_eq!(flate(&z, 100).len(), 100);
        let part = flate(z.get(..z.len() / 2).unwrap(), 1 << 20);
        assert!(text.starts_with(&part));
        assert_eq!(flate(b"x", 10), b"");
        let mut bare = vec![0, 0];
        bare.extend(z.get(2..).unwrap());
        assert_eq!(flate(&bare, 1 << 20), text);
    }

    #[test]
    fn the_older_packings_are_read() {
        assert_eq!(ascii85(b"87cURD]i,\"Ebo80~>", 100), b"Hello World!");
        assert_eq!(ascii85(b"z!!~>", 100), [0; 5]);
        assert_eq!(ascii_hex(b"48 65 6C6c 6F7>", 100), b"Hellop");
        assert_eq!(
            run_length(&[2, 1, 2, 3, 254, 9, 128, 7], 100),
            [1, 2, 3, 9, 9, 9]
        );
        // The example of the PDF specification.
        let z = [0x80, 0x0B, 0x60, 0x50, 0x22, 0x0C, 0x0C, 0x85, 0x01];
        assert_eq!(lzw(&z, true, 100), [45, 45, 45, 45, 45, 65, 45, 45, 45, 66]);
    }

    #[test]
    fn no_packing_gives_more_than_it_is_asked() {
        let codes = [0x80, 0x0B, 0x60, 0x50, 0x22, 0x0C, 0x0C, 0x85, 0x01];
        for (name, b) in [
            ("FlateDecode", zlib(&[7; 1000])),
            ("LZWDecode", codes.to_vec()),
            ("ASCII85Decode", vec![b'z'; 1000]),
            ("ASCIIHexDecode", vec![b'7'; 1000]),
            ("RunLengthDecode", vec![129; 1000]),
            ("Crypt", vec![7; 1000]),
        ] {
            let out = unpack(name.as_bytes(), &b, None, 6).unwrap();
            assert_eq!(out.len(), 6, "{name}");
        }
    }

    #[test]
    fn predictions_are_undone() {
        let parms = |s: &str| {
            let v = Lexer::new(s.as_bytes(), 0).value().unwrap();
            (**v.dict().unwrap()).clone()
        };
        let png = parms("<< /Predictor 12 /Columns 3 >>");
        let rows = vec![2, 1, 2, 3, 2, 1, 1, 1, 1, 5, 1, 1, 4, 1, 1, 1, 3, 2, 2, 2];
        assert_eq!(
            predicted(rows, Some(&png)),
            [1, 2, 3, 2, 3, 4, 5, 6, 7, 6, 7, 8, 5, 8, 10]
        );
        // The second row is guessed from the first as any other is.
        let second = vec![0, 100, 100, 10, 4, 156, 50, 251, 1, 7];
        assert_eq!(predicted(second, Some(&png)), [100, 100, 10, 0, 50, 5, 7]);
        let tiff = parms("<< /Predictor 2 /Columns 3 >>");
        assert_eq!(
            predicted(vec![1, 1, 1, 5, 1, 1], Some(&tiff)),
            [1, 2, 3, 5, 6, 7]
        );
    }
}
