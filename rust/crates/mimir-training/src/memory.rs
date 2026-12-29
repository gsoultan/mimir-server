// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! How much memory a run takes, and narrowing a table to what fits (Go's
//! memplan.go).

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

/// Narrows t to the rows a run of kind a can learn from in budget bytes,
/// when all of them would take more, and says how many it left out. Each
/// answer keeps its share of the rows, so rare answers are kept as often
/// as common ones; the rows are the same each time for the same table and
/// budget.
pub fn fit_memory(t: &mut Table, a: &Architecture, budget: i64) -> usize {
    let width = t.features.len();
    if budget <= 0 || need_memory(a, t.rows, width) <= budget {
        return 0;
    }
    let kept = rows_for(a, width, budget).max(MIN_ROWS);
    if kept >= t.rows {
        return 0;
    }
    let order = Rand::new(Pcg::new(0x6d_656d, t.rows as u64)).perm(t.rows);
    let mut rows: Vec<usize> = if t.y.is_empty() {
        order.into_iter().take(kept).collect()
    } else {
        // Each answer keeps its share: the first of its rows in the
        // shuffled order, as many as its share of those kept.
        let mut count: HashMap<i32, usize> = HashMap::new();
        for &y in &t.y {
            *count.entry(y).or_default() += 1;
        }
        let mut taken: HashMap<i32, usize> = HashMap::new();
        order
            .into_iter()
            .filter(|&i| {
                let y = t.y.get(i).copied().unwrap_or_default();
                let all = count.get(&y).copied().unwrap_or_default();
                let taken = taken.entry(y).or_default();
                let some = *taken < (all * kept / t.rows).max(1);
                *taken += usize::from(some);
                some
            })
            .collect()
    };
    rows.sort_unstable();
    let left = t.rows - rows.len();
    keep(t, &rows);
    left
}

/// Narrows the table to the given rows, in order.
pub(crate) fn keep(t: &mut Table, rows: &[usize]) {
    fn some<T: Clone>(v: &mut Vec<T>, rows: &[usize]) {
        if !v.is_empty() {
            *v = rows.iter().filter_map(|&i| v.get(i).cloned()).collect();
        }
    }
    let width = t.features.len();
    let mut x = Vec::with_capacity(rows.len() * width);
    for &i in rows {
        x.extend_from_slice(part(&t.x, i, width));
    }
    t.x = x;
    some(&mut t.y, rows);
    some(&mut t.v, rows);
    some(&mut t.photos, rows);
    some(&mut t.when, rows);
    t.rows = rows.len();
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::fmt::Write;

    use mimir_data::table::parse_table;

    use super::*;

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
}
