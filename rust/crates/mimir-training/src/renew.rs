// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Teaching again with a newer file: what changed since the model learned,
//! adding its rows to the old ones, and scoring the version answering now
//! on the new rows (Go's renew.go).

use std::collections::{HashMap, HashSet};

use mimir_arch::registry::output;
use mimir_arch::{Architecture, How, Learner, Spec};

use crate::error::{Error, Result};
use crate::holdout::{records, write, Records};
use crate::load::{load, Source};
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
/// answer column. old may be empty, when the rows are gone.
pub fn compare_tables(old: &[u8], newer: &[u8], target: &str) -> Result<TableChange> {
    let (new_header, new_rows) = records(newer)?;
    let (old_header, old_rows): Records = match old {
        [] => Records::default(),
        old => records(old)?,
    };
    let mut c = TableChange {
        rows: new_rows.len(),
        ..TableChange::default()
    };
    if old_header.is_empty() {
        return Ok(c);
    }
    let missing = |from: &[String], of: &[String]| -> Vec<String> {
        let gone = of.iter().filter(|h| *h != target && !from.contains(h));
        gone.cloned().collect()
    };
    c.added = missing(&old_header, &new_header);
    c.removed = missing(&new_header, &old_header);
    let mut common = new_header.clone();
    common.retain(|h| old_header.contains(h));
    common.sort_unstable();
    // How many more times the old rows have a row than the newer ones.
    let mut left: HashMap<String, isize> = HashMap::with_capacity(old_rows.len());
    let key = ByName::of(&old_header, &common);
    for r in &old_rows {
        *left.entry(key.of_row(r)).or_default() += 1;
    }
    let key = ByName::of(&new_header, &common);
    let mut alike = c.same_columns() && new_rows.len() == old_rows.len();
    for r in &new_rows {
        match left.get_mut(&key.of_row(r)) {
            Some(n) => {
                c.overlap += 1;
                *n -= 1;
            }
            None => alike = false,
        }
    }
    c.identical = alike && left.values().all(|&n| n == 0);
    Ok(c)
}

/// Reads rows by the names of their columns, so that two files with their
/// columns in another order compare.
struct ByName(Vec<Option<usize>>);

impl ByName {
    fn of(header: &[String], cols: &[String]) -> ByName {
        let find = |c| header.iter().position(|h| h == c);
        ByName(cols.iter().map(find).collect())
    }

    /// A row's cells as one text, trimmed as reading the table trims them.
    /// One a short row lacks is empty.
    fn of_row(&self, row: &[String]) -> String {
        let cell = |at: &Option<usize>| at.and_then(|i| row.get(i)).map_or("", |c| c.trim());
        let cells: Vec<&str> = self.0.iter().map(cell).collect();
        cells.join("\x1f")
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
/// newer repeats is added each time, as it may be another case alike.
pub fn add_rows(old: &[u8], newer: &[u8]) -> Result<Added> {
    let (old_header, old_rows) = records(old)?;
    let (new_header, new_rows) = records(newer)?;
    let sorted = |h: &[String]| {
        let mut h = h.to_vec();
        h.sort_unstable();
        h
    };
    let names = sorted(&old_header);
    if names != sorted(&new_header) {
        return Err(Error::Table(format!(
            "to add rows, the file needs the same columns as the examples ({})",
            old_header.join(", ")
        )));
    }
    let key = ByName::of(&old_header, &names);
    let have: HashSet<String> = old_rows.iter().map(|r| key.of_row(r)).collect();
    let key = ByName::of(&new_header, &names);
    let order = ByName::of(&new_header, &old_header);
    let more: Vec<Vec<String>> = new_rows
        .iter()
        .filter(|r| !have.contains(&key.of_row(r)))
        .map(|r| {
            let cell = |at: &Option<usize>| at.and_then(|i| r.get(i)).cloned();
            order
                .0
                .iter()
                .map(|at| cell(at).unwrap_or_default())
                .collect()
        })
        .collect();
    Ok(Added {
        table: write(&old_header, old_rows.iter().chain(&more)),
        added: more.len(),
        duplicates: new_rows.len() - more.len(),
    })
}

/// Scores the model a pass continued from on the examples the pass is
/// scored on: the same rows kept aside, as a run picks them from src with
/// s. A pass is then put live only if it does at least as well on the same
/// rows, not against a score from other ones.
///
/// None when it can't be scored so: the base reads other columns or gives
/// other answers than the examples now have, or its kind learns in a way
/// that picks no rows.
pub fn score_base(
    src: &Source,
    a: &Architecture,
    s: &Settings,
    base: &Base,
    follow: &dyn Follow,
) -> Result<Option<f64>> {
    let by_cells = Learner::of(&a.name).is_some_and(|l| matches!(l.how, How::Cells(_)));
    if a.answers == output::WRITTEN || by_cells || a.from_folders || base.weights.is_empty() {
        return Ok(None);
    }
    let l = load(src, a, s, SEED, &Ticks::new(follow))?;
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
