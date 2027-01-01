// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Teaching again with a newer file: what changed since the model learned,
//! adding its rows to the old ones, and scoring the version answering now on
//! the new rows.

use std::collections::{HashMap, HashSet};

use mimir_arch::registry::output;
use mimir_arch::{Architecture, Spec};
use mimir_data::csv;
use mimir_data::keys::{Key, Keys};

use crate::error::{Error, Result};
use crate::holdout::{latest_by, uses_every_row, Rows};
use crate::load::{load, Loaded, Source};
use crate::report::Report;
use crate::score::judge;
use crate::settings::Settings;
use crate::task::{resolve, Base, Follow, Ticks, SEED};

/// What differs between the rows a model learned from and a newer file of
/// them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TableChange {
    /// The columns the newer file has that the old rows don't, and the
    /// other way round; the answer column is never among them.
    pub added: Vec<String>,
    pub removed: Vec<String>,
    /// The newer file's rows, and how many of them the old rows have too,
    /// matched on the columns both have.
    pub rows: usize,
    pub overlap: usize,
    /// The newer file has the same columns and the same rows, in any
    /// order.
    pub identical: bool,
}

impl TableChange {
    /// Whether both files have the same columns, in any order.
    pub fn same_columns(&self) -> bool {
        self.added.is_empty() && self.removed.is_empty()
    }
}

/// Says what changed between old, the rows a model learned from, and
/// newer, a newer file of them; both are CSVs with a header. target is the
/// answer column. old may be empty, when the rows are gone. Of the rows it
/// holds a [`Key`] of each old one.
pub fn compare_tables(old: &[u8], newer: &[u8], target: &str) -> Result<TableChange> {
    let mut new = Rows::of(newer)?;
    let mut c = TableChange::default();
    if old.is_empty() {
        while new.read()?.is_some() {
            c.rows += 1;
        }
        return Ok(c);
    }
    let mut old = Rows::of(old)?;
    let missing = |from: &[String], of: &[String]| -> Vec<String> {
        let gone = of.iter().filter(|h| *h != target && !from.contains(h));
        gone.cloned().collect()
    };
    c.added = missing(&old.header, &new.header);
    c.removed = missing(&new.header, &old.header);
    let mut common = new.header.clone();
    common.retain(|h| old.header.contains(h));
    common.sort_unstable();
    let mut keys = Keys::default();
    // How many more times the old rows have a row than the newer ones.
    let mut left: HashMap<Key, isize> = HashMap::new();
    let mut old_rows = 0;
    let by_name = ByName::of(&old.header, &common);
    while let Some(r) = old.read()? {
        *left.entry(keys.of(by_name.cells(r))).or_default() += 1;
        old_rows += 1;
    }
    let by_name = ByName::of(&new.header, &common);
    let mut alike = c.same_columns();
    while let Some(r) = new.read()? {
        c.rows += 1;
        match left.get_mut(&keys.of(by_name.cells(r))) {
            Some(n) => {
                c.overlap += 1;
                *n -= 1;
            }
            None => alike = false,
        }
    }
    c.identical = alike && c.rows == old_rows && left.values().all(|&n| n == 0);
    Ok(c)
}

/// Reads rows by the names of their columns, so that two files with their
/// columns in another order compare.
pub(crate) struct ByName(Vec<Option<usize>>);

impl ByName {
    pub(crate) fn of(header: &[String], cols: &[String]) -> ByName {
        let find = |c| header.iter().position(|h| h == c);
        ByName(cols.iter().map(find).collect())
    }

    /// A row's cells, trimmed as reading the table trims them. One a short row
    /// lacks is empty.
    pub(crate) fn cells<'a>(&'a self, row: &'a [String]) -> impl Iterator<Item = &'a str> {
        self.as_they_are(row).map(str::trim)
    }

    fn as_they_are<'a>(&'a self, row: &'a [String]) -> impl Iterator<Item = &'a str> {
        let cell = |at: &Option<usize>| at.and_then(|i| row.get(i)).map_or("", String::as_str);
        self.0.iter().map(cell)
    }
}

/// A table with newer rows added.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Added {
    pub table: Vec<u8>,
    /// How many rows were added, and how many left out as already there.
    pub added: usize,
    pub duplicates: usize,
}

/// Adds the rows of newer that old doesn't have at the end of old, in its
/// column order. Both must have the same columns, in any order. A row
/// newer repeats is added each time, as it may be another case alike. Of the
/// rows it holds a [`Key`] of each old one, beside the table it makes.
pub fn add_rows(old: &[u8], newer: &[u8]) -> Result<Added> {
    let (mut old, mut new) = (Rows::of(old)?, Rows::of(newer)?);
    let sorted = |h: &[String]| {
        let mut h = h.to_vec();
        h.sort_unstable();
        h
    };
    let names = sorted(&old.header);
    if names != sorted(&new.header) {
        return Err(Error::Table(format!(
            "to add rows, the file needs the same columns as the examples ({})",
            old.header.join(", ")
        )));
    }
    let mut table = String::new();
    csv::write_record(&mut table, &old.header);
    let mut keys = Keys::default();
    let mut have: HashSet<Key> = HashSet::new();
    let by_name = ByName::of(&old.header, &names);
    while let Some(r) = old.read()? {
        have.insert(keys.of(by_name.cells(r)));
        csv::write_record(&mut table, r);
    }
    let by_name = ByName::of(&new.header, &names);
    let order = ByName::of(&new.header, &old.header);
    let (mut added, mut duplicates) = (0, 0);
    while let Some(r) = new.read()? {
        if have.contains(&keys.of(by_name.cells(r))) {
            duplicates += 1;
            continue;
        }
        csv::write_cells(&mut table, order.as_they_are(r));
        added += 1;
    }
    Ok(Added {
        table: table.into_bytes(),
        added,
        duplicates,
    })
}

/// Scores the model a pass continued from on the examples the pass is
/// scored on: the same rows kept aside, as a run picks them from src with
/// s. A pass is then put live only if it does at least as well on the same
/// rows, not against a score from other ones. made is the report of the run
/// that made the base, an empty one when it left none, and None for a model
/// that was uploaded: nobody knows what that one learned from.
///
/// None when it can't be scored so, and the score it had when it was made is
/// the one to go by:
///
/// - The base reads other columns or gives other answers than the examples now
///   have, or its kind learns in a way that picks no rows.
/// - It learned from rows that are kept aside now, and would do better on them
///   than on new ones: all of them, when it learned from every row in the end,
///   and most of them, when its run picked those it kept aside another way (see
///   `comparable`).
///
/// A network goes on from what the base learned. Where that knew rows kept
/// aside now, the pass itself does a little too well on them. After a base from
/// before there were tickets this wears off, as every pass from then on leaves
/// the same rows out. Where every pass learns from every row in the end it
/// stays: their scores can be compared with each other, but say too much of new
/// rows.
pub fn score_base(
    src: &Source,
    a: &Architecture,
    s: &Settings,
    base: &Base,
    made: Option<&Report>,
    follow: &dyn Follow,
) -> Result<Option<f64>> {
    let rows_known = uses_every_row(a) || made.is_some_and(|made| made.knows_all(s));
    if a.answers == output::WRITTEN || a.from_folders || rows_known || base.weights.is_empty() {
        return Ok(None);
    }
    let l = load(src, a, s, SEED, &Ticks::new(follow))?;
    if made.is_some_and(|made| !comparable(made, &l)) {
        return Ok(None);
    }
    let spec = resolve(a, &l.spec);
    let was = Spec {
        input_shape: spec.input_shape.clone(),
        labels: base.labels.clone(),
        ..Spec::default()
    };
    if resolve(a, &was).labels != spec.labels || base.features != l.features {
        return Ok(None);
    }
    let Ok(model) = mimir_arch::open(a, &resolve(a, &was), base.weights.bytes()) else {
        return Ok(None);
    };
    let real = l.train.real_only();
    let set = l.test.as_ref().unwrap_or(&real);
    let spread = match a.answers == output::NUMBER {
        true => spec.target_std,
        false => 0.0,
    };
    Ok(Some(judge(&*model, set, spread, follow)?.accuracy))
}

/// Whether what is kept aside in l says more of a model than the score it has
/// from the run with this report.
///
/// It does when that run kept the same aside, of the examples there were then.
/// Two runs that go by tickets do, but for the few [`crate::tickets`] speaks of,
/// and two that go by the same dates both keep the latest. One from before there
/// were tickets kept places aside among as many rows as there were, which are
/// others now.
///
/// It also does when that run had too few examples to keep any aside. Its score
/// is from the very ones it learned from, so no later pass could do as well, and
/// the few it knows count for less the more there are now.
fn comparable(made: &Report, l: &Loaded) -> bool {
    let by = l.held_out_by.as_str();
    let alike = (made.last_ticket > 0) == (l.last_ticket() > 0) && latest_by(made, by) == Some(by);
    alike || made.on_training
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn what_changed_between_two_files() {
        const OLD: &str = "a,b,y\n1,2,x\n3,4,z\n5,6,x\n";
        let of = |newer: &str| compare_tables(OLD.as_bytes(), newer.as_bytes(), "y").unwrap();
        let change = |rows, overlap, identical| TableChange {
            rows,
            overlap,
            identical,
            ..TableChange::default()
        };
        // The same rows in another order, and columns too.
        assert_eq!(of("b,a,y\n6,5,x\n2,1,x\n4,3,z\n"), change(3, 3, true));
        let more = "a,b,y\n1,2,x\n3,4,z\n5,6,x\n7,8,z\n";
        assert_eq!(of(more), change(4, 3, false));
        // One row twice and one gone.
        assert_eq!(of("a,b,y\n1,2,x\n1,2,x\n3,4,z\n"), change(3, 3, false));
        assert_eq!(of("a,b,y\n9,9,x\n"), change(1, 0, false));
        assert_eq!(of("a, b,y\n 1, 2 ,x\n"), change(1, 1, false));
        let c = of("a,c,y\n1,0,x\n");
        assert_eq!((&*c.added[0], &*c.removed[0]), ("c", "b"));
        assert_eq!((c.rows, c.overlap, c.same_columns()), (1, 1, false));
        // With the old rows gone, nothing overlaps.
        let gone = compare_tables(b"", OLD.as_bytes(), "y").unwrap();
        assert_eq!(gone, change(3, 0, false));
    }

    #[test]
    fn newer_rows_are_added_once() {
        let old = b"a,b,y\n1,2,x\n3,4,z\n";
        let got = add_rows(old, b"y,b,a\nz,4,3\nx,6,5\nx,6,5\n").unwrap();
        assert_eq!((got.added, got.duplicates), (2, 1));
        assert_eq!(got.table, b"a,b,y\n1,2,x\n3,4,z\n5,6,x\n5,6,x\n");
        let e = add_rows(old, b"a,c,y\n1,2,x\n").unwrap_err();
        assert!(matches!(e, Error::Table(m) if m.contains("same columns")));
    }
}
