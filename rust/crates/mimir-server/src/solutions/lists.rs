// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The lists a solution keeps besides its rows (internal/api's
//! solutionlists.go): read for a run or a try, and their rows added under
//! the solution's own.

use std::collections::HashMap;
use std::sync::Arc;

use serde_json::Value;

use super::cond::eq_fold;
use super::plan::{list_key, normal};
use super::steps::{arr, s};
use crate::csv::{self, Read, Reader};

/// Go's `maxListRows`.
pub const MAX_LIST_ROWS: usize = 1_000_000;

/// The column that says which list a row came from.
const COL_ROW_KIND: &str = "Kind";

/// Another list as read for one run or try: Go's `extraList`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct List {
    pub name: String,
    pub header: Vec<String>,
    pub rows: Vec<Vec<String>>,
}

/// A solution's lists, by [`list_key`].
pub type Lists = HashMap<String, Arc<List>>;

impl List {
    /// The column called `name`, case and spacing aside. Go's `col`.
    pub fn col(&self, name: &str) -> Option<usize> {
        let name = name.trim();
        if name.is_empty() {
            return None;
        }
        let same = |c: &String| eq_fold(c.trim(), name);
        self.header.iter().position(same).or_else(|| {
            let like = normal(name);
            self.header.iter().position(|c| normal(c) == like)
        })
    }

    /// A list read from its CSV; the error is for people, without its
    /// point. Go's `readList`.
    pub fn read(name: &str, b: &[u8]) -> Result<List, String> {
        let mut r = Reader::new(b);
        r.lazy_quotes = true;
        let Read::Record(mut header) = r.read() else {
            return Err(format!("{name} has no header row"));
        };
        if let Some(first) = header.first_mut() {
            if let Some(rest) = first.strip_prefix('\u{feff}') {
                *first = rest.to_owned();
            }
        }
        for h in &mut header {
            *h = h.trim().to_owned();
        }
        let mut rows = Vec::new();
        loop {
            match r.read() {
                Read::End => break,
                Read::Broken(_) => continue,
                Read::Record(_) if rows.len() >= MAX_LIST_ROWS => {
                    return Err(format!("{name} has more than {MAX_LIST_ROWS} rows"))
                }
                Read::Record(row) => rows.push(row),
            }
        }
        Ok(List {
            name: name.to_owned(),
            header,
            rows,
        })
    }
}

/// The rows of the lists the steps add under `rows`, a CSV with a header.
/// Columns are matched by name; one only some lists have is empty in the
/// others' rows. With any kind set, a Kind column says where each row came
/// from. The error is for people, without its point. Go's `unionRows`.
pub fn union_rows(rows: Vec<u8>, steps: &Value, lists: &Lists) -> Result<Vec<u8>, String> {
    let adds = arr(steps, "adds");
    if adds.is_empty() {
        return Ok(rows);
    }
    let main = List::read("The list", &rows)?;
    drop(rows);
    let main_kind = s(steps, "main_kind").trim().to_owned();
    let mut out = main.header.clone();
    let mut parts: Vec<(&List, String)> = Vec::with_capacity(adds.len());
    for a in adds {
        let name = s(a, "list");
        let Some(l) = lists.get(&list_key(&name)) else {
            return Err(format!(
                "there's no list called {} to add rows from",
                crate::text::go_quote(&name)
            ));
        };
        for h in &l.header {
            let n = normal(h);
            if !n.is_empty() && !out.iter().any(|o| normal(o) == n) {
                out.push(h.clone());
            }
        }
        parts.push((l, s(a, "kind").trim().to_owned()));
    }
    let marked = !main_kind.is_empty() || parts.iter().any(|(_, k)| !k.is_empty());
    let is_kind = |h: &String| normal(h) == normal(COL_ROW_KIND);
    if marked && !out.iter().any(is_kind) {
        out.push(COL_ROW_KIND.to_owned());
    }
    let kind_at = out.iter().position(is_kind).filter(|_| marked);
    let own = main.header.len();
    let mut text = String::new();
    csv::write_record(&mut text, &out);
    // Columns past the list's own have no cell to keep.
    let fill = |at: usize, cell: &str| at >= own || cell.is_empty();
    let mut put = |row: &[String], from: &[Option<usize>], kind: &str| {
        let cells = from.iter().enumerate().map(|(i, j)| {
            let cell = j.and_then(|j| row.get(j)).map_or("", String::as_str);
            if kind_at == Some(i) && fill(i, cell) {
                kind
            } else {
                cell
            }
        });
        csv::write_cells(&mut text, cells);
    };
    let from: Vec<Option<usize>> = (0..out.len()).map(|i| (i < own).then_some(i)).collect();
    for row in &main.rows {
        put(row, &from, &main_kind);
    }
    let mut n = main.rows.len();
    for (l, kind) in &parts {
        let from: Vec<Option<usize>> = out.iter().map(|h| l.col(h)).collect();
        for row in &l.rows {
            n += 1;
            if n > MAX_LIST_ROWS * 2 {
                return Err(format!(
                    "the lists together have more than {} rows",
                    MAX_LIST_ROWS * 2
                ));
            }
            put(row, &from, kind);
        }
    }
    Ok(text.into_bytes())
}
