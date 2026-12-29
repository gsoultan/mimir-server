// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The best items for each id by a number, and the names shown beside ids
//! and items.

use std::collections::HashMap;

use serde_json::{Map, Value};

use super::cells::{number, Cells};
use super::held::By;
use super::ready::{Checking, Columns};
use super::{stream, Reader, Shaped, Source, MAX_ROWS};
use crate::solutions::cond::eq_fold;

pub const RANK: &str = "Rank";

/// How many items each id gets when it isn't said.
pub const TOP: usize = 3;

/// How many items each id gets.
pub fn top(c: &Checking<'_>) -> usize {
    usize::try_from(c.r.top)
        .ok()
        .filter(|n| *n > 0)
        .unwrap_or(TOP)
}

/// Adds the columns that hold each id's and each item's name to `header`,
/// as the result's last, and says in the notes what they are called. A
/// name `header` already has gets " name" after it, so no two columns share
/// one. Go's `nameHeader`.
pub fn name_header(
    cols: &Columns,
    header: &mut Vec<String>,
    item_name: Option<&str>,
) -> Map<String, Value> {
    let mut notes = Map::new();
    let key_name = cols.key_name.map(|i| cols.name(i));
    for (note, name) in [("key_name", key_name), ("item_name", item_name)] {
        let Some(name) = name.filter(|n| !n.is_empty()) else {
            continue;
        };
        let mut name = name.to_owned();
        while header.iter().any(|h| eq_fold(h, &name)) {
            name.push_str(" name");
        }
        notes.insert(note.into(), name.as_str().into());
        header.push(name);
    }
    notes
}

/// The notes, unless there are none.
pub fn notes_of(notes: Map<String, Value>) -> Option<Value> {
    (!notes.is_empty()).then_some(Value::Object(notes))
}

pub struct Best {
    key: usize,
    item: usize,
    by: By,
    item_name: Option<usize>,
    top: usize,
}

/// One item of an id.
struct Pick {
    item: String,
    /// What it is picked by, as written and as a number.
    by: String,
    n: Option<f64>,
    name: String,
}

/// An id, its name and its best items so far, the best first.
struct Id {
    id: String,
    name: String,
    best: Vec<Pick>,
}

impl Best {
    pub fn new(c: &Checking<'_>, key: usize) -> Result<Best, String> {
        Ok(Best {
            key,
            item: c.find.need(&c.r.item, "with what to recommend")?,
            by: c.need_by("to pick the best by")?,
            item_name: c.find.any(&c.r.item_name, "with each item's name")?,
            top: top(c),
        })
    }

    /// Keeps an item among an id's best if it is one of them; of the same
    /// number, the first stays first.
    fn keep(&self, best: &mut Vec<Pick>, row: &[String]) {
        let by = row.cell(self.by.col);
        let n = number(by);
        let at = best.partition_point(|p| self.by.better(p.n, n).is_le());
        if at >= self.top {
            return;
        }
        best.truncate(self.top - 1);
        best.insert(
            at,
            Pick {
                item: row.cell(Some(self.item)).to_owned(),
                by: by.to_owned(),
                n,
                name: row.cell(self.item_name).to_owned(),
            },
        );
    }

    pub fn apply<'a>(&self, cols: &Columns, mut next: Reader<'a>) -> Result<Shaped<'a>, String> {
        let mut at: HashMap<String, usize> = HashMap::new();
        let mut ids: Vec<Id> = Vec::new();
        while let Some(row) = next.next()? {
            let id = row.cell(Some(self.key));
            if id.is_empty() {
                continue;
            }
            let i = match at.get(id) {
                Some(&i) => i,
                None => {
                    if ids.len() >= MAX_ROWS {
                        return Err(format!("Recommendations are for up to {MAX_ROWS} ids"));
                    }
                    ids.push(Id {
                        id: id.to_owned(),
                        name: String::new(),
                        best: Vec::new(),
                    });
                    *at.entry(id.to_owned()).or_insert(ids.len() - 1)
                }
            };
            if let Some(of) = ids.get_mut(i) {
                if of.name.is_empty() {
                    row.cell(cols.key_name).clone_into(&mut of.name);
                }
                self.keep(&mut of.best, &row);
            }
        }
        drop(at);
        let by = self.by.col.map_or("", |i| cols.name(i));
        let header = [cols.name(self.key), RANK, cols.name(self.item), by];
        let mut header: Vec<String> = header.map(str::to_owned).into();
        let notes = name_header(cols, &mut header, self.item_name.map(|i| cols.name(i)));
        let (with_key, with_item) = (cols.key_name.is_some(), self.item_name.is_some());
        let rows = ids.into_iter().flat_map(move |Id { id, name, best }| {
            (1_usize..).zip(best).map(move |(rank, p)| {
                let mut row = vec![id.clone(), rank.to_string(), p.item, p.by];
                if with_key {
                    row.push(name.clone());
                }
                if with_item {
                    row.push(p.name);
                }
                row
            })
        });
        Ok(Shaped {
            header,
            rows: stream(rows),
            key: Some(0),
            notes: notes_of(notes),
        })
    }
}
