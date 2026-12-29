// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The first records of a result file, read as Go reads them through a
//! `csv.Reader`, without reading the whole of a large file.

use std::io::Read as _;
use std::path::Path;

use crate::csv;

/// How to read the records.
#[derive(Clone, Copy)]
pub struct Opts {
    /// Go's `LazyQuotes`.
    pub lazy: bool,
    /// Go's `csvRows`: a broken record is skipped; otherwise it ends the
    /// reading, as a loop that stops at the first error does.
    pub skip_broken: bool,
}

/// The header and up to n records after it; None when the file can't be
/// opened or has no header.
pub fn head(path: &Path, n: usize, o: Opts) -> Option<(Vec<String>, Vec<Vec<String>>)> {
    let mut f = std::fs::File::open(path).ok()?;
    let mut buf: Vec<u8> = Vec::new();
    let mut want = 1 << 16;
    loop {
        let asked = want - buf.len();
        let got = (&mut f)
            .take(u64::try_from(asked).unwrap_or(0))
            .read_to_end(&mut buf)
            .ok()?;
        let whole = got < asked;
        if let Some(out) = records(&buf, n, o, whole) {
            return out;
        }
        if whole {
            return None;
        }
        want *= 4;
    }
}

/// Reads buf; None when it may need more of the file to be sure.
#[allow(clippy::type_complexity)]
fn records(
    buf: &[u8],
    n: usize,
    o: Opts,
    whole: bool,
) -> Option<Option<(Vec<String>, Vec<Vec<String>>)>> {
    let mut r = csv::Reader::new(buf);
    r.lazy_quotes = o.lazy;
    let header = match r.read() {
        csv::Read::Record(h) if whole || r.remaining() > 0 => h,
        _ if !whole => return None,
        _ => return Some(None),
    };
    let mut rows = Vec::new();
    while rows.len() < n {
        match r.read() {
            csv::Read::Record(row) if whole || r.remaining() > 0 => rows.push(row),
            csv::Read::Broken(_) if o.skip_broken && (whole || r.remaining() > 0) => continue,
            _ if !whole => return None,
            _ => break,
        }
    }
    Some(Some((header, rows)))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_head_of_a_big_file() {
        let dir = std::env::temp_dir().join(format!("mimir-head-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("big.csv");
        let mut b = b"a,b\n".to_vec();
        for i in 0..100_000 {
            b.extend(format!("{i},\"x\ny\"\n").as_bytes());
        }
        std::fs::write(&p, &b).unwrap();
        let o = Opts {
            lazy: true,
            skip_broken: true,
        };
        let (h, rows) = head(&p, 3, o).unwrap();
        assert_eq!(h, ["a", "b"]);
        assert_eq!(rows, [["0", "x\ny"], ["1", "x\ny"], ["2", "x\ny"]]);
        std::fs::write(&p, b"a\n1\n\"bad\"x\n3").unwrap();
        let strict = Opts {
            lazy: false,
            skip_broken: false,
        };
        assert_eq!(head(&p, 9, strict).unwrap().1, [["1"]]);
        let skip = Opts {
            lazy: false,
            skip_broken: true,
        };
        assert_eq!(head(&p, 9, skip).unwrap().1, [["1"], ["3"]]);
        assert!(head(&dir.join("none.csv"), 1, o).is_none());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
