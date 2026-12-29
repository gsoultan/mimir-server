// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The rows a model was asked about, to show as a table.

use std::collections::BTreeSet;

use serde::Serialize;

use crate::mcp::toolbox::Found;

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Table {
    dataset: String,
    columns: Vec<String>,
    rows: Vec<Vec<String>>,
    matched: usize,
    kept: usize,
}

/// A number a model answered, as people read one: to the whole number when
/// it is large, else to four digits.
fn number(v: f64) -> String {
    if v == 0.0 || !v.is_finite() {
        return v.to_string();
    }
    let places = 3 - v.abs().log10().floor() as i32;
    let places = usize::try_from(places).unwrap_or(0);
    let text = format!("{v:.places$}");
    if !text.contains('.') {
        return text;
    }
    text.trim_end_matches('0').trim_end_matches('.').to_owned()
}

impl Table {
    pub fn of(found: &Found) -> Table {
        let names = found.rows.iter().flat_map(|r| r.values.keys());
        let names: BTreeSet<&String> = names.collect();
        let row = |r: &crate::mcp::toolbox::Scored| {
            let cell = |name: &&String| r.values.get(*name).cloned().unwrap_or_default();
            let mut cells: Vec<String> = names.iter().map(cell).collect();
            let label = || r.answer.label.clone();
            cells.push(r.answer.value.map_or_else(label, number));
            let chance = r.answer.chance;
            cells.push(chance.map_or_else(String::new, |c| format!("{:.0}%", c * 100.0)));
            cells
        };
        let rows = found.rows.iter().map(row).collect();
        let mut columns: Vec<String> = names.into_iter().cloned().collect();
        columns.extend(["answer".to_owned(), "chance".to_owned()]);
        Table {
            dataset: found.dataset.clone(),
            columns,
            rows,
            matched: found.matched,
            kept: found.kept,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_read_well() {
        for (v, want) in [
            (0.0, "0"),
            (0.012345, "0.01235"),
            (2.5, "2.5"),
            (12.3456, "12.35"),
            (1234567.8, "1234568"),
            (-42.0, "-42"),
        ] {
            assert_eq!(number(v), want);
        }
    }
}
