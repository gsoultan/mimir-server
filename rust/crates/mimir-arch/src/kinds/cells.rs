// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What the kinds that read a table's cells share: finding the column that
//! says who, when or whether, and telling an id from a description.

use std::collections::{HashMap, HashSet};

use mimir_data::dates::parse_date;
use mimir_data::schema::{go_lower, parse_number};

use crate::error::{Error, Result};
use crate::learner::Cells;

/// Something wrong with the table that whoever made it can mend.
pub(super) fn table_error<T>(m: impl Into<String>) -> Result<T> {
    Err(Error::Table(m.into()))
}

/// Whether v means yes.
pub(super) fn is_yes(v: &str) -> bool {
    matches!(
        go_lower(v.trim()).as_str(),
        "yes" | "y" | "true" | "t" | "1"
    )
}

/// How cells spell yes and no.
pub(super) fn yes_no_labels(cells: &[impl AsRef<str>]) -> (String, String) {
    let (mut yes, mut no) = ("yes", "no");
    for v in cells {
        match go_lower(v.as_ref()).as_str() {
            "yes" | "y" | "true" | "t" => yes = v.as_ref(),
            "no" | "n" | "false" | "f" => no = v.as_ref(),
            _ => {}
        }
    }
    (yes.to_owned(), no.to_owned())
}

/// Whether every filled cell is a yes or a no.
pub(super) fn yes_no(cells: &[impl AsRef<str>]) -> bool {
    cells.iter().all(|v| {
        matches!(
            go_lower(v.as_ref()).as_str(),
            "" | "yes" | "no" | "y" | "n" | "true" | "false" | "t" | "f"
        )
    })
}

/// The cells with something in them.
fn filled(cells: &[impl AsRef<str>]) -> impl Iterator<Item = &str> {
    cells.iter().map(AsRef::as_ref).filter(|v| !v.is_empty())
}

/// Whether every filled cell is a number, and some are.
pub(super) fn numbers(cells: &[impl AsRef<str>]) -> bool {
    let mut filled = filled(cells).peekable();
    filled.peek().is_some() && filled.all(|v| parse_number(v).is_some())
}

/// Whether nine in ten filled cells, of the first 200, and at least one,
/// are dates.
pub(super) fn dates(cells: &[impl AsRef<str>]) -> bool {
    let (mut n, mut ok) = (0, 0);
    for v in filled(cells) {
        n += 1;
        if n > 200 {
            break;
        }
        ok += usize::from(parse_date(v).is_some());
    }
    n > 0 && ok * 10 >= n * 9
}

/// The distinct filled cells, most common first.
pub(super) fn index(cells: &[impl AsRef<str>]) -> Vec<String> {
    let mut count: HashMap<&str, usize> = HashMap::new();
    for v in filled(cells) {
        *count.entry(v).or_default() += 1;
    }
    let mut out: Vec<(&str, usize)> = count.into_iter().collect();
    out.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
    out.into_iter().map(|(v, _)| v.to_owned()).collect()
}

/// How many distinct filled cells there are.
pub(super) fn distinct(cells: &[impl AsRef<str>]) -> usize {
    filled(cells).collect::<HashSet<_>>().len()
}

/// Whether cells name each row apart, as an id or a name does: words,
/// nearly all different. Such a column says nothing a model can carry over
/// to a new row.
pub(super) fn id_like(cells: &[impl AsRef<str>]) -> bool {
    if numbers(cells) {
        return false;
    }
    let filled = filled(cells).count();
    filled >= 20 && distinct(cells) as f64 >= 0.9 * filled as f64
}

/// The first of the columns at idx whose name holds one of words, without
/// regard to case.
pub(super) fn pick(header: &[String], idx: &[usize], words: &[&str]) -> Option<usize> {
    idx.iter().copied().find(|&j| {
        let name = go_lower(header.get(j).map_or("", String::as_str));
        words.iter().any(|w| name.contains(w))
    })
}

impl Cells {
    /// The columns other than skip that describe a row, leaving out ids
    /// and names.
    pub(super) fn situation(&self, skip: &[usize]) -> Vec<usize> {
        (0..self.header.len())
            .filter(|j| !skip.contains(j) && !id_like(&self.column(*j)))
            .collect()
    }

    /// The rows' places, oldest first when one of the columns at idx holds
    /// dates, and as they come otherwise.
    pub(super) fn by_date(&self, idx: &[usize]) -> Vec<usize> {
        let mut out: Vec<usize> = (0..self.rows.len()).collect();
        for &j in idx {
            let cells = self.column(j);
            if dates(&cells) {
                // One that can't be read comes before all others.
                let at: Vec<_> = cells
                    .iter()
                    .map(|v| parse_date(v).map(|t| (t.unix(), t.nsec)))
                    .collect();
                out.sort_by_key(|&i| at.get(i).copied().flatten());
                break;
            }
        }
        out
    }
}

/// The chance a random positive scores above a random negative: 0.5 is
/// guessing and 1 is always right.
pub(super) fn auc(score: &[f64], pos: &[bool]) -> f64 {
    let mut by: Vec<(f64, bool)> = score.iter().copied().zip(pos.iter().copied()).collect();
    by.sort_by(|a, b| a.0.total_cmp(&b.0));
    let (mut ranks, mut np, mut nn) = (0.0, 0.0, 0.0);
    let mut i = 0;
    for same in by.chunk_by(|a, b| a.0 == b.0) {
        // The average rank of those that tie, from 1.
        let rank = (2 * i + same.len() + 1) as f64 / 2.0;
        i += same.len();
        let yes = same.iter().filter(|(_, p)| *p).count() as f64;
        ranks += rank * yes;
        np += yes;
        nn += same.len() as f64 - yes;
    }
    if np == 0.0 || nn == 0.0 {
        return 0.0;
    }
    (ranks - np * (np + 1.0) / 2.0) / (np * nn)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cells(v: &[&str]) -> Vec<String> {
        v.iter().map(|v| (*v).to_owned()).collect()
    }

    #[test]
    fn tells_what_a_column_holds() {
        assert!(numbers(&cells(&["1", "", "2.5"])) && !numbers(&cells(&["", ""])));
        assert!(dates(&cells(&["2024-01-31", ""])) && !dates(&cells(&["blue"])));
        assert!(yes_no(&cells(&["Yes", "n", ""])) && !yes_no(&cells(&["maybe"])));
        assert_eq!(
            index(&cells(&["b", "a", "b", "", "a", "c"])),
            ["a", "b", "c"]
        );
        let ids: Vec<String> = (0..30).map(|i| format!("C-{i}")).collect();
        assert!(id_like(&ids) && !id_like(&cells(&["web", "app"])));
        let header = cells(&["Order", "Customer name"]);
        assert_eq!(pick(&header, &[0, 1], &["client", "customer"]), Some(1));
    }

    #[test]
    fn scores_a_ranking() {
        assert_eq!(
            auc(&[0.1, 0.4, 0.35, 0.8], &[false, false, true, true]),
            0.75
        );
        assert_eq!(auc(&[1.0, 1.0], &[true, false]), 0.5);
        assert_eq!(auc(&[1.0], &[true]), 0.0);
    }
}
