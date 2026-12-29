// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What to offer at each visit of a plan: what the customer reorders, and
//! what similar ones have that they don't.

use std::collections::HashMap;

use super::alike::Asked;
use super::cells::{Cells, Ticks};
use super::held::Held;
use super::ready::Columns;
use super::similar::{Item, Similar};
use crate::solutions::calc::round_cell;
use crate::solutions::cond::norm_word;

const REORDER: &str = "Reorder";
const TRY: &str = "Try too";

impl Similar {
    /// The columns a plan adds with what to offer.
    pub fn offer_header(&self) -> Vec<String> {
        let reorder = self.reorder.map(|_| REORDER.to_owned());
        reorder.into_iter().chain([TRY.to_owned()]).collect()
    }

    /// Makes a plan's rows one visit for each id, put first by the sum of
    /// its rows' numbers, and adds what to offer at it. `by` is the column
    /// that says which rows come first. Go's `withOffers`.
    pub fn offers(
        &self,
        cols: &Columns,
        by: Option<usize>,
        rows: Vec<Held>,
        ticks: &mut Ticks<'_>,
    ) -> Result<Vec<Held>, String> {
        let found = self.found(rows.iter().map(|h| &h.row), ticks)?;
        let mut at: HashMap<String, usize> = HashMap::new();
        let mut out: Vec<(Held, bool)> = Vec::new();
        for h in rows {
            let id = norm_word(h.row.cell(Some(self.key)));
            // Rows with no id stay a visit each.
            match at.get(&id).and_then(|i| out.get_mut(*i)) {
                Some((visit, merged)) if !id.is_empty() => {
                    if let Some(n) = h.n {
                        visit.n = Some(visit.n.unwrap_or(0.0) + n);
                    }
                    *merged = true;
                }
                _ => {
                    at.insert(id, out.len());
                    out.push((h, false));
                }
            }
        }
        // A visit of several rows shows their sum, and no one row's why.
        let by_at = cols.keep.place(by);
        let why_at = by.and_then(|by| {
            let why = format!("{} why", cols.name(by));
            let col = cols.names.iter().position(|c| *c == why);
            cols.keep.place(col)
        });
        let visits = out.into_iter().map(|(mut h, merged)| {
            let mut cells = h.cells.take().unwrap_or_else(|| cols.keep.copy(&h.row));
            if merged {
                if let (Some(c), Some(n)) = (by_at.and_then(|i| cells.get_mut(i)), h.n) {
                    *c = round_cell(n);
                }
                if let Some(c) = why_at.and_then(|i| cells.get_mut(i)) {
                    c.clear();
                }
            }
            let id = norm_word(h.row.cell(Some(self.key)));
            let asked = found.at.get(&id).and_then(|i| found.asked.get(*i));
            let (reorder, new) = match asked {
                Some(a) => self.offer(a, &found.items),
                None => Default::default(),
            };
            if self.reorder.is_some() {
                cells.push(reorder);
            }
            cells.push(new);
            h.cells = Some(cells);
            h
        });
        Ok(visits.collect())
    }

    /// What one id reorders, "flour (12); sugar (4)", and what is new to
    /// it, "yeast (3/8, ~2)": how many of those like it have it, and the
    /// usual amount.
    fn offer(&self, a: &Asked, items: &[Item]) -> (String, String) {
        let shown = |i: usize| items.get(i).map_or("", Item::shown);
        let reorder: Vec<String> = a
            .reorder
            .iter()
            .map(|(i, by)| format!("{} ({})", shown(*i), round_cell(*by)))
            .collect();
        let new: Vec<String> = a
            .picks
            .iter()
            .map(|p| {
                let usual = match p.usual.filter(|_| self.list_amount.is_some()) {
                    Some(usual) => format!(", ~{}", round_cell(usual)),
                    None => String::new(),
                };
                format!("{} ({}/{}{usual})", shown(p.item), p.with, a.near)
            })
            .collect();
        (reorder.join("; "), new.join("; "))
    }
}
