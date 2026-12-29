// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The rows no model learns from: those a benchmark freezes, and those a
//! run keeps aside for scoring (Go's holdout.go, heldout.go and
//! randomrow.go).

use std::collections::HashSet;

use mimir_arch::{Architecture, Unwatched};
use mimir_data::csv;
use mimir_data::gorand::{Pcg, Rand};

use crate::error::{Error, Result};
use crate::load::{load, Source};
use crate::settings::{DatasetKind, Settings};

/// The most rows a benchmark keeps, so scoring a model on one stays quick.
pub const MAX_BENCHMARK_ROWS: usize = 10_000;

/// The seed every run splits its examples with, so the rows it kept aside
/// can be found again.
pub const SPLIT_SEED: u64 = 42;

/// Picks share of a table's rows (over 0 and under 1), at most `most`, the
/// same ones for the same seed, and gives them as a CSV with the header,
/// with how many there are.
pub fn freeze(table: &[u8], share: f64, seed: u64, most: usize) -> Result<(Vec<u8>, usize)> {
    let (header, rows) = records(table)?;
    let n = ((rows.len() as f64 * share) as usize).min(most);
    if n < 1 {
        return Err(Error::table("too few rows to keep any aside"));
    }
    if rows.len().saturating_sub(n) < 2 {
        return Err(Error::Table(format!(
            "keeping {n} rows aside leaves too few to learn from"
        )));
    }
    let mut picked = Rand::new(Pcg::new(seed, seed ^ 0x9e37_79b9_7f4a_7c15)).perm(rows.len());
    picked.truncate(n);
    picked.sort_unstable();
    let picked = picked.into_iter().filter_map(|i| rows.get(i));
    Ok((write(&header, picked), n))
}

/// A table with every row that is also in one of frozen (CSVs with a
/// header) left out, and how many that is, so a model never learns from
/// the examples it will be tested on.
pub fn without(table: Vec<u8>, frozen: &[Vec<u8>]) -> Result<(Vec<u8>, usize)> {
    let mut held: HashSet<String> = HashSet::new();
    for f in frozen {
        let (_, rows) = records(f)?;
        held.extend(rows.iter().map(|r| key(r)));
    }
    if held.is_empty() {
        return Ok((table, 0));
    }
    let (header, rows) = records(&table)?;
    let kept: Vec<&Vec<String>> = rows.iter().filter(|r| !held.contains(&key(r))).collect();
    let out = rows.len() - kept.len();
    Ok((write(&header, kept), out))
}

/// A row as one text; cells are trimmed, as reading the table trims them.
fn key(row: &[String]) -> String {
    let cells: Vec<&str> = row.iter().map(|c| c.trim()).collect();
    cells.join("\x1f")
}

/// A CSV's header and rows, and its rows alone.
pub(crate) type Records = (Vec<String>, Vec<Vec<String>>);

/// Every record of a CSV, its header trimmed.
pub(crate) fn records(b: &[u8]) -> Result<Records> {
    let mut r = csv::Reader::new(b);
    r.trim_leading_space = true;
    let bad = |e: csv::ParseError| Error::Table(e.to_string());
    let header = match r.read() {
        csv::Read::Record(h) => h
            .iter()
            .map(|h| h.strip_prefix('\u{feff}').unwrap_or(h).trim().to_owned())
            .collect(),
        csv::Read::End => return Err(Error::table("the table is empty")),
        csv::Read::Broken(e) => return Err(bad(e)),
    };
    Ok((header, r.read_all().map_err(bad)?))
}

/// A header and rows as a CSV.
pub(crate) fn write<'a>(
    header: &[String],
    rows: impl IntoIterator<Item = &'a Vec<String>>,
) -> Vec<u8> {
    let mut out = String::new();
    csv::write_record(&mut out, header);
    for row in rows {
        csv::write_record(&mut out, row);
    }
    out.into_bytes()
}

/// Which rows of a table a run with settings s kept aside for scoring, as
/// places among the rows that have an answer, in the file's order: the
/// same rows the run scored the model on, as a run splits them the same
/// way every time. With them, the date column whose latest rows were held
/// out, or nothing when they were picked at random. None when nothing was
/// held out. Only a plain table can be split again this way.
pub fn held_out_rows(
    src: &Source,
    a: &Architecture,
    s: &Settings,
) -> Result<Option<(Vec<usize>, String)>> {
    if src.kind != DatasetKind::Table {
        return Err(Error::table(""));
    }
    let l = load(src, a, s, SPLIT_SEED, &Unwatched)?;
    Ok(l.test.map(|test| {
        let mut rows = test.rows().to_vec();
        rows.sort_unstable();
        (rows, l.held_out_by)
    }))
}

/// Picks one row of a CSV table at random, in one pass over it, and gives
/// it with the table's header. A row whose target cell is empty is left
/// out, as teaching leaves it out; an empty target keeps every row.
/// pick(n) gives a whole number from 0 up to n. None when no row is left.
pub fn random_row(
    b: &[u8],
    target: &str,
    mut pick: impl FnMut(usize) -> usize,
) -> (Vec<String>, Option<Vec<String>>) {
    let mut r = csv::Reader::new(b);
    r.trim_leading_space = true;
    let trim = |rec: &[String]| -> Vec<String> { rec.iter().map(|v| v.trim().into()).collect() };
    let mut header: Option<Vec<String>> = None;
    let mut target_at = None;
    let (mut row, mut seen) = (None, 0);
    loop {
        let rec = match r.read() {
            csv::Read::Record(rec) => rec,
            csv::Read::End => break,
            csv::Read::Broken(_) => continue,
        };
        if header.is_none() {
            let h = trim(&rec);
            target_at = h.iter().position(|c| c == target);
            header = Some(h);
            continue;
        }
        let blank = |c: &String| c.chars().all(|c| c == ' ' || c == '\t');
        if target_at.is_some_and(|at| rec.get(at).is_none_or(blank)) {
            continue;
        }
        // The nth row kept replaces the pick with a chance of 1 in n, so
        // each row ends up picked as often.
        seen += 1;
        if pick(seen) == 0 {
            row = Some(trim(&rec));
        }
    }
    (header.unwrap_or_default(), row)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn table(n: usize) -> Vec<u8> {
        let rows: String = (0..n).map(|i| format!("{i},{}\n", i * 2)).collect();
        format!("x,y\n{rows}").into_bytes()
    }

    fn lines(b: &[u8]) -> usize {
        b.iter().filter(|&&c| c == b'\n').count() - 1
    }

    #[test]
    fn frozen_rows_are_left_out_once() {
        let (frozen, n) = freeze(&table(100), 0.2, 7, MAX_BENCHMARK_ROWS).unwrap();
        assert_eq!((n, lines(&frozen)), (20, 20));
        let again = freeze(&table(100), 0.2, 7, MAX_BENCHMARK_ROWS).unwrap().0;
        let other = freeze(&table(100), 0.2, 8, MAX_BENCHMARK_ROWS).unwrap().0;
        assert_eq!(again, frozen);
        assert_ne!(other, frozen);

        let (left, out) = without(table(100), std::slice::from_ref(&frozen)).unwrap();
        assert_eq!((out, lines(&left)), (20, 80));
        assert_eq!(without(left, &[frozen]).unwrap().1, 0);

        assert_eq!(freeze(&table(100), 0.5, 7, 10).unwrap().1, 10);
        assert_eq!(without(table(10), &[]).unwrap(), (table(10), 0));
        let few = |n, share| freeze(&table(n), share, 7, 100).unwrap_err().to_string();
        assert_eq!(
            few(4, 0.2),
            "training: bad table: too few rows to keep any aside"
        );
        assert_eq!(
            few(2, 0.5),
            "training: bad table: keeping 1 rows aside leaves too few to learn from"
        );
    }

    #[test]
    fn spaces_dont_hide_a_row_and_order_stays() {
        let (left, out) = without(
            b"x,y\n1,2\n3,4\n5,6\n".to_vec(),
            &[b"x,y\n 3 , 4 \n".to_vec()],
        )
        .unwrap();
        assert_eq!((left.as_slice(), out), (&b"x,y\n1,2\n5,6\n"[..], 1));
    }

    #[test]
    fn a_random_row_has_an_answer() {
        let b = b"age,city,bought\n30,Jakarta,yes\n41,Bandung,\n25,Surabaya,no\n";
        let (header, row) = random_row(b, "bought", |_| 0);
        assert_eq!(header, ["age", "city", "bought"]);
        assert_eq!(row.unwrap(), ["25", "Surabaya", "no"]);
        assert_eq!(random_row(b, "bought", |n| n).1, None);
        let mut r = Rand::new(Pcg::new(1, 2));
        let got: HashSet<String> = (0..200)
            .map(|_| random_row(b, "bought", |n| r.int_n(n)).1.unwrap()[1].clone())
            .collect();
        assert_eq!(got.len(), 2);
        assert!(got.contains("Jakarta") && got.contains("Surabaya"));
        assert_eq!(random_row(b"a,b\n", "", |_| 0).1, None);
    }

    #[test]
    fn the_rows_a_run_scores_on_can_be_found_again() {
        let src = Source {
            file: table(50),
            ..Source::default()
        };
        let a = mimir_arch::lookup("number-boost").unwrap();
        let s = Settings {
            hold_out: 0.2,
            batch_size: 8,
            ..Settings::default()
        };
        let (rows, by) = held_out_rows(&src, a, &s).unwrap().unwrap();
        assert_eq!((rows.len(), by.as_str()), (10, ""));
        assert!(rows.is_sorted());
        let none = Settings { hold_out: 0.0, ..s };
        assert_eq!(held_out_rows(&src, a, &none).unwrap(), None);
    }
}
