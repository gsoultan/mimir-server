// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Finding rows of a result by id, as internal/api's solutionfiles.go does:
//! through the keys file a run wrote (`<offset>\t<quoted key>` lines,
//! sorted by key), or else by reading the columns that look like ids. Go
//! keeps what it read in memory for the next call; that only saves time,
//! so here each call reads again.

use std::io::{self, Read as _, Seek as _, SeekFrom};
use std::path::Path;

use crate::csv;

/// Where a key's row starts in the result file.
#[derive(Clone, Debug, PartialEq)]
pub struct KeyAt {
    pub key: Vec<u8>,
    pub at: i64,
}

/// Go's `keys`: the keys file read, lines that don't read skipped.
pub fn read_keys(path: &Path) -> io::Result<Vec<KeyAt>> {
    let b = std::fs::read(path)?;
    let mut out = Vec::new();
    for line in b.split(|&c| c == b'\n') {
        let Some(tab) = line.iter().position(|&c| c == b'\t') else {
            continue;
        };
        let (at, q) = (&line[..tab], &line[tab + 1..]);
        let Some(at) = std::str::from_utf8(at)
            .ok()
            .and_then(|s| s.parse::<i64>().ok())
        else {
            continue;
        };
        if let Some(key) = unquote(q) {
            out.push(KeyAt { key, at });
        }
    }
    Ok(out)
}

/// Go's `strconv.Unquote` of a double-quoted string, as bytes.
pub fn unquote(q: &[u8]) -> Option<Vec<u8>> {
    let inner = q.strip_prefix(b"\"")?;
    let mut out = Vec::with_capacity(inner.len());
    let mut i = 0;
    loop {
        let c = *inner.get(i)?;
        match c {
            b'"' => return (i + 1 == inner.len()).then_some(out),
            b'\n' => return None,
            b'\\' => {
                let e = *inner.get(i + 1)?;
                i += 2;
                match e {
                    b'a' => out.push(7),
                    b'b' => out.push(8),
                    b'f' => out.push(12),
                    b'n' => out.push(b'\n'),
                    b'r' => out.push(b'\r'),
                    b't' => out.push(b'\t'),
                    b'v' => out.push(11),
                    b'\\' => out.push(b'\\'),
                    b'"' => out.push(b'"'),
                    b'x' => {
                        let h = std::str::from_utf8(inner.get(i..i + 2)?).ok()?;
                        if !h.bytes().all(|c| c.is_ascii_hexdigit()) {
                            return None;
                        }
                        out.push(u8::from_str_radix(h, 16).ok()?);
                        i += 2;
                    }
                    b'u' | b'U' => {
                        let n = if e == b'u' { 4 } else { 8 };
                        let h = std::str::from_utf8(inner.get(i..i + n)?).ok()?;
                        if !h.bytes().all(|c| c.is_ascii_hexdigit()) {
                            return None;
                        }
                        let r = char::from_u32(u32::from_str_radix(h, 16).ok()?)?;
                        let mut buf = [0u8; 4];
                        out.extend_from_slice(r.encode_utf8(&mut buf).as_bytes());
                        i += n;
                    }
                    b'0'..=b'7' => {
                        let o = inner.get(i - 1..i + 2)?;
                        if !o.iter().all(|c| (b'0'..=b'7').contains(c)) {
                            return None;
                        }
                        let v = o.iter().fold(0u32, |v, c| v * 8 + u32::from(c - b'0'));
                        out.push(u8::try_from(v).ok()?);
                        i += 2;
                    }
                    _ => return None,
                }
            }
            c if c < 0x80 => {
                out.push(c);
                i += 1;
            }
            _ => {
                // A rune; a byte that isn't one reads as U+FFFD.
                let rest = &inner[i..];
                let n = utf8_len(rest);
                match std::str::from_utf8(rest.get(..n).unwrap_or(&[])) {
                    Ok(s) if n > 0 => {
                        out.extend_from_slice(s.as_bytes());
                        i += n;
                    }
                    _ => {
                        out.extend_from_slice("\u{fffd}".as_bytes());
                        i += 1;
                    }
                }
            }
        }
    }
}

fn utf8_len(b: &[u8]) -> usize {
    match b.first() {
        Some(c) if *c >= 0xf0 => 4,
        Some(c) if *c >= 0xe0 => 3,
        Some(c) if *c >= 0xc0 => 2,
        _ => 0,
    }
    .min(b.len())
}

/// Go's `idColumns`: the column picked first, then those named like ids.
pub fn id_columns(columns: &[String], picked: &str) -> Vec<usize> {
    let mut out = Vec::new();
    let fold = |s: &str| -> Vec<char> { s.chars().flat_map(char::to_lowercase).collect() };
    for (i, c) in columns.iter().enumerate() {
        if !picked.is_empty() && fold(c) == fold(picked) {
            out.insert(0, i);
            continue;
        }
        let l = c.trim().to_lowercase();
        if l == "id" || l.ends_with("_id") || l.ends_with(" id") || l.ends_with("-id") {
            out.push(i);
        }
    }
    out
}

/// Go's `cell`: a field trimmed, "" past the end.
pub fn cell(row: &[String], i: usize) -> String {
    row.get(i).map(|s| s.trim().to_owned()).unwrap_or_default()
}

/// Go's `scanKeys`: where each row of the result starts, by its value in
/// column `col`, sorted by it.
pub fn scan_keys(path: &Path, col: usize) -> io::Result<Vec<KeyAt>> {
    let b = std::fs::read(path)?;
    let mut r = csv::Reader::new(&b);
    r.lazy_quotes = true;
    let mut out = Vec::new();
    let mut first = true;
    loop {
        let at = i64::try_from(b.len() - r.remaining()).unwrap_or(i64::MAX);
        match r.read() {
            csv::Read::End => break,
            csv::Read::Broken(_) => continue,
            csv::Read::Record(row) => {
                if std::mem::take(&mut first) {
                    continue; // the header
                }
                let key = cell(&row, col);
                if !key.is_empty() {
                    out.push(KeyAt {
                        key: key.into_bytes(),
                        at,
                    });
                }
            }
        }
    }
    out.sort_by(|a, b| a.key.cmp(&b.key));
    Ok(out)
}

/// Go's `rowsAt`: up to 1,000 rows with `key`, read where the keys say.
pub fn rows_at(path: &Path, ks: &[KeyAt], key: &str) -> io::Result<Vec<Vec<String>>> {
    let key = key.as_bytes();
    let mut i = ks.partition_point(|k| k.key.as_slice() < key);
    if ks.get(i).is_none_or(|k| k.key != key) {
        return Ok(Vec::new());
    }
    let mut f = std::fs::File::open(path)?;
    let mut out = Vec::new();
    while let Some(k) = ks.get(i) {
        if k.key != key || out.len() >= 1000 {
            break;
        }
        let at = u64::try_from(k.at)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "negative offset"))?;
        out.push(record_at(&mut f, at)?);
        i += 1;
    }
    Ok(out)
}

/// The record that starts at `at`, read as a fresh Go csv.Reader with
/// LazyQuotes reads it; the end of the file is an error, as in Go.
fn record_at(f: &mut std::fs::File, at: u64) -> io::Result<Vec<String>> {
    f.seek(SeekFrom::Start(at))?;
    let mut buf = Vec::new();
    let mut want = 1usize << 12;
    loop {
        let asked = want - buf.len();
        let got = (&mut *f)
            .take(u64::try_from(asked).unwrap_or(0))
            .read_to_end(&mut buf)?;
        let whole = got < asked;
        let mut r = csv::Reader::new(&buf);
        r.lazy_quotes = true;
        match r.read() {
            csv::Read::Record(row) if whole || r.remaining() > 0 => return Ok(row),
            _ if !whole => want *= 4,
            _ => return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "no record")),
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn unquotes_as_go_does() {
        // strconv.Quote's own escapes, and what Unquote refuses.
        assert_eq!(unquote(br#""a\tb\"c\\""#).unwrap(), b"a\tb\"c\\");
        assert_eq!(
            unquote(br#""\xff\u00e9\U0001F600\101""#).unwrap(),
            b"\xff\xc3\xa9\xf0\x9f\x98\x80A"
        );
        assert_eq!(unquote("\"é\"".as_bytes()).unwrap(), "é".as_bytes());
        assert_eq!(unquote(b"\"\xff\"").unwrap(), "\u{fffd}".as_bytes());
        for bad in [
            &br#""a"b""#[..],
            br#""a"#,
            br#"a""#,
            br#""\'""#,
            br#""\q""#,
            b"\"a\nb\"",
            br#""\400""#,
            br#""\ud800""#,
        ] {
            assert!(unquote(bad).is_none(), "{}", String::from_utf8_lossy(bad));
        }
    }

    #[test]
    fn picks_id_columns_as_go_does() {
        let cols: Vec<String> = ["name", "Customer ID", "id", "shop_id", "Code", "idea"]
            .iter()
            .map(|s| (*s).to_owned())
            .collect();
        assert_eq!(id_columns(&cols, ""), [1, 2, 3]);
        assert_eq!(id_columns(&cols, "code"), [4, 1, 2, 3]);
    }

    #[test]
    fn finds_rows_by_key() {
        let dir = std::env::temp_dir().join(format!("mimir-lookup-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("r.csv");
        std::fs::write(&p, "id,name\n b ,\"two\nlines\"\n\na,one\nb,three\n").unwrap();
        let ks = scan_keys(&p, 0).unwrap();
        let keys: Vec<(&[u8], i64)> = ks.iter().map(|k| (k.key.as_slice(), k.at)).collect();
        assert_eq!(keys, [(&b"a"[..], 24), (&b"b"[..], 8), (&b"b"[..], 31)]);
        assert_eq!(
            rows_at(&p, &ks, "b").unwrap(),
            [
                vec![" b ".to_owned(), "two\nlines".to_owned()],
                vec!["b".to_owned(), "three".to_owned()]
            ]
        );
        assert!(rows_at(&p, &ks, "c").unwrap().is_empty());
        std::fs::write(dir.join("r.keys"), "24\t\"a\"\nbad line\n8\t\"b\"\n").unwrap();
        assert_eq!(read_keys(&dir.join("r.keys")).unwrap().len(), 2);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
