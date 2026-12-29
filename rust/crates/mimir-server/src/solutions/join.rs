// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! "Add columns from another list": a lookup brings columns of another list
//! into each row, matched by a key column, before any question is asked. The
//! list is read once for a run, held in memory and indexed by its key.
//!
//! A row may match any number of the list's rows, all of them when there is
//! no key. What many rows bring is worked out once, with the index, so that
//! a row looked up walks through [`FEW`] of them at most.

use std::cell::OnceCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use super::calc::round_cell;
use super::cond::{eq_fold, go_lower, norm_word, parse_number};
use super::plan::Join;
use super::List;
use crate::connections::fetch::MAX_COLUMNS;
use crate::files;

const MAX_LOOKUP_ROWS: usize = 1_000_000;

/// How many rows a key may have for what they bring to be worked out for
/// each row that asks.
const FEW: usize = 16;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Several {
    First,
    Sum,
    Avg,
    Count,
    Min,
    Max,
}

/// What a list has for a key.
#[derive(Debug)]
enum Found {
    /// The rows with it.
    Rows(Vec<u32>),
    /// What they bring, when there are more than [`FEW`].
    Cells(Vec<String>),
}

/// What a list has, by key.
type Index = HashMap<String, Found>;

/// What a lookup reads of its list.
#[derive(Debug)]
struct Reads {
    /// The row's column the list is matched by, and the list's; none when
    /// every row takes the whole list.
    key: Option<(usize, usize)>,
    list: Arc<List>,
    bring: Vec<usize>,
    several: Several,
}

/// A lookup ready to answer rows.
#[derive(Clone, Debug)]
pub struct Lookup {
    pub name: String,
    reads: Arc<Reads>,
    /// Made once, before the first row is looked up.
    index: Rc<OnceCell<Index>>,
    /// The columns it brings, by their names in the list.
    pub names: Vec<String>,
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
    /// A lookup made ready for rows whose columns are `known`, or why it can't
    /// be. The first `own` of those are the rows' own, the others what the
    /// lookups before it bring.
    pub fn new(l: &Join, known: &[String], own: usize, list: &Arc<List>) -> Result<Lookup, String> {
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
        let brought = known.len().saturating_sub(own);
        if brought.saturating_add(l.bring.len()) > MAX_COLUMNS {
            return Err(format!(
                "{name}: bring in at most {MAX_COLUMNS} columns from other lists"
            ));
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
        let reads = Reads {
            key,
            list: list.clone(),
            bring,
            several,
        };
        Ok(Lookup {
            name: name.to_owned(),
            reads: Arc::new(reads),
            index: Rc::default(),
            names,
            drop,
        })
    }

    /// Reads the list by its key, away from the core when it is long.
    pub async fn prepare(&self) {
        if self.index.get().is_some() {
            return;
        }
        let reads = self.reads.clone();
        let made = files::work(reads.work(), move || reads.index()).await;
        let _ = self.index.set(made);
    }

    /// What the lookup brings into `row`, and whether the list has a row for
    /// it.
    pub fn cells(&self, row: &[String]) -> (Vec<String>, bool) {
        let key = match self.reads.key {
            Some((mine, _)) => row.get(mine).map(|c| norm_word(c)),
            None => Some(String::new()),
        };
        let index = self.index.get_or_init(|| self.reads.index());
        match key.and_then(|k| index.get(&k)) {
            Some(Found::Rows(rows)) => (self.reads.cells(rows), true),
            Some(Found::Cells(cells)) => (cells.clone(), true),
            None => {
                let none = match self.reads.several {
                    Several::Count => "0",
                    _ => "",
                };
                (vec![none.to_owned(); self.names.len()], false)
            }
        }
    }
}

impl Reads {
    /// About how much work the index is, as reading this many bytes.
    fn work(&self) -> usize {
        let row = self.bring.len().saturating_mul(20).saturating_add(100);
        self.list.rows.len().saturating_mul(row)
    }

    /// The list by its key. Without one all its rows have the same: "".
    fn index(&self) -> Index {
        let rows = &self.list.rows;
        let mut out = Index::with_capacity(self.key.map_or(1, |_| rows.len()));
        for (i, r) in rows.iter().enumerate() {
            let key = match self.key {
                Some((_, theirs)) => r.get(theirs).map(|c| norm_word(c)),
                None => Some(String::new()),
            };
            let (Some(key), Ok(i)) = (key, u32::try_from(i)) else {
                continue;
            };
            let found = out.entry(key).or_insert_with(|| Found::Rows(Vec::new()));
            if let Found::Rows(rows) = found {
                rows.push(i);
            }
        }
        for found in out.values_mut() {
            if let Found::Rows(rows) = found {
                if rows.len() > FEW {
                    *found = Found::Cells(self.cells(rows));
                }
            }
        }
        out
    }

    /// What the rows found bring.
    fn cells(&self, found: &[u32]) -> Vec<String> {
        self.bring.iter().map(|b| self.cell(found, *b)).collect()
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

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    /// `n` visits of two shops, one after the other, and one of a third.
    fn visits(n: usize) -> Arc<List> {
        let visit = |i: usize| {
            let shop = if i % 2 == 0 { "North" } else { "South " };
            let sold = if i % 5 == 0 {
                String::new()
            } else {
                i.to_string()
            };
            vec![shop.to_owned(), sold, format!("note {i}")]
        };
        let mut rows: Vec<Vec<String>> = (0..n).map(visit).collect();
        rows.push(vec!["East".to_owned(), "7".to_owned()]);
        Arc::new(List {
            name: "Visits".to_owned(),
            header: ["Shop", "Sold", "Note"].map(String::from).to_vec(),
            rows,
        })
    }

    fn lookup(list: &Arc<List>, by: &str, several: &str) -> Lookup {
        let join = Join {
            list: "Visits".to_owned(),
            column: by.to_owned(),
            bring: vec!["Sold".to_owned(), "Note".to_owned()],
            several: several.to_owned(),
            ..Join::default()
        };
        Lookup::new(&join, &["shop".to_owned()], 1, list).unwrap()
    }

    fn brings(l: &Lookup, shop: &str) -> Vec<String> {
        let (cells, found) = l.cells(&[shop.to_owned()]);
        assert!(found);
        cells
    }

    /// The most rows of the list that one row looked up walks through.
    fn walks(l: &Lookup) -> usize {
        let index = l.index.get().unwrap();
        let rows = index.values().map(|found| match found {
            Found::Rows(rows) => rows.len(),
            Found::Cells(_) => 0,
        });
        rows.max().unwrap_or(0)
    }

    #[test]
    fn what_many_rows_bring_is_worked_out_once() {
        kinetio::block_on(async {
            for n in [10, 2 * FEW, 2 * FEW + 2, 3000] {
                let list = visits(n);
                // The shop called North has every other visit from the first.
                let sold = || (0..n).step_by(2).filter(|i| i % 5 != 0);
                let (count, sum) = (sold().count(), sold().sum::<usize>());
                let most = sold().max().unwrap();
                #[allow(clippy::cast_precision_loss)]
                let average = round_cell(sum as f64 / count as f64);
                for (several, one, all) in [
                    ("first", String::new(), "note 0".to_owned()),
                    ("count", count.to_string(), (n / 2).to_string()),
                    ("sum", sum.to_string(), String::new()),
                    ("avg", average, String::new()),
                    ("min", "2".to_owned(), String::new()),
                    ("max", most.to_string(), String::new()),
                ] {
                    let l = lookup(&list, "shop", several);
                    l.prepare().await;
                    assert_eq!(brings(&l, " NORTH"), [one, all], "{several} of {n}");
                    assert!(walks(&l) <= FEW, "{several} of {n}");
                    assert!(!l.cells(&["West".to_owned()]).1);
                }
            }
        });
    }

    #[test]
    fn without_a_key_the_whole_list_is_walked_once() {
        kinetio::block_on(async {
            for n in [3, FEW, 3000] {
                let list = visits(n);
                let sold = || (0..n).filter(|i| i % 5 != 0);
                let l = lookup(&list, "", "sum");
                l.prepare().await;
                let sum = sold().sum::<usize>() + 7;
                assert_eq!(brings(&l, "any"), [sum.to_string(), String::new()]);
                assert!(walks(&l) <= FEW);
                let l = lookup(&list, "", "count");
                l.prepare().await;
                let counts = [sold().count() + 1, n].map(|n| n.to_string());
                assert_eq!(brings(&l, ""), counts);
            }
            let none = Arc::new(List {
                rows: Vec::new(),
                ..List::clone(&visits(1))
            });
            let count = lookup(&none, "", "count").cells(&[]);
            assert_eq!(count, (vec!["0".to_owned(); 2], false));
            let first = lookup(&none, "", "first").cells(&[]);
            assert_eq!(first, (vec![String::new(); 2], false));
        });
    }

    #[test]
    fn lookups_bring_no_more_columns_than_a_table_has() {
        let list = visits(1);
        let mut join = Join {
            list: "Visits".to_owned(),
            bring: vec!["Sold".to_owned(); MAX_COLUMNS - 3],
            ..Join::default()
        };
        // Two of the four are the rows' own, whatever a lookup brings.
        let known = ["Shop", "Name", "Town", "Region"].map(String::from);
        let why = |join: &Join, own| Lookup::new(join, &known, own, &list).err();
        assert_eq!(why(&join, 2), None);
        join.bring.extend(["Note".to_owned(), "Sold".to_owned()]);
        let words = "Visits: bring in at most 1001 columns from other lists";
        assert_eq!(why(&join, 2).as_deref(), Some(words));
        assert_eq!(why(&join, 4), None);
    }
}
