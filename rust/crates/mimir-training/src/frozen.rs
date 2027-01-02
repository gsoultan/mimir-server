// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The rows that benchmarks test on, left out of what a model learns from.
//!
//! A benchmark keeps some rows of a table as they were on the day it was
//! made. The table goes on changing, and so does a copy of it that a model was
//! given: a newer file has its columns in another order, some are left out,
//! and a fix fills in the empty cells with another value once there are more
//! rows. The rows are the test's all the same.

use std::borrow::Cow;
use std::collections::HashMap;

use mimir_data::cleanup::{self, Fix};
use mimir_data::csv;
use mimir_data::keys::{Key, Keys};
use mimir_data::schema::go_float;

use crate::error::{Error, Result};
use crate::holdout::Rows;

/// What was left out of the rows a run learns from.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LeftOut {
    pub rows: usize,
    /// The benchmarks whose rows were looked for, by id.
    pub benchmarks: Vec<String>,
}

/// A table without the rows that are also in one of `tests`, CSVs with a
/// header, and how many that is, so that a model never learns from what it
/// will be tested on. None when none of them can have its rows, so that it
/// stays as it is. `fixes` are those that were made on the table.
///
/// Rows are compared by the names of the table's columns. A test with the
/// same columns takes out every copy of its rows. One with more of them takes
/// out one row for each of its own, as many a row may look like it once the
/// other columns are gone. One that lacks a column takes out nothing: no model
/// taught on this table can take it.
///
/// Beside the table and the tests, it holds a [`Key`] of each row of the
/// tests, and more of them only as [`Refixed`] says.
pub fn without_tests(
    table: &[u8],
    tests: &[Vec<u8>],
    fixes: &[Fix],
) -> Result<Option<(Vec<u8>, usize)>> {
    if tests.is_empty() {
        return Ok(None);
    }
    let cols = Rows::of(table)?.header;
    let Some(mut tests) = Tests::of(table, tests, &cols, fixes)? else {
        return Ok(None);
    };
    let mut out = String::new();
    csv::write_record(&mut out, &cols);
    let mut left = 0;
    let mut rows = Rows::of(table)?;
    while let Some(row) = rows.read()? {
        if tests.take(row)? {
            left += 1;
        } else {
            csv::write_record(&mut out, row);
        }
    }
    Ok(Some((out.into_bytes(), left)))
}

/// How many rows of a table are also in one of `tests`: as many as
/// [`without_tests`] leaves out.
pub fn in_common(table: &[u8], tests: &[Vec<u8>], fixes: &[Fix]) -> Result<usize> {
    let mut rows = Rows::of(table)?;
    let cols = std::mem::take(&mut rows.header);
    let Some(mut tests) = Tests::of(table, tests, &cols, fixes)? else {
        return Ok(0);
    };
    let mut n = 0;
    while let Some(row) = rows.read()? {
        n += usize::from(tests.take(row)?);
    }
    Ok(n)
}

/// The rows of some tests, to be found in a table.
struct Tests<'a> {
    held: Held,
    refixed: Option<Refixed<'a>>,
}

impl<'a> Tests<'a> {
    /// None when none of their rows can be in the table, whose columns are
    /// `cols`.
    fn of(
        table: &[u8],
        tests: &'a [Vec<u8>],
        cols: &'a [String],
        fixes: &[Fix],
    ) -> Result<Option<Tests<'a>>> {
        let mut held = Held::of(tests, cols)?;
        if held.rows.is_empty() {
            return Ok(None);
        }
        let refixed = match fixes.iter().any(changes_cells) && held.any_missing(table)? {
            true => Some(Refixed::of(table, tests, cols, fixes)?),
            false => None,
        };
        Ok(Some(Tests { held, refixed }))
    }

    /// Whether the next row of the table is one of them.
    fn take(&mut self, row: &[String]) -> Result<bool> {
        if self.held.take(trimmed(row)) {
            return Ok(true);
        }
        match &mut self.refixed {
            Some(r) => r.take(&mut self.held, &trimmed(row).collect::<Vec<_>>()),
            None => Ok(false),
        }
    }
}

/// A row's cells, trimmed as reading the table trims them.
fn trimmed(row: &[String]) -> impl Iterator<Item = &str> {
    row.iter().map(|c| c.trim())
}

/// Shows `each` the rows of a test, their cells in the order of the columns
/// `cols`, and whether it has these and no others. It shows none when the test
/// lacks one of them.
fn each_row(test: &[u8], cols: &[String], mut each: impl FnMut(&[&str], bool)) -> Result<()> {
    let mut rows = Rows::of(test)?;
    let place = |c: &String| rows.header.iter().position(|h| h == c);
    let Some(places) = cols.iter().map(place).collect::<Option<Vec<usize>>>() else {
        return Ok(());
    };
    let same = rows.header.len() == cols.len();
    while let Some(row) = rows.read()? {
        let cell = |i: &usize| row.get(*i).map_or("", |c| c.trim());
        each(&places.iter().map(cell).collect::<Vec<_>>(), same);
    }
    Ok(())
}

/// The rows of the tests as they were frozen.
#[derive(Default)]
struct Held {
    keys: Keys,
    rows: HashMap<Key, Row>,
}

#[derive(Default)]
struct Row {
    /// How many rows like it the table still has to do without.
    takes: usize,
    /// Whether the table has one.
    found: bool,
}

impl Held {
    fn of(tests: &[Vec<u8>], cols: &[String]) -> Result<Held> {
        let mut held = Held::default();
        for test in tests {
            each_row(test, cols, |cells, same| {
                let row = held.rows.entry(held.keys.of(cells.iter().copied()));
                let row = row.or_default();
                row.takes = match same {
                    true => usize::MAX,
                    false => row.takes.saturating_add(1),
                };
            })?;
        }
        Ok(held)
    }

    fn row<'c>(&mut self, cells: impl Iterator<Item = &'c str>) -> Option<&mut Row> {
        self.rows.get_mut(&self.keys.of(cells))
    }

    /// Looks for the rows in a table, and says whether it lacks some.
    fn any_missing(&mut self, table: &[u8]) -> Result<bool> {
        let mut rows = Rows::of(table)?;
        while let Some(row) = rows.read()? {
            if let Some(row) = self.row(trimmed(row)) {
                row.found = true;
            }
        }
        Ok(self.rows.values().any(|r| !r.found))
    }

    /// Whether a row of the table is one of these.
    fn take<'c>(&mut self, cells: impl Iterator<Item = &'c str>) -> bool {
        self.row(cells).is_some_and(|row| take_one(&mut row.takes))
    }
}

/// Takes one of so many, if any are left.
fn take_one(left: &mut usize) -> bool {
    let any = *left > 0;
    *left = left.saturating_sub(1);
    any
}

/// The fixes that give rows other cells, and so may give them others than when
/// a test was made of them.
fn changes_cells(f: &Fix) -> bool {
    matches!(f.kind.as_str(), "fill" | "spellings" | "code")
}

/// Finds the rows of the tests that the table has with other cells, as fixes
/// put them right in another way since: what an empty cell is filled in with
/// is taken from all the rows there are, and a fix may be newer than a test.
///
/// A cell with what the empty ones are filled in with says nothing, so a row
/// is told by its other cells, and one goes for each row of a test that is
/// missing. For each set of columns that some row says nothing in, this goes
/// through the tests once and holds a [`Key`] of each row that is missing: as
/// much as [`MOST_LOOKS`] allows.
struct Refixed<'a> {
    tests: &'a [Vec<u8>],
    cols: &'a [String],
    fixed: Vec<Fixed>,
    keys: Keys,
    /// How many rows are still missing, by the columns passed over and the
    /// cells in the others.
    missing: HashMap<Vec<usize>, HashMap<Key, usize>>,
    looks: usize,
}

/// How many rows of tests are looked at to find the missing ones: a second or
/// two of work, and some tens of megabytes. Rows that say nothing in yet
/// another set of columns are then learned from as they are.
const MOST_LOOKS: usize = 1_000_000;

/// What going through the tests costs beside their rows, in rows.
const LOOK_AGAIN: usize = 100;

/// A column that fixes change cells of.
struct Fixed {
    at: usize,
    /// What its empty cells are filled in with.
    usual: Option<String>,
    /// Whether one value written in several ways is made one.
    spelled: bool,
    /// The numbers that stand for no value.
    codes: Vec<f64>,
}

impl Fixed {
    /// The column at `at`, if fixes change cells of it.
    fn of(at: usize, name: &str, fixes: &[Fix], usual: Option<String>) -> Option<Fixed> {
        let of = |kind: &str| fixes.iter().find(|f| f.kind == kind && f.column == name);
        let codes = of("code").map_or(&[][..], |f| &f.values);
        let column = Fixed {
            at,
            usual,
            spelled: of("spellings").is_some(),
            codes: codes.iter().filter_map(|v| go_float(v.trim())).collect(),
        };
        (column.usual.is_some() || column.evens_out()).then_some(column)
    }

    /// Whether it says nothing in a row of the table.
    fn filled_in(&self, cells: &[&str]) -> bool {
        let usual = self.usual.as_deref();
        usual.is_some() && usual == cells.get(self.at).copied()
    }

    fn evens_out(&self) -> bool {
        self.spelled || !self.codes.is_empty()
    }

    /// A cell the same for each way to write what is in it.
    fn even<'c>(&self, cell: &'c str) -> Cow<'c, str> {
        if go_float(cell).is_some_and(|x| self.codes.contains(&x)) {
            return Cow::Borrowed("");
        }
        match self.spelled {
            true => Cow::Owned(cleanup::key(cell)),
            false => Cow::Borrowed(cell),
        }
    }
}

/// What the fixes fill in the empty cells of a table's columns with, by the
/// place of the column.
///
/// The table is read once for all of these columns. Their cells are held
/// meanwhile, about as much as the table at most.
fn usual_cells(table: &[u8], cols: &[String], fixes: &[Fix]) -> Result<HashMap<usize, String>> {
    let mut columns: Vec<(usize, &Fix, String)> = Vec::new();
    for fill in fixes.iter().filter(|f| f.kind == "fill") {
        if let Some(at) = cols.iter().position(|c| *c == fill.column) {
            let mut column = String::new();
            add_cell(&mut column, &fill.column);
            add_cell(&mut column, "");
            columns.push((at, fill, column));
        }
    }
    if columns.is_empty() {
        return Ok(HashMap::new());
    }
    let mut rows = Rows::of(table)?;
    while let Some(row) = rows.read()? {
        for (at, _, column) in &mut columns {
            add_cell(column, row.get(*at).map_or("", String::as_str));
        }
    }
    let mut out = HashMap::new();
    for (at, fill, column) in columns {
        out.extend(first_filled(&column, fill)?.map(|usual| (at, usual)));
    }
    Ok(out)
}

/// Adds a row to a table of one column. A second one is always empty, as a
/// line with nothing on it is no row.
fn add_cell(column: &mut String, cell: &str) {
    csv::write_cells(column, [cell, ""].into_iter());
}

/// What a fix fills in the first cell of a column with, which is empty. The
/// cells it filled in before make no difference, for they hold the middle one
/// of the numbers, or what most of the cells do.
fn first_filled(column: &str, fill: &Fix) -> Result<Option<String>> {
    let filled = cleanup::apply(column.as_bytes(), std::slice::from_ref(fill));
    let (filled, _) = filled.map_err(Error::Table)?;
    let mut rows = Rows::of(&filled)?;
    let first = rows.read()?.and_then(|row| row.first());
    let first = first.map(|c| c.trim().to_owned());
    Ok(first.filter(|c| !c.is_empty()))
}

impl<'a> Refixed<'a> {
    fn of(
        table: &[u8],
        tests: &'a [Vec<u8>],
        cols: &'a [String],
        fixes: &[Fix],
    ) -> Result<Refixed<'a>> {
        let mut usual = usual_cells(table, cols, fixes)?;
        let fixed = |(at, name): (usize, &String)| Fixed::of(at, name, fixes, usual.remove(&at));
        Ok(Refixed {
            tests,
            cols,
            fixed: cols.iter().enumerate().filter_map(fixed).collect(),
            keys: Keys::default(),
            missing: HashMap::new(),
            looks: 0,
        })
    }

    /// Whether a row of the table is one that is missing.
    fn take(&mut self, held: &mut Held, cells: &[&str]) -> Result<bool> {
        let filled_in = self.fixed.iter().filter(|f| f.filled_in(cells));
        let over: Vec<usize> = filled_in.map(|f| f.at).collect();
        if over.is_empty() && !self.fixed.iter().any(Fixed::evens_out) {
            return Ok(false);
        }
        if !self.missing.contains_key(&over) {
            if self.looks >= MOST_LOOKS {
                return Ok(false);
            }
            let rows = self.look(held, &over)?;
            self.missing.insert(over.clone(), rows);
        }
        let key = key(&mut self.keys, &self.fixed, cells, &over);
        let rows = self.missing.get_mut(&over);
        let left = rows.and_then(|rows| rows.get_mut(&key));
        Ok(left.is_some_and(take_one))
    }

    /// The missing rows by their cells, but those in the columns `over`.
    fn look(&mut self, held: &mut Held, over: &[usize]) -> Result<HashMap<Key, usize>> {
        self.looks += LOOK_AGAIN;
        let mut rows: HashMap<Key, usize> = HashMap::new();
        for test in self.tests {
            each_row(test, self.cols, |cells, _| {
                self.looks += 1;
                if held.row(cells.iter().copied()).is_some_and(|r| !r.found) {
                    let key = key(&mut self.keys, &self.fixed, cells, over);
                    *rows.entry(key).or_default() += 1;
                }
            })?;
        }
        Ok(rows)
    }
}

/// The key of a row by its cells, however they are written, but those in the
/// columns `over`.
fn key(keys: &mut Keys, fixed: &[Fixed], cells: &[&str], over: &[usize]) -> Key {
    let mut told: Vec<Cow<'_, str>> = cells.iter().map(|c| Cow::Borrowed(*c)).collect();
    for f in fixed {
        if let (Some(told), Some(cell)) = (told.get_mut(f.at), cells.get(f.at)) {
            *told = match over.contains(&f.at) {
                true => Cow::Borrowed(""),
                false => f.even(cell),
            };
        }
    }
    keys.of(told.iter().map(|c| &**c))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    /// What is left of a table without the rows of some tests, and how many
    /// went.
    fn left(table: &str, tests: &[&str], fixes: &[Fix]) -> (String, usize) {
        let tests: Vec<Vec<u8>> = tests.iter().map(|t| t.as_bytes().to_vec()).collect();
        let left = without_tests(table.as_bytes(), &tests, fixes).unwrap();
        let (rows, out) = left.unwrap_or_else(|| (table.into(), 0));
        assert_eq!(in_common(table.as_bytes(), &tests, fixes).unwrap(), out);
        (String::from_utf8(rows).unwrap(), out)
    }

    fn fix(kind: &str, column: &str, values: &[&str]) -> Fix {
        Fix {
            kind: kind.into(),
            column: column.into(),
            values: values.iter().map(|v| (*v).to_owned()).collect(),
            changed: 0,
        }
    }

    fn fixed(table: &str, fixes: &[Fix]) -> String {
        String::from_utf8(cleanup::apply(table.as_bytes(), fixes).unwrap().0).unwrap()
    }

    #[test]
    fn rows_are_told_by_the_names_of_their_columns() {
        let table = "a,b,y\n1,2,no\n3,4,yes\n1,2,no\n2,1,no\n";
        // A newer file may have its columns in another order.
        let (rows, out) = left(table, &["\u{feff}y, b,a\n no ,2, 1\n"], &[]);
        assert_eq!((&*rows, out), ("a,b,y\n3,4,yes\n2,1,no\n", 2));
        // One without a column tests no model that reads it.
        assert_eq!(left(table, &["a,y\n1,no\n3,yes\n"], &[]).1, 0);
        assert_eq!(left(table, &["a,b,y\n"], &[]).1, 0);
        assert_eq!(left(table, &[], &[]), (table.to_owned(), 0));
    }

    /// Without the column that told them apart, many rows may look like one
    /// of the test.
    #[test]
    fn a_column_that_is_gone_takes_no_other_rows_along() {
        let table = "a,y\n1,no\n1,no\n1,no\n2,yes\n2,yes\n";
        let test = "id,a,y\n7,1,no\n8,1,no\n9,2,yes\n";
        let (rows, out) = left(table, &[test], &[]);
        assert_eq!((&*rows, out), ("a,y\n1,no\n2,yes\n", 3));
    }

    /// Every fifth width is empty, and the middle one of them moves as rows
    /// are added.
    #[test]
    fn rows_that_are_filled_in_otherwise_by_now_are_found() {
        let rows = |n: usize| {
            let row = |i| match i % 5 {
                0 => format!("{i},,{}\n", i % 3),
                _ => format!("{i},{},{}\n", i * 2, i % 3),
            };
            "id,width,kind\n".to_owned() + &(0..n).map(row).collect::<String>()
        };
        let fill = [fix("fill", "width", &[])];
        let then = fixed(&rows(50), &fill);
        let test: Vec<&str> = then.lines().take(21).collect();
        let now = fixed(&rows(80), &fill);
        assert!(!now.contains(test[1]), "{now}");
        let (rows, out) = left(&now, &[&test.join("\n")], &fill);
        assert_eq!(out, 20);
        let ids: Vec<usize> = rows
            .lines()
            .skip(1)
            .map(|l| l.split_once(',').unwrap().0.parse().unwrap())
            .collect();
        assert_eq!(ids, (20..80).collect::<Vec<_>>());
        // As they are, only those with a width of their own are.
        assert_eq!(left(&now, &[&test.join("\n")], &[]).1, 16);
    }

    #[test]
    fn a_word_that_most_cells_have_by_now_fills_in_for_another() {
        let fill = [fix("fill", "city", &[])];
        let was = "id,city,y\n1,Bandung,a\n2,Bandung,b\n3,,b\n4,Medan,a\n";
        let test = "id,city,y\n3,Bandung,b\n4,Medan,a\n";
        assert!(fixed(was, &fill).contains("3,Bandung,b"));
        let more = was.to_owned() + "5,Medan,b\n6,Medan,a\n7,,a\n";
        let now = fixed(&more, &fill);
        assert!(now.contains("3,Medan,b"), "{now}");
        let (rows, out) = left(&now, &[test], &fill);
        assert_eq!(out, 2);
        let want = "id,city,y\n1,Bandung,a\n2,Bandung,b\n5,Medan,b\n6,Medan,a\n7,Medan,a\n";
        assert_eq!(rows, want);
    }

    /// Of the rows that look like one that is missing, one goes.
    #[test]
    fn a_row_that_only_looks_like_a_missing_one_stays() {
        let fill = [fix("fill", "width", &[])];
        let table = "width,kind\n5,a\n5,a\n5,a\n1,b\n9,b\n";
        let (rows, out) = left(table, &["width,kind\n4,a\n"], &fill);
        assert_eq!((&*rows, out), ("width,kind\n5,a\n5,a\n1,b\n9,b\n", 1));
        // Nothing is missing here.
        let (rows, out) = left(table, &["width,kind\n1,b\n"], &fill);
        assert_eq!((&*rows, out), ("width,kind\n5,a\n5,a\n5,a\n9,b\n", 1));
    }

    #[test]
    fn rows_that_were_fixed_after_the_test_was_made_are_found() {
        let was = "id,city,age,y\n1,jakarta,30,a\n2,Jakarta,-999,b\n3,Jakarta,,b\n4,Medan,41,a\n5,Medan,-999,a\n";
        let test = "id,city,age,y\n1,jakarta,30,a\n2,Jakarta,-999,b\n3,Jakarta,,b\n";
        let spelled = fix("spellings", "city", &[]);
        let coded = fix("code", "age", &["-999"]);
        let filled = fix("fill", "age", &[]);
        let dropped = fix("drop", "id", &[]);
        for (fixes, rows) in [
            (
                vec![spelled.clone()],
                "id,city,age,y\n4,Medan,41,a\n5,Medan,-999,a\n",
            ),
            (
                vec![coded.clone()],
                "id,city,age,y\n4,Medan,41,a\n5,Medan,,a\n",
            ),
            (
                vec![spelled.clone(), coded.clone(), filled.clone()],
                "id,city,age,y\n4,Medan,41,a\n5,Medan,35.5,a\n",
            ),
            (
                vec![spelled, coded, filled, dropped],
                "city,age,y\nMedan,41,a\nMedan,35.5,a\n",
            ),
        ] {
            let (got, out) = left(&fixed(was, &fixes), &[test], &fixes);
            assert_eq!((&*got, out), (rows, 3), "{fixes:?}");
        }
    }

    /// Each row says nothing in columns of its own, and is found as long as
    /// that isn't too much work.
    #[test]
    fn looking_for_missing_rows_ends() {
        const COLUMNS: usize = 9;
        let cols: Vec<String> = (0..COLUMNS).map(|c| format!("c{c}")).collect();
        let fixes: Vec<Fix> = cols.iter().map(|c| fix("fill", c, &[])).collect();
        let row = |i: usize, usual: &str| {
            let cell = |c: usize| match i >> c & 1 {
                1 => format!("{usual},"),
                _ => format!("{},", 1000 + i),
            };
            (0..COLUMNS).map(cell).collect::<String>() + &format!("{i}\n")
        };
        let head = cols.join(",") + ",id\n";
        let table = |n: usize, usual: &str| {
            head.clone() + &(0..n).map(|i| row(i, usual)).collect::<String>()
        };
        let now = fixed(&table(1 << COLUMNS, ""), &fixes);
        let test = table(100, "7");
        assert_eq!(left(&now, &[&test], &fixes).1, 100);

        let tests = [test.into_bytes()];
        let cols = Rows::of(now.as_bytes()).unwrap().header;
        let mut held = Held::of(&tests, &cols).unwrap();
        let mut takes = |looks| {
            let mut refixed = Refixed::of(now.as_bytes(), &tests, &cols, &fixes).unwrap();
            refixed.looks = looks;
            let row: Vec<&str> = now.lines().nth(2).unwrap().split(',').collect();
            refixed.take(&mut held, &row).unwrap()
        };
        assert!(takes(0) && !takes(MOST_LOOKS));
    }
}
