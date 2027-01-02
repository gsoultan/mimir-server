// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The rows no model learns from: those a benchmark freezes, and those a run
//! keeps aside for scoring.

use std::collections::HashSet;

use mimir_arch::registry::{input, target};
use mimir_arch::{Architecture, How, Learner};
use mimir_data::csv;
use mimir_data::gorand::{Pcg, Rand};
use mimir_data::keys::{Key, Keys};
use mimir_data::schema::{features, Column, ID};
use mimir_data::table::{names_a_time, Table};

use crate::error::{Error, Result};
use crate::examples::{fnv1a, Inputs};
use crate::load::{from_table, Source};
use crate::memory::{keep, narrow, rows_without};
use crate::report::Report;
use crate::settings::{DatasetKind, Settings};
use crate::tickets;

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
/// header) left out, and how many that is, as runs up to version 0.7.1 did
/// it: cell by cell, in the order of the columns. Later ones look closer (see
/// [`crate::frozen::without_tests`]); this finds out what an earlier one read.
/// None when there are no such rows to look for.
pub fn without(table: &[u8], frozen: &[Vec<u8>]) -> Result<Option<(Vec<u8>, usize)>> {
    let mut keys = Keys::default();
    let mut held: HashSet<Key> = HashSet::new();
    for f in frozen {
        let mut rows = Rows::of(f)?;
        while let Some(row) = rows.read()? {
            held.insert(keys.of(trimmed(row)));
        }
    }
    if held.is_empty() {
        return Ok(None);
    }
    kept(table, |row| !held.contains(&keys.of(trimmed(row)))).map(Some)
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

/// Whether the models of a kind have used every row in the end. So have those
/// of the kinds that read a table's cells themselves: they part the rows in a
/// way of their own, to score or to know when to stop, and then most learn from
/// all of them.
pub fn uses_every_row(a: &Architecture) -> bool {
    Learner::of(&a.name).is_some_and(|l| matches!(l.how, How::Cells(_)))
}

/// Whether a run of this kind can keep rows with the same value in a column on
/// one side (`Settings::keep_together`): one that reads a table's rows, learns
/// to answer each, and parts them the usual way.
pub fn keeps_together(a: &Architecture) -> bool {
    let rows = [input::TABLE, input::PHOTO_TABLE].contains(&a.input.as_str());
    rows && a.trainable && a.target == target::ANSWER && !uses_every_row(a)
}

/// Which rows of a table a run kept aside for scoring, as places among the
/// rows that have an answer, in the file's order: the same rows the run scored
/// the model on, as a run splits them the same way every time. With them, the
/// date column whose latest rows were held out, or nothing when they were
/// picked at random. None when nothing was held out. Only a plain table can be
/// split again this way.
///
/// The run had settings s, made is its report, and columns are those of the
/// model it made. The rows its dataset's benchmarks had are taken out of src
/// first, as the run did it (see [`crate::leave_benchmarks_out`]). A model that
/// learned from every row in the end learned from these too (see
/// [`Report::knows_all`]).
///
/// The table may have other rows and columns now than the run read; renewed
/// says it was read again since. What the model never learned from can still be
/// told:
///
/// - Of rows picked by their tickets, a row that was there then is found again,
///   as a ticket has nothing to do with the other rows, and one added since is
///   new to the model. Those the model learned from have a higher ticket than
///   the last one kept aside, so they stay out also when the split now would
///   take one of them. A row changed since counts as new, though the model
///   learned from what it was.
/// - Where the latest are kept aside, rows added since are later still. Only
///   older ones that were added, or later ones that went, would bring some it
///   learned from among the latest: how far back they went isn't noted.
/// - A run from before there were tickets picked places among as many rows as
///   there were. With other rows these places say nothing, so that is an error.
///
/// A row is told by the columns the model reads, so any others are passed over.
/// Without one of those it can't be told anymore, which is an error too. So it
/// is when nobody knows whether the run went by dates (see `latest_by`).
///
/// The table may have been too large for this machine, so no more than one
/// row's numbers are held.
pub fn held_out_rows(
    src: &Source,
    a: &Architecture,
    s: &Settings,
    made: &Report,
    columns: &[Column],
    renewed: bool,
) -> Result<Option<(Vec<usize>, String)>> {
    if src.kind != DatasetKind::Table {
        return Err(Error::table(""));
    }
    if made.on_training {
        return Ok(None);
    }
    let s = &Settings {
        by_count: made.last_ticket == 0,
        ..s.clone()
    };
    let mut t = src.table_of_numbers()?;
    let added = read_by(&mut t, columns).ok_or_else(untold)?;
    let by = latest_by(made, &t.date_column).ok_or_else(untold)?;
    if by.is_empty() {
        go_by_no_date(&mut t);
    } else if by != t.date_column {
        return Err(untold());
    }
    let all = t.rows;
    let s = &Settings {
        keep_together: made.kept_together.clone(),
        ..s.clone()
    };
    let mut tickets = tickets::of_table(&t, &src.file, s, SPLIT_SEED).map_err(|_| untold())?;
    let learned = rows_without(&t, made.left);
    let inputs = Inputs::Rows {
        x: match &learned {
            Some(rows) => stand_ins(&t, &src.file, rows.iter().copied()),
            None => stand_ins(&t, &src.file, 0..t.rows),
        },
        width: STAND_IN,
    };
    if let Some(rows) = &learned {
        keep(&mut t, rows);
        narrow(&mut tickets, rows);
    }
    let l = from_table(&mut t, a, s, SPLIT_SEED, inputs, &tickets)?;
    let Some(test) = l.test else {
        return Ok(None);
    };
    let mut rows = test.rows().to_vec();
    if !s.by_count {
        let kept = |&i: &usize| tickets.get(i).is_some_and(|&t| t <= made.last_ticket);
        rows.retain(kept);
    } else if l.held_out_by.is_empty() && (renewed || added || other_rows(made, all)) {
        return Err(untold());
    }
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

/// Why the rows a run kept aside can't be found, as the end of a sentence
/// about its examples.
fn untold() -> Error {
    Error::other(
        "which of them it was scored on can't be told anymore. Teach it again to check it.",
    )
}

/// The date column whose latest rows the run with this report kept aside, ""
/// when it picked them at random. None when nobody knows.
///
/// dated is the column the examples have their dates in now, if any. A run whose
/// report doesn't say went by it when it is named like a time. Up to version
/// 0.7.1 no other column counted, and later the only one with dates did.
pub(crate) fn latest_by<'a>(made: &'a Report, dated: &'a str) -> Option<&'a str> {
    let guess = || (dated.is_empty() || names_a_time(dated)).then_some(dated);
    made.latest_by().or_else(guess)
}

/// Whether the run with this report kept the same rows aside, of those there
/// were, as one that keeps the latest by this date column aside, or those with
/// the lowest tickets when it is "". together is the column whose rows with the
/// same value that one keeps on one side, if any.
pub(crate) fn parts_alike(made: &Report, by: &str, together: &str) -> bool {
    (made.last_ticket > 0) == by.is_empty()
        && made.kept_together == together
        && latest_by(made, by) == Some(by)
}

/// Whether the run with this report can't have read this many rows. One from
/// before these were counted doesn't say.
fn other_rows(made: &Report, rows: usize) -> bool {
    let parts = [made.taught_rows, made.examples, made.copies, made.left];
    let read = parts.into_iter().fold(0, usize::saturating_add);
    made.taught_rows > 0 && read != rows
}

/// Leaves of t what a model with these columns reads, and says whether it has
/// more. None when it lacks one of them.
///
/// A model from before columns had kinds has none. It reads all the numbers.
fn read_by(t: &mut Table, columns: &[Column]) -> Option<bool> {
    if columns.is_empty() {
        return Some(false);
    }
    let gone = |c: &Column| t.columns.iter().all(|now| now.name != c.name);
    if columns.iter().any(|c| c.width() > 0 && gone(c)) {
        return None;
    }
    let mut more = false;
    for now in &mut t.columns {
        let name = std::mem::take(&mut now.name);
        let read = columns.iter().find(|c| c.name == name).cloned();
        more |= read.is_none();
        *now = read.unwrap_or_else(|| Column {
            name,
            // Nothing is read from one of these.
            kind: ID.into(),
            ..Column::default()
        });
    }
    if !columns.iter().any(|c| c.name == t.date_column) {
        go_by_no_date(t);
    }
    t.features = features(&t.columns);
    Some(more)
}

/// Takes the dates away that would say which rows are the latest.
pub(crate) fn go_by_no_date(t: &mut Table) {
    t.when.clear();
    t.date_column.clear();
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

    use crate::load::{load, Loaded};
    use crate::memory::Plan;
    use crate::report::Story;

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

        let (left, out) = without(&table(100), std::slice::from_ref(&frozen))
            .unwrap()
            .unwrap();
        assert_eq!((out, lines(&left)), (20, 80));
        assert_eq!(without(&left, &[frozen]).unwrap().unwrap().1, 0);

        assert_eq!(freeze(&table(100), 0.5, 7, 10).unwrap().1, 10);
        assert_eq!(without(&table(10), &[]).unwrap(), None);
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
        let left = without(b"x,y\n1,2\n3,4\n5,6\n", &[b"x,y\n 3 , 4 \n".to_vec()]);
        let (left, out) = left.unwrap().unwrap();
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
            file: table(50).into(),
            ..Source::default()
        };
        let (a, s) = kind("number-boost");
        let (l, made) = run(&src, a, &s);
        let ask = |s: &Settings, made: &Report| {
            held_out_rows(&src, a, s, made, &l.columns, false).unwrap()
        };
        let (rows, by) = ask(&s, &made).unwrap();
        assert_eq!((rows.len(), by.as_str()), (10, ""));
        assert!(rows.is_sorted());
        let none = Settings { hold_out: 0.0, ..s };
        let (_, made) = run(&src, a, &none);
        assert_eq!(ask(&none, &made), None);

        // So few rows that none were kept aside: more of them don't change that.
        let (a, s) = kind("table-forest");
        let few = Settings {
            hold_out: 0.05,
            ..s
        };
        let (l, made) = run(&numbered(0..19), a, &few);
        let now = held_out_rows(&numbered(0..100), a, &few, &made, &l.columns, true);
        assert_eq!(now.unwrap(), None);
    }

    /// A kind of model, and the settings of a run that keeps a fifth aside.
    fn kind(name: &str) -> (&'static Architecture, Settings) {
        let s = Settings {
            hold_out: 0.2,
            batch_size: 8,
            ..Settings::default()
        };
        (mimir_arch::lookup(name).unwrap(), s)
    }

    /// What a run parts its examples into, and what its report says of that.
    fn run(src: &Source, a: &Architecture, s: &Settings) -> (Loaded, Report) {
        let l = load(src, a, s, SPLIT_SEED, &Unwatched).unwrap();
        let made = Report {
            on_training: l.test.is_none(),
            left: l.left,
            taught_rows: l.train.len(),
            copies: l.train.copies(),
            examples: l.test.as_ref().map_or(0, |t| t.len()),
            last_ticket: l.last_ticket(),
            kept_by: l.held_out_by.clone(),
            ..Report::default()
        };
        (l, made)
    }

    /// The rows of a table with these numbers, each told by its own.
    fn numbered(rows: impl IntoIterator<Item = usize>) -> Source {
        let row = |i: usize| format!("{i}.5,{}\n", ["no", "yes"][i % 3 % 2]);
        let rows: String = rows.into_iter().map(row).collect();
        Source {
            file: format!("x,y\n{rows}").into(),
            ..Source::default()
        }
    }

    /// The numbers of the rows a run learned from.
    fn learned(l: &Loaded) -> HashSet<usize> {
        let mut x = Vec::new();
        l.train
            .rows()
            .iter()
            .for_each(|&i| l.train.write(i, &mut x));
        x.into_iter().map(|x| x as usize).collect()
    }

    /// However the table changed since, no row the model learned from is taken
    /// for one it never saw, and those it was scored on are still found.
    #[test]
    fn rows_learned_from_are_told_from_the_others_later() {
        let (a, s) = kind("table-forest");
        let (l, made) = run(&numbered(0..1000), a, &s);
        let learned = learned(&l);
        assert_eq!((learned.len(), made.examples), (800, 200));
        let tables: [(&str, Vec<usize>); 5] = [
            ("the same", (0..1000).collect()),
            ("in another order", (0..1000).rev().collect()),
            ("a few more", (0..1003).collect()),
            ("twice as many", (500..2000).chain(0..500).collect()),
            ("a third gone", (0..1000).filter(|i| i % 3 > 0).collect()),
        ];
        for (what, now) in tables {
            let src = numbered(now.iter().copied());
            let (rows, _) = held_out_rows(&src, a, &s, &made, &l.columns, true)
                .unwrap()
                .unwrap();
            assert!(rows.is_sorted());
            let asked: Vec<usize> = rows.iter().map(|&i| now[i]).collect();
            assert!(asked.iter().all(|i| !learned.contains(i)), "{what}");
            let scored = |i: &&usize| **i < 1000 && !learned.contains(*i);
            let (found, all) = (
                asked.iter().filter(scored).count(),
                now.iter().filter(scored).count(),
            );
            assert!(found * 100 >= all * 97, "{what}: {found} of {all}");
        }
    }

    /// A run from before rows drew tickets parted them by how many there were.
    #[test]
    fn a_run_from_before_tickets_is_parted_as_it_was() {
        let (a, s) = kind("table-forest");
        let old = Settings {
            by_count: true,
            ..s.clone()
        };
        let src = numbered(0..1000);
        let (l, made) = run(&src, a, &old);
        assert_eq!(made.last_ticket, 0);
        let ask = |src: &Source, renewed| held_out_rows(src, a, &s, &made, &l.columns, renewed);
        let (rows, _) = ask(&src, false).unwrap().unwrap();
        let learned = learned(&l);
        assert_eq!(rows.len(), 200);
        assert!(rows.iter().all(|i| !learned.contains(i)));

        // Among other rows, or the same number of others, its places are lost.
        // With a column more, even one of dates, it is another table.
        let more = with(&src, "signup", |i| format!("2026-01-{:02}", i % 28 + 1));
        assert_eq!(more.table().unwrap().date_column, "signup");
        for (src, renewed) in [(numbered(0..1001), false), (more, false), (src, true)] {
            assert_eq!(ask(&src, renewed).unwrap_err().to_string(), UNTOLD);
        }
    }

    const UNTOLD: &str =
        "which of them it was scored on can't be told anymore. Teach it again to check it.";

    /// A table with one more column before the others.
    fn with(src: &Source, name: &str, cell: impl Fn(usize) -> String) -> Source {
        let text = String::from_utf8(src.file.to_vec()).unwrap();
        let cell = |(i, line): (usize, &str)| match i {
            0 => format!("{name},{line}\n"),
            i => format!("{},{line}\n", cell(i - 1)),
        };
        Source {
            file: text
                .lines()
                .enumerate()
                .map(cell)
                .collect::<String>()
                .into(),
            ..Source::default()
        }
    }

    /// The model still reads the columns it did, so those are what a row is
    /// told by, whatever others the table got.
    #[test]
    fn rows_are_told_by_the_columns_the_model_reads() {
        let (a, s) = kind("table-forest");
        let src = numbered(0..1000);
        let (l, made) = run(&src, a, &s);
        let ask = |src: &Source| held_out_rows(src, a, &s, &made, &l.columns, true);
        let (was, _) = ask(&src).unwrap().unwrap();
        assert_eq!(was.len(), 200);
        type Cell = fn(usize) -> String;
        let others: [(&str, Cell); 3] = [
            ("spend", |i| (i * 7 % 60).to_string()),
            ("signup", |i| format!("2026-01-{:02}", i % 28 + 1)),
            ("No", |i| (2000 - i).to_string()),
        ];
        for (name, cell) in others {
            let more = with(&src, name, cell);
            let (rows, by) = ask(&more).unwrap().unwrap();
            assert_eq!((&rows, by.as_str()), (&was, ""), "{name}");
            // By all the columns there are now, a row that was there then is
            // another one, unless what was added only numbers them.
            let (rows, _) = held_out_rows(&more, a, &s, &made, &[], true)
                .unwrap()
                .unwrap();
            assert_eq!(rows == was, name == "No", "{name}");
        }

        let text = String::from_utf8(src.file.to_vec()).unwrap();
        let gone = Source {
            file: text.replacen("x,", "z,", 1).into(),
            ..Source::default()
        };
        assert_eq!(ask(&gone).unwrap_err().to_string(), UNTOLD);
    }

    /// A table with a column of dates of this name, its latest rows last.
    fn dated(name: &str, n: usize) -> Source {
        let row = |i: usize| {
            let (m, d) = (i / 28 + 1, i % 28 + 1);
            format!("2025-{m:02}-{d:02},{},{}\n", i * 7 % 60, i % 2)
        };
        let rows: String = (0..n).map(row).collect();
        Source {
            file: format!("{name},x,y\n{rows}").into(),
            ..Source::default()
        }
    }

    /// Of rows with dates the latest are kept aside, and those added since are
    /// later still.
    #[test]
    fn later_rows_were_never_learned_from() {
        let (a, s) = kind("table-forest");
        let (l, made) = run(&dated("signup", 200), a, &s);
        assert_eq!((made.last_ticket, made.kept_by.as_str()), (0, "signup"));
        for n in [200, 300] {
            let src = dated("signup", n);
            let (rows, by) = held_out_rows(&src, a, &s, &made, &l.columns, n > 200)
                .unwrap()
                .unwrap();
            assert_eq!(by, "signup");
            assert_eq!(rows, (n - n / 5..n).collect::<Vec<_>>());
        }
    }

    /// Not every run from before there were tickets went by the dates its table
    /// is known to have now. Its report says, or else the column's name does.
    #[test]
    fn a_run_from_before_tickets_went_by_dates_or_not() {
        let (a, s) = kind("table-forest");
        let latest: Vec<usize> = (160..200).collect();
        for (name, guess) in [("signup", None), ("signup_date", Some(&latest))] {
            let src = dated(name, 200);
            // What a run kept aside that picked them at random.
            let mut t = src.table_of_numbers().unwrap();
            go_by_no_date(&mut t);
            let old = Settings {
                by_count: true,
                ..s.clone()
            };
            let inputs = Inputs::Rows {
                x: t.numbers(&src.file, 0..t.rows),
                width: t.features.len(),
            };
            let l = from_table(&mut t, a, &old, SPLIT_SEED, inputs, &[]).unwrap();
            let mut random = l.test.unwrap().rows().to_vec();
            random.sort_unstable();
            assert!(random.len() == 40 && random != latest);

            for (said, want) in [
                (Some(""), Some(&random)),
                (Some(name), Some(&latest)),
                (None, guess),
            ] {
                let made = Report {
                    taught_rows: 160,
                    examples: 40,
                    story: said.map(|by| Story {
                        kept_by: by.into(),
                        ..Story::default()
                    }),
                    ..Report::default()
                };
                let got = held_out_rows(&src, a, &s, &made, &l.columns, false);
                match want {
                    Some(rows) => assert_eq!(&got.unwrap().unwrap().0, rows, "{name}, {said:?}"),
                    None => assert_eq!(got.unwrap_err().to_string(), UNTOLD),
                }
            }
        }
    }

    /// Rows of a table with copies among them, as a run keeps them aside: from
    /// all of it, or from those that fit its memory.
    #[test]
    fn a_runs_own_rows_are_found_in_the_file() {
        // One row in ten is a copy of the one before it.
        let rows: String = (0..6000)
            .map(|i| i - usize::from(i % 10 == 1))
            .map(|i| format!("{},{},{}\n", i % 89, i % 97, i % 3))
            .collect();
        let src = Source {
            file: format!("a,b,y\n{rows}").into(),
            ..Source::default()
        };
        for (name, budget, by_count) in [
            ("table-boost", 0, false),
            ("table-boost", 2500, false),
            ("number-boost", 3000, false),
            ("table-boost", 0, true),
            ("number-boost", 3000, true),
        ] {
            let (a, later) = kind(name);
            let s = Settings {
                budget: if budget > 0 {
                    Plan::of(a, budget, 2.into()).least()
                } else {
                    0
                },
                by_count,
                ..later.clone()
            };
            let (l, made) = run(&src, a, &s);
            assert_eq!((l.left > 0, l.last_ticket() > 0), (budget > 0, !by_count));
            // Whoever asks later doesn't know what the run could use.
            let (found, _) = held_out_rows(&src, a, &later, &made, &l.columns, false)
                .unwrap()
                .unwrap();
            let test = l.test.unwrap();
            let most = (6000 - l.left) / 5;
            assert!(
                found.len() < most,
                "{} of {most}: copies aren't scored",
                found.len()
            );
            assert!(found.is_sorted() && found.len() == test.len());
            if !by_count {
                // What are copies to the model still are when a column it
                // doesn't read tells them apart.
                let more = with(&src, "z", |i| i.to_string());
                let (again, _) = held_out_rows(&more, a, &later, &made, &l.columns, true)
                    .unwrap()
                    .unwrap();
                assert_eq!(again, found);
            }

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
