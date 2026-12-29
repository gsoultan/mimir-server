// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! "Add columns from another list" (internal/api's solutionlookup.go): a
//! lookup brings columns of another list into each row, matched by a key
//! column, before any question is asked. The list is read once for a run,
//! held in memory and indexed by its key.

use std::cell::OnceCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use super::calc::round_cell;
use super::cond::{eq_fold, go_lower, norm_word, parse_number};
use super::plan::Join;
use super::List;

/// Go's `maxLookupRows`.
const MAX_LOOKUP_ROWS: usize = 1_000_000;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Several {
    First,
    Sum,
    Avg,
    Count,
    Min,
    Max,
}

/// The rows of a list by the key they are looked up by.
type Index = HashMap<String, Vec<u32>>;

/// A lookup ready to answer rows: Go's `lookupPlan`.
#[derive(Clone, Debug)]
pub struct Lookup {
    pub name: String,
    /// The row's column the list is matched by, and the list's; none when
    /// every row takes the whole list.
    key: Option<(usize, usize)>,
    list: Arc<List>,
    /// Made once, before the first row is looked up.
    index: Rc<OnceCell<Arc<Index>>>,
    bring: Vec<usize>,
    /// The columns it brings, by their names in the list.
    pub names: Vec<String>,
    several: Several,
    /// Leaves out a row the list has nothing for.
    pub drop: bool,
}

fn or<'a>(a: &'a str, b: &'a str) -> &'a str {
    if a.is_empty() {
        b
    } else {
        a
    }
}

impl Lookup {
    /// Go's `newLookup`: a lookup made ready for rows whose columns are
    /// `known`, or why it can't be.
    pub fn new(l: &Join, known: &[String], list: &Arc<List>) -> Result<Lookup, String> {
        let name = or(l.list.trim(), "another list");
        let several = match or(&go_lower(&l.several), "first") {
            "first" => Several::First,
            "sum" => Several::Sum,
            "avg" => Several::Avg,
            "count" => Several::Count,
            "min" => Several::Min,
            "max" => Several::Max,
            _ => {
                return Err(format!(
                    "{name}: when several rows match, take the first, sum, avg, count, min or max"
                ))
            }
        };
        let drop = match go_lower(&l.none).as_str() {
            "" | "empty" => false,
            "drop" => true,
            _ => {
                return Err(format!(
                    "{name}: when no row matches, leave it empty or drop the row"
                ))
            }
        };
        if list.rows.len() > MAX_LOOKUP_ROWS {
            return Err(format!("{name} has more than {MAX_LOOKUP_ROWS} rows"));
        }
        let at = |cols: &[String], c: &str| cols.iter().position(|k| eq_fold(k, c.trim()));
        let col = l.column.trim();
        let mut key = None;
        if !col.is_empty() {
            let Some(mine) = at(known, col) else {
                return Err(format!(
                    "{name}: there's no column called {col} in your list"
                ));
            };
            let Some(theirs) = at(&list.header, or(l.list_column.trim(), col)) else {
                return Err(format!(
                    "{name} has no column called {} to match with",
                    or(&l.list_column, col)
                ));
            };
            key = Some((mine, theirs));
        }
        if l.bring.is_empty() {
            return Err(format!("{name}: pick at least one column to bring in"));
        }
        let (mut bring, mut names) = (Vec::new(), Vec::new());
        for b in &l.bring {
            let Some((i, h)) = at(&list.header, b).and_then(|i| Some((i, list.header.get(i)?)))
            else {
                return Err(format!("{name} has no column called {b}"));
            };
            bring.push(i);
            names.push(h.clone());
        }
        Ok(Lookup {
            name: name.to_owned(),
            key,
            list: list.clone(),
            index: Rc::default(),
            bring,
            names,
            several,
            drop,
        })
    }

    /// Reads the list by its key, away from the core when it is long.
    pub async fn prepare(&self) {
        let Some((_, theirs)) = self.key.filter(|_| self.index.get().is_none()) else {
            return;
        };
        let list = self.list.clone();
        // About as much work as reading this many bytes.
        let size = list.rows.len().saturating_mul(100);
        let made = crate::files::work(size, move || Arc::new(index(&list, theirs))).await;
        let _ = self.index.set(made);
    }

    /// What the lookup brings into `row`, and whether the list has a row
    /// for it. Go's `cells`.
    pub fn cells(&self, row: &[String]) -> (Vec<String>, bool) {
        let all: Vec<u32>;
        let found: &[u32] = match self.key {
            None => {
                all = (0..u32::try_from(self.list.rows.len()).unwrap_or(u32::MAX)).collect();
                &all
            }
            Some((mine, theirs)) => {
                let index = self
                    .index
                    .get_or_init(|| Arc::new(index(&self.list, theirs)));
                row.get(mine)
                    .and_then(|c| index.get(&norm_word(c)))
                    .map_or(&[], Vec::as_slice)
            }
        };
        if found.is_empty() {
            let none = if self.several == Several::Count {
                "0"
            } else {
                ""
            };
            return (vec![none.to_owned(); self.bring.len()], false);
        }
        (
            self.bring.iter().map(|b| self.cell(found, *b)).collect(),
            true,
        )
    }

    /// The list's column `b` over the rows found.
    fn cell(&self, found: &[u32], b: usize) -> String {
        let cell = |r: &u32| {
            let row = usize::try_from(*r).ok().and_then(|r| self.list.rows.get(r));
            row.and_then(|r| r.get(b)).map_or("", |c| c.trim())
        };
        if self.several == Several::First {
            return found.first().map_or("", cell).to_owned();
        }
        let filled = found.iter().map(cell).filter(|c| !c.is_empty());
        if self.several == Several::Count {
            return filled.count().to_string();
        }
        let (mut n, mut sum, mut lo, mut hi) = (0.0, 0.0, f64::INFINITY, f64::NEG_INFINITY);
        for v in filled.filter_map(parse_number) {
            n += 1.0;
            sum += v;
            lo = lo.min(v);
            hi = hi.max(v);
        }
        if n == 0.0 {
            return String::new();
        }
        round_cell(match self.several {
            Several::Sum => sum,
            Several::Avg => sum / n,
            Several::Min => lo,
            _ => hi,
        })
    }
}

fn index(list: &List, key: usize) -> Index {
    let mut out = Index::with_capacity(list.rows.len());
    for (i, r) in list.rows.iter().enumerate() {
        if let (Some(k), Ok(i)) = (r.get(key), u32::try_from(i)) {
            out.entry(norm_word(k)).or_default().push(i);
        }
    }
    out
}
