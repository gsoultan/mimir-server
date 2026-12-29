// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Rows held to be sorted, grouped or given out.

use std::cmp::Ordering;

use super::cells::{compare, number, Cells};
use super::{Reader, Source, MAX_ROWS};

/// A row held: its cells in one piece of text, which takes about a third
/// of what a string for each would.
pub struct Row {
    text: Box<str>,
    /// Where each cell ends in the text.
    ends: Box<[u32]>,
}

impl Row {
    pub fn new(cells: &[String]) -> Row {
        let mut text = String::with_capacity(cells.iter().map(String::len).sum());
        let ends = cells
            .iter()
            .map(|c| {
                text.push_str(c);
                u32::try_from(text.len()).unwrap_or(u32::MAX)
            })
            .collect();
        Row {
            text: text.into_boxed_str(),
            ends,
        }
    }

    fn get(&self, i: usize) -> Option<&str> {
        let end = usize::try_from(*self.ends.get(i)?).ok()?;
        let start = match i.checked_sub(1) {
            Some(before) => usize::try_from(*self.ends.get(before)?).ok()?,
            None => 0,
        };
        self.text.get(start..end)
    }
}

impl Cells for Row {
    fn raw(&self, i: usize) -> &str {
        self.get(i).unwrap_or("")
    }
}

/// A row held, and what it is sorted by. Go's `held`.
pub struct Held {
    pub row: Row,
    pub n: Option<f64>,
    /// What the result shows, when it isn't the row's own cells.
    pub cells: Option<Vec<String>>,
}

/// Which column says what comes first, and which way.
#[derive(Clone, Copy)]
pub struct By {
    pub col: Option<usize>,
    pub ascending: bool,
}

impl By {
    /// Orders best first: numbers before blanks, highest first unless
    /// ascending; ties stay as they were. Go's `better`.
    pub fn better(&self, a: Option<f64>, b: Option<f64>) -> Ordering {
        match (a, b) {
            (None, None) => Ordering::Equal,
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            (Some(a), Some(b)) if self.ascending => compare(a, b),
            (Some(a), Some(b)) => compare(b, a),
        }
    }

    /// The number a row is sorted by.
    fn of(&self, row: &[String]) -> Option<f64> {
        number(row.cell(Some(self.col?)))
    }

    /// Holds every row `wanted` says yes to, up to [`MAX_ROWS`]. Go's
    /// `hold`.
    pub fn hold(
        &self,
        next: &mut Reader<'_>,
        what: &str,
        wanted: impl Fn(&[String]) -> bool,
    ) -> Result<Vec<Held>, String> {
        let mut out = Vec::new();
        while let Some(row) = next.next()? {
            if !wanted(&row) {
                continue;
            }
            if out.len() >= MAX_ROWS {
                return Err(format!(
                    "A {what} holds up to {MAX_ROWS} rows; use a table, a summary or alerts for more"
                ));
            }
            out.push(Held {
                n: self.of(&row),
                row: Row::new(&row),
                cells: None,
            });
        }
        Ok(out)
    }

    pub fn sort(&self, rows: &mut [Held]) {
        rows.sort_by(|a, b| self.better(a.n, b.n));
    }
}
