// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Freezing a benchmark's rows from a table: Go's `training.Freeze`, with
//! the same random rows picked (Go's math/rand/v2 PCG and `Perm`, seeded
//! with FNV-1a of the dataset's id and the benchmark's name) and written
//! as Go's encoding/csv writes them.

use crate::csv;

/// Go's `training.MaxBenchmarkRows`.
pub const MAX_ROWS: usize = 10000;

/// Why rows couldn't be frozen.
#[derive(Debug, PartialEq)]
pub enum Refused {
    /// A message for people, as Go words it after "training: bad table: ".
    Bad(String),
    /// The table has bytes that aren't UTF-8, which Go keeps as they are:
    /// the Go server answers.
    Unread,
}

/// Go's `hash/fnv` New64a over s.
pub fn fnv64a(s: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in s.bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

/// Go's math/rand/v2 `PCG`.
pub struct Pcg {
    hi: u64,
    lo: u64,
}

impl Pcg {
    pub fn new(seed1: u64, seed2: u64) -> Pcg {
        Pcg {
            hi: seed1,
            lo: seed2,
        }
    }

    fn next(&mut self) -> (u64, u64) {
        const MUL_HI: u64 = 2549297995355413924;
        const MUL_LO: u64 = 4865540595714422341;
        const INC_HI: u64 = 6364136223846793005;
        const INC_LO: u64 = 1442695040888963407;
        let wide = u128::from(self.lo) * u128::from(MUL_LO);
        #[allow(clippy::cast_possible_truncation)]
        let (mut hi, lo) = ((wide >> 64) as u64, wide as u64);
        hi = hi
            .wrapping_add(self.hi.wrapping_mul(MUL_LO))
            .wrapping_add(self.lo.wrapping_mul(MUL_HI));
        let (lo, c) = lo.overflowing_add(INC_LO);
        let hi = hi.wrapping_add(INC_HI).wrapping_add(u64::from(c));
        self.lo = lo;
        self.hi = hi;
        (hi, lo)
    }

    pub fn uint64(&mut self) -> u64 {
        const CHEAP_MUL: u64 = 0xda94_2042_e4dd_58b5;
        let (mut hi, lo) = self.next();
        hi ^= hi >> 32;
        hi = hi.wrapping_mul(CHEAP_MUL);
        hi ^= hi >> 48;
        hi.wrapping_mul(lo | 1)
    }

    /// Go's `Rand.uint64n` on a 64-bit machine.
    fn uint64n(&mut self, n: u64) -> u64 {
        if n & n.wrapping_sub(1) == 0 {
            return self.uint64() & n.wrapping_sub(1);
        }
        let mul = |x: u64| {
            let w = u128::from(x) * u128::from(n);
            #[allow(clippy::cast_possible_truncation)]
            ((w >> 64) as u64, w as u64)
        };
        let (mut hi, mut lo) = mul(self.uint64());
        if lo < n {
            let thresh = n.wrapping_neg() % n;
            while lo < thresh {
                (hi, lo) = mul(self.uint64());
            }
        }
        hi
    }

    /// Go's `Rand.Perm`.
    pub fn perm(&mut self, n: usize) -> Vec<usize> {
        let mut p: Vec<usize> = (0..n).collect();
        let mut i = n;
        while i > 1 {
            i -= 1;
            let j = usize::try_from(self.uint64n(i as u64 + 1)).unwrap_or(0);
            p.swap(i, j);
        }
        p
    }
}

/// Go's `readRecords`: the header, trimmed, and the rows. A broken record
/// is refused with encoding/csv's words for it.
pub fn read_records(b: &[u8]) -> Result<(Vec<String>, Vec<Vec<String>>), Refused> {
    if std::str::from_utf8(b).is_err() {
        return Err(Refused::Unread);
    }
    let mut r = csv::Reader::new(b);
    r.trim_leading_space = true;
    let header = match r.read() {
        csv::Read::End => return Err(Refused::Bad("the table is empty".to_owned())),
        csv::Read::Broken(e) => return Err(Refused::Bad(e.to_string())),
        csv::Read::Record(h) => h
            .into_iter()
            .map(|c| c.strip_prefix('\u{feff}').unwrap_or(&c).trim().to_owned())
            .collect(),
    };
    let mut rows = Vec::new();
    loop {
        match r.read() {
            csv::Read::End => return Ok((header, rows)),
            csv::Read::Broken(e) => return Err(Refused::Bad(e.to_string())),
            csv::Read::Record(row) => rows.push(row),
        }
    }
}

/// Go's `training.Freeze`: share of a table's rows, at most `max`, picked
/// at random from `seed`, in the table's order, and how many.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss
)]
pub fn freeze(
    table: &[u8],
    share: f64,
    seed: u64,
    max: usize,
) -> Result<(Vec<u8>, usize), Refused> {
    let (header, rows) = read_records(table)?;
    let n = ((rows.len() as f64 * share) as usize).min(max);
    if n < 1 {
        return Err(Refused::Bad("too few rows to keep any aside".to_owned()));
    }
    if rows.len().saturating_sub(n) < 2 {
        return Err(Refused::Bad(format!(
            "keeping {n} rows aside leaves too few to learn from"
        )));
    }
    let mut r = Pcg::new(seed, seed ^ 0x9e37_79b9_7f4a_7c15);
    let mut pick: Vec<usize> = r.perm(rows.len()).into_iter().take(n).collect();
    pick.sort_unstable();
    let mut out = Vec::new();
    write_record(&mut out, &header);
    for i in pick {
        if let Some(row) = rows.get(i) {
            write_record(&mut out, row);
        }
    }
    Ok((out, n))
}

/// Go's `csv.Writer.fieldNeedsQuotes`, with a comma.
fn needs_quotes(field: &str) -> bool {
    if field.is_empty() {
        return false;
    }
    if field == "\\." {
        return true;
    }
    if field
        .bytes()
        .any(|c| matches!(c, b'\n' | b'\r' | b'"' | b','))
    {
        return true;
    }
    field.chars().next().is_some_and(char::is_whitespace)
}

/// One record as Go's `csv.Writer.Write` writes it, ending in \n.
pub fn write_record(out: &mut Vec<u8>, record: &[String]) {
    for (n, field) in record.iter().enumerate() {
        if n > 0 {
            out.push(b',');
        }
        if !needs_quotes(field) {
            out.extend_from_slice(field.as_bytes());
            continue;
        }
        out.push(b'"');
        for &c in field.as_bytes() {
            if c == b'"' {
                out.extend_from_slice(b"\"\"");
            } else {
                out.push(c);
            }
        }
        out.push(b'"');
    }
    out.push(b'\n');
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn hashes_as_go_does() {
        // fnv.New64a over "" and "a", from Go.
        assert_eq!(fnv64a(""), 0xcbf29ce484222325);
        assert_eq!(fnv64a("a"), 0xaf63dc4c8601ec8c);
    }

    #[test]
    fn draws_as_go_does() {
        // rand.New(rand.NewPCG(42, 42^0x9e3779b97f4a7c15)): two Uint64
        // and a Perm(10), from Go 1.27.
        let mut r = Pcg::new(42, 42 ^ 0x9e37_79b9_7f4a_7c15);
        assert_eq!(r.uint64(), 8375123303004223536);
        assert_eq!(r.uint64(), 17942726603278046784);
        assert_eq!(r.perm(10), vec![4, 0, 8, 9, 5, 1, 6, 2, 3, 7]);
    }

    #[test]
    fn freezes_as_go_does() {
        // training.Freeze on the same table and seed, from Go 1.27.
        let seed = fnv64a("0190abcd-ef01-7000-8000-000000000001holdout");
        assert_eq!(seed, 9233686531845847594);
        let mut table = String::from(" id , name ,note\n");
        for i in 0..23 {
            table.push_str(&format!("{i},n{i},\"a, \"\"b\"\" {i}\"\n"));
        }
        let Ok((out, n)) = freeze(table.as_bytes(), 0.2, seed, MAX_ROWS) else {
            panic!("refused");
        };
        assert_eq!(n, 4);
        assert_eq!(
            String::from_utf8_lossy(&out),
            "id,name,note\n2,n2,\"a, \"\"b\"\" 2\"\n17,n17,\"a, \"\"b\"\" 17\"\n\
             20,n20,\"a, \"\"b\"\" 20\"\n22,n22,\"a, \"\"b\"\" 22\"\n"
        );
    }

    #[test]
    fn writes_as_go_does() {
        let mut out = Vec::new();
        let rec = |v: &[&str]| v.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        write_record(
            &mut out,
            &rec(&["a", "", " b", "c,d", "e\"f", "\\.", "g\nh"]),
        );
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "a,,\" b\",\"c,d\",\"e\"\"f\",\"\\.\",\"g\nh\"\n"
        );
    }

    #[test]
    fn refuses_as_go_does() {
        assert_eq!(
            freeze(b"", 0.2, 1, MAX_ROWS),
            Err(Refused::Bad("the table is empty".into()))
        );
        assert_eq!(
            freeze(b"a\n1\n2\n", 0.2, 1, MAX_ROWS),
            Err(Refused::Bad("too few rows to keep any aside".into()))
        );
        assert_eq!(
            freeze(b"a\n1\n2\n", 0.5, 1, MAX_ROWS),
            Err(Refused::Bad(
                "keeping 1 rows aside leaves too few to learn from".into()
            ))
        );
        // encoding/csv's words, from Go 1.27.
        assert_eq!(
            freeze(b"a\n\"x\"y\n1\n2\n3\n", 0.2, 1, MAX_ROWS),
            Err(Refused::Bad(
                "parse error on line 2, column 3: extraneous or missing \" in quoted-field".into()
            ))
        );
        assert_eq!(
            freeze(b"a,b\n1,x\"y\n", 0.2, 1, MAX_ROWS),
            Err(Refused::Bad(
                "parse error on line 2, column 4: bare \" in non-quoted-field".into()
            ))
        );
        assert_eq!(freeze(b"a\n\xff\n", 0.2, 1, MAX_ROWS), Err(Refused::Unread));
    }
}
