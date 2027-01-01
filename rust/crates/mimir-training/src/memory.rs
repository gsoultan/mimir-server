// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! How much memory a run takes, and narrowing a table to what fits.

use std::collections::HashMap;

use mimir_arch::Architecture;
use mimir_data::gorand::{Pcg, Rand};
use mimir_data::table::{Table, MIN_ROWS};

use crate::examples::part;

/// What a run takes before its table: the model's code, its scores and
/// the server around it.
const BASE: i64 = 256 << 20;

/// The share of the server's memory a run here may plan to use; the rest
/// is left for the server and anything else it does.
pub const BUDGET_SHARE: f64 = 0.8;

/// About how many copies of a table, as numbers, a model of kind a holds
/// at once while it learns and is scored: trees bin and sort the table and
/// keep their gradients, a straight line works from a copy, and a network
/// reads a batch at a time.
fn copies(a: &Architecture) -> f64 {
    let any = |names: &[&str]| names.iter().any(|n| a.name.contains(n));
    if any(&["forest", "boost", "auto", "counts", "either"]) {
        6.0
    } else if !any(&["linear", "logistic"]) && !a.learned {
        2.5
    } else {
        4.0
    }
}

/// How many bytes one row of width numbers takes a run of kind a.
fn row_bytes(a: &Architecture, width: usize) -> f64 {
    copies(a) * width.max(1) as f64 * 4.0
}

/// About how much memory a run of kind a takes to learn from this many
/// rows of width numbers each.
pub fn need_memory(a: &Architecture, rows: usize, width: usize) -> i64 {
    BASE.saturating_add((rows as f64 * row_bytes(a, width)) as i64)
}

/// How many rows of width numbers a run of kind a can learn from in budget
/// bytes of memory; 0 when not even the base fits.
pub fn rows_for(a: &Architecture, width: usize, budget: i64) -> usize {
    let free = budget.saturating_sub(BASE);
    if free <= 0 {
        return 0;
    }
    (free as f64 / row_bytes(a, width)) as usize
}

/// The rows of t a run of kind a can learn from in budget bytes, lowest first,
/// or None when it can from all of them. Each answer keeps its share of the
/// rows, so rare answers are kept as often as common ones; the rows are the
/// same each time for the same table and budget.
///
/// It is asked before the rows' numbers are made, which are most of what a
/// table takes: gigabytes for one with a column of text.
pub(crate) fn rows_that_fit(t: &Table, a: &Architecture, budget: i64) -> Option<Vec<usize>> {
    let width = t.features.len();
    if budget <= 0 || need_memory(a, t.rows, width) <= budget {
        return None;
    }
    let kept = rows_for(a, width, budget).max(MIN_ROWS);
    (kept < t.rows).then(|| Shares::of(t).pick(t, kept))
}

/// The rows of t a run learned from that left this many out to fit its memory:
/// the ones [`rows_that_fit`] gave it, whatever its budget was. None when it
/// learned from all of them.
pub(crate) fn rows_without(t: &Table, left: usize) -> Option<Vec<usize>> {
    let want = t.rows.checked_sub(left).filter(|_| left > 0)?;
    let shares = Shares::of(t);
    // Every room for rows that makes as many picks the same ones.
    let (mut low, mut high) = (0, t.rows);
    while low < high {
        let kept = low + (high - low) / 2;
        if shares.total(kept) < want {
            low = kept + 1;
        } else {
            high = kept;
        }
    }
    Some(shares.pick(t, low))
}

/// How many rows of a table have each answer.
struct Shares {
    rows: usize,
    /// None when the answers are numbers and nothing to share between.
    count: Option<HashMap<i32, usize>>,
}

impl Shares {
    fn of(t: &Table) -> Shares {
        let count = (!t.y.is_empty()).then(|| {
            let mut count = HashMap::new();
            for &y in &t.y {
                *count.entry(y).or_default() += 1;
            }
            count
        });
        Shares {
            rows: t.rows,
            count,
        }
    }

    /// How many rows an answer that all of them have keeps when `kept` of the
    /// table are.
    fn share(&self, all: usize, kept: usize) -> usize {
        (all * kept / self.rows.max(1)).max(1)
    }

    /// How many rows [`Shares::pick`] gives.
    fn total(&self, kept: usize) -> usize {
        match &self.count {
            Some(count) => count.values().map(|&all| self.share(all, kept)).sum(),
            None => kept,
        }
    }

    /// About `kept` rows of t, lowest first.
    fn pick(&self, t: &Table, kept: usize) -> Vec<usize> {
        let order = Rand::new(Pcg::new(0x6d_656d, t.rows as u64)).perm(t.rows);
        let mut rows: Vec<usize> = match &self.count {
            None => order.into_iter().take(kept).collect(),
            // Each answer keeps its share: the first of its rows in the
            // shuffled order, as many as its share of those kept.
            Some(count) => {
                let mut taken: HashMap<i32, usize> = HashMap::new();
                let first = |&i: &usize| {
                    let y = t.y.get(i).copied().unwrap_or_default();
                    let all = count.get(&y).copied().unwrap_or_default();
                    let taken = taken.entry(y).or_default();
                    let some = *taken < self.share(all, kept);
                    *taken += usize::from(some);
                    some
                };
                order.into_iter().filter(first).collect()
            }
        };
        rows.sort_unstable();
        rows
    }
}

/// Narrows what there is one of for each row to the given rows, in order.
pub(crate) fn narrow<T: Clone>(v: &mut Vec<T>, rows: &[usize]) {
    if !v.is_empty() {
        *v = rows.iter().filter_map(|&i| v.get(i).cloned()).collect();
    }
}

/// Narrows the table to the given rows, in order.
pub(crate) fn keep(t: &mut Table, rows: &[usize]) {
    if !t.x.is_empty() {
        let width = t.features.len();
        let mut x = Vec::with_capacity(rows.len() * width);
        for &i in rows {
            x.extend_from_slice(part(&t.x, i, width));
        }
        t.x = x;
    }
    narrow(&mut t.y, rows);
    narrow(&mut t.v, rows);
    narrow(&mut t.photos, rows);
    narrow(&mut t.when, rows);
    t.rows = rows.len();
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::fmt::Write;

    use mimir_data::table::parse_table;

    use super::*;

    /// Narrows t to the rows that fit and says how many it left out.
    fn fit_memory(t: &mut Table, a: &Architecture, budget: i64) -> usize {
        let Some(rows) = rows_that_fit(t, a, budget) else {
            return 0;
        };
        let left = t.rows - rows.len();
        keep(t, &rows);
        left
    }

    #[test]
    fn a_table_too_big_is_narrowed_to_what_fits() {
        let mut csv = String::from("a,b,answer\n");
        for i in 0..20_000 {
            let answer = if i % 10 == 0 { "yes" } else { "no" };
            writeln!(csv, "{},{},{answer}", i % 97, i % 13).unwrap();
        }
        let parse = || parse_table(csv.as_bytes(), "answer", &HashMap::new(), &[]).unwrap();
        let whole = parse();
        let a = mimir_arch::lookup("table-boost").unwrap();

        let mut fits = parse();
        let need = need_memory(a, whole.rows, whole.features.len());
        assert_eq!((fit_memory(&mut fits, a, need), fits.rows), (0, 20_000));

        let mut small = parse();
        let budget = need_memory(a, 5000, whole.features.len());
        let left = fit_memory(&mut small, a, budget);
        assert_eq!(small.rows + left, 20_000);
        assert!((4900..=5000).contains(&small.rows), "{} rows", small.rows);
        assert_eq!(small.y.len(), small.rows);
        assert_eq!(small.x.len(), small.rows * small.features.len());
        let yes = small.y.iter().filter(|&&y| y == 1).count();
        let share = yes as f64 / small.rows as f64;
        assert!((0.095..=0.105).contains(&share), "{share}");

        let mut again = parse();
        fit_memory(&mut again, a, budget);
        assert_eq!(again.x, small.x);
    }

    /// The rows a run learned from are found again from how many it left out,
    /// for what it could use of the memory then isn't known later.
    #[test]
    fn a_runs_rows_are_found_from_how_many_it_left() {
        // Of an answer that a few rows have, one is kept.
        let answers = ["no", "no", "no", "yes", "yes", "maybe"];
        let mut csv = String::from("a,answer\n");
        for i in 0..1500 {
            let answer = if i % 400 == 7 { "rare" } else { answers[i % 6] };
            writeln!(csv, "{i},{answer}").unwrap();
        }
        let a = mimir_arch::lookup("table-boost").unwrap();
        for target in ["answer", "a"] {
            let t = parse_table(csv.as_bytes(), target, &HashMap::new(), &[]).unwrap();
            assert_eq!(rows_without(&t, 0), None);
            for kept in [10, 11, 500, 900] {
                let budget = need_memory(a, kept, t.features.len());
                let rows = rows_that_fit(&t, a, budget).unwrap();
                assert_eq!(rows_without(&t, t.rows - rows.len()), Some(rows));
            }
        }
    }
}
