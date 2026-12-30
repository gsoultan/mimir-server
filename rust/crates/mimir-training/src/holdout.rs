// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The rows no model learns from: those a benchmark freezes, and those a run
//! keeps aside for scoring.

use std::collections::HashSet;

use mimir_arch::Architecture;
use mimir_data::csv;
use mimir_data::gorand::{Pcg, Rand};
use mimir_data::keys::{Key, Keys};
use mimir_data::table::Table;

use crate::error::{Error, Result};
use crate::examples::{fnv1a, Inputs};
use crate::load::{from_table, Source};
use crate::memory::{keep, rows_without};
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
    let mut rows = Rows::of(table)?;
    let mut all = 0_usize;
    while rows.read()?.is_some() {
        all += 1;
    }
    let n = ((all as f64 * share) as usize).min(most);
    if n < 1 {
        return Err(Error::table("too few rows to keep any aside"));
    }
    if all.saturating_sub(n) < 2 {
        return Err(Error::Table(format!(
            "keeping {n} rows aside leaves too few to learn from"
        )));
    }
    let mut picked = Rand::new(Pcg::new(seed, seed ^ 0x9e37_79b9_7f4a_7c15)).perm(all);
    picked.truncate(n);
    picked.sort_unstable();
    let picked: HashSet<usize> = picked.into_iter().collect();
    let mut place = 0;
    let (out, _) = kept(table, |_| {
        place += 1;
        picked.contains(&(place - 1))
    })?;
    Ok((out, n))
}

/// A table with every row that is also in one of frozen (CSVs with a
/// header) left out, and how many that is, so a model never learns from
/// the examples it will be tested on.
pub fn without(table: Vec<u8>, frozen: &[Vec<u8>]) -> Result<(Vec<u8>, usize)> {
    let mut keys = Keys::default();
    let mut held: HashSet<Key> = HashSet::new();
    for f in frozen {
        let mut rows = Rows::of(f)?;
        while let Some(row) = rows.read()? {
            held.insert(keys.of(trimmed(row)));
        }
    }
    if held.is_empty() {
        return Ok((table, 0));
    }
    kept(&table, |row| !held.contains(&keys.of(trimmed(row))))
}

/// A row's cells, trimmed as reading the table trims them.
fn trimmed(row: &[String]) -> impl Iterator<Item = &str> {
    row.iter().map(|c| c.trim())
}

/// A CSV read a row at a time: all its cells at once can take many times the
/// memory of the file.
pub(crate) struct Rows<'a> {
    /// The names of its columns, trimmed.
    pub header: Vec<String>,
    from: csv::Reader<'a>,
    row: csv::Record,
}

impl<'a> Rows<'a> {
    pub fn of(b: &'a [u8]) -> Result<Rows<'a>> {
        let mut from = csv::Reader::new(b);
        from.trim_leading_space = true;
        let header = match from.read() {
            csv::Read::Record(h) => h
                .iter()
                .map(|h| h.strip_prefix('\u{feff}').unwrap_or(h).trim().to_owned())
                .collect(),
            csv::Read::End => return Err(Error::table("the table is empty")),
            csv::Read::Broken(e) => return Err(Error::Table(e.to_string())),
        };
        Ok(Rows {
            header,
            from,
            row: csv::Record::default(),
        })
    }

    /// The next row, its cells as they are; None after the last.
    pub fn read(&mut self) -> Result<Option<&[String]>> {
        match self.from.read_into(&mut self.row) {
            csv::Step::Record => Ok(Some(self.row.fields())),
            csv::Step::Broken(e) => Err(Error::Table(e.to_string())),
            csv::Step::End => Ok(None),
        }
    }
}

/// A CSV with only the rows `keep` says yes to, asked of each in order, and
/// how many it leaves out.
fn kept(table: &[u8], mut keep: impl FnMut(&[String]) -> bool) -> Result<(Vec<u8>, usize)> {
    let mut rows = Rows::of(table)?;
    let mut out = String::new();
    csv::write_record(&mut out, &rows.header);
    let mut left = 0;
    while let Some(row) = rows.read()? {
        if keep(row) {
            csv::write_record(&mut out, row);
        } else {
            left += 1;
        }
    }
    Ok((out.into_bytes(), left))
}

/// Which rows of a table a run with settings s kept aside for scoring, as
/// places among the rows that have an answer, in the file's order: the
/// same rows the run scored the model on, as a run splits them the same
/// way every time. With them, the date column whose latest rows were held
/// out, or nothing when they were picked at random. None when nothing was
/// held out. Only a plain table can be split again this way.
///
/// left is how many rows the run left out to fit its memory, as its report
/// says. The table may have been too large for this machine, so no more than
/// one row's numbers are held.
pub fn held_out_rows(
    src: &Source,
    a: &Architecture,
    s: &Settings,
    left: usize,
) -> Result<Option<(Vec<usize>, String)>> {
    if src.kind != DatasetKind::Table {
        return Err(Error::table(""));
    }
    let mut t = src.table_of_numbers()?;
    let learned = rows_without(&t, left);
    let inputs = Inputs::Rows {
        x: match &learned {
            Some(rows) => stand_ins(&t, &src.file, rows.iter().copied()),
            None => stand_ins(&t, &src.file, 0..t.rows),
        },
        width: STAND_IN,
    };
    if let Some(rows) = &learned {
        keep(&mut t, rows);
    }
    let l = from_table(&mut t, a, s, SPLIT_SEED, inputs)?;
    let Some(test) = l.test else {
        return Ok(None);
    };
    let mut rows = test.rows().to_vec();
    if let Some(learned) = learned {
        // These are places among the rows the run learned from.
        rows = rows
            .iter()
            .filter_map(|&i| learned.get(i).copied())
            .collect();
    }
    rows.sort_unstable();
    Ok(Some((rows, l.held_out_by)))
}

/// How many numbers [`stand_ins`] gives for a row.
const STAND_IN: usize = 3;

/// A few numbers in place of each row's own, the same for the same row alone.
/// Splitting the rows asks nothing else of them: exact copies of one it learns
/// from aren't scored on.
fn stand_ins(t: &Table, b: &[u8], rows: impl Iterator<Item = usize>) -> Vec<f32> {
    let mut x = Vec::new();
    t.each_numbers(b, rows, |row| {
        let key = fnv1a(row.iter().flat_map(|v| v.to_bits().to_le_bytes()));
        // Whole numbers this short are exact as an f32.
        let parts: [u64; STAND_IN] = [key >> 42, key >> 21 & 0x1f_ffff, key & 0x1f_ffff];
        x.extend(parts.map(|part| part as f32));
    });
    x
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
    use mimir_arch::Unwatched;

    use crate::load::load;
    use crate::memory::need_memory;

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
        let (rows, by) = held_out_rows(&src, a, &s, 0).unwrap().unwrap();
        assert_eq!((rows.len(), by.as_str()), (10, ""));
        assert!(rows.is_sorted());
        let none = Settings { hold_out: 0.0, ..s };
        assert_eq!(held_out_rows(&src, a, &none, 0).unwrap(), None);
    }

    /// Rows of a table with copies among them, as a run keeps them aside: from
    /// all of it, or from those that fit its memory.
    #[test]
    fn a_runs_own_rows_are_found_in_the_file() {
        // One row in ten is a copy of the one before it.
        let rows: String = (0..2000)
            .map(|i| i - usize::from(i % 10 == 1))
            .map(|i| format!("{},{},{}\n", i % 89, i % 97, i % 3))
            .collect();
        let src = Source {
            file: format!("a,b,y\n{rows}").into_bytes(),
            ..Source::default()
        };
        for (name, budget) in [
            ("table-boost", 0),
            ("table-boost", 500),
            ("number-boost", 700),
        ] {
            let a = mimir_arch::lookup(name).unwrap();
            let s = Settings {
                hold_out: 0.2,
                batch_size: 8,
                budget: if budget > 0 {
                    need_memory(a, budget, 2)
                } else {
                    0
                },
                ..Settings::default()
            };
            let l = load(&src, a, &s, SPLIT_SEED, &Unwatched).unwrap();
            assert_eq!(l.left > 0, budget > 0);
            // Whoever asks later doesn't know what the run could use.
            let later = Settings {
                budget: 0,
                ..s.clone()
            };
            let (found, _) = held_out_rows(&src, a, &later, l.left).unwrap().unwrap();
            let test = l.test.unwrap();
            let most = (2000 - l.left) / 5;
            assert!(
                found.len() < most,
                "{} of {most}: copies aren't scored",
                found.len()
            );
            assert!(found.is_sorted() && found.len() == test.len());

            // The same rows, by what is in them.
            let t = src.table().unwrap();
            let x = t.numbers(&src.file, found.iter().copied());
            let mut found: Vec<Vec<u32>> = x
                .chunks(2)
                .zip(&found)
                .map(|(x, &i)| [x[0], x[1], t.y[i] as f32].map(f32::to_bits).to_vec())
                .collect();
            let mut scored: Vec<Vec<u32>> = test
                .rows()
                .iter()
                .map(|&i| {
                    let mut row = Vec::new();
                    test.write(i, &mut row);
                    row.push(test.number(i));
                    row.iter().map(|v| v.to_bits()).collect()
                })
                .collect();
            found.sort_unstable();
            scored.sort_unstable();
            assert_eq!(found, scored);
        }
    }
}
