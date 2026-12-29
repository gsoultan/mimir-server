// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! An assignment: rows given out to people, best first, each to the
//! matching person with the fewest so far.

use std::sync::Arc;

use serde_json::json;

use super::held::By;
use super::people::{self, From, Takers};
use super::ready::{Checking, Columns};
use super::{stream, Reader, Shaped};

const ASSIGNED: &str = "Assigned to";

pub struct Assign {
    people: From,
    /// The column that says whose a row is.
    takes: Option<usize>,
    by: By,
}

impl Assign {
    pub fn new(c: &Checking<'_>) -> Result<Assign, String> {
        let (people, takes) = people::of_settings(c)?;
        Ok(Assign {
            people,
            takes,
            by: c.by("to put first")?,
        })
    }

    pub fn apply<'a>(&self, cols: &Columns, mut next: Reader<'a>) -> Result<Shaped<'a>, String> {
        let mut rows = self.by.hold(&mut next, "assignment", |_| true)?;
        let column = self.takes.map_or("", |i| cols.name(i));
        let (people, _) = self.people.people(&rows, self.takes, column)?;
        if self.by.col.is_some() {
            self.by.sort(&mut rows);
        }
        let mut takers = Takers::new(self.takes, &people);
        let mut given: Vec<Vec<_>> = people.iter().map(|_| Vec::new()).collect();
        let mut left = Vec::new();
        for h in rows {
            next.ticks.tick(1)?;
            let who = takers.of(&h.row);
            let taken = |i: usize| given.get(i).map_or(0, Vec::len);
            let room = |i: usize| {
                let limit = people.get(i).map_or(0, |p| p.limit);
                limit == 0 || i64::try_from(taken(i)).is_ok_and(|n| n < limit)
            };
            // The first of those with the fewest.
            let pick = who
                .iter()
                .copied()
                .filter(|&i| room(i))
                .min_by_key(|&i| taken(i));
            match pick.and_then(|i| given.get_mut(i)) {
                Some(rows) => rows.push(h),
                None => left.push(h),
            }
        }
        let names: Vec<String> = people.iter().map(|p| p.name.trim().to_owned()).collect();
        let shares: Vec<_> = names
            .iter()
            .zip(&given)
            .map(|(name, rows)| json!({"name": name, "rows": rows.len()}))
            .collect();
        let notes = json!({"left_out": left.len(), "people": shares});
        let keep = Arc::clone(&cols.keep);
        let rows = names
            .into_iter()
            .zip(given)
            .chain([(String::new(), left)])
            .flat_map(|(name, rows)| rows.into_iter().map(move |h| (name.clone(), h)))
            .map(move |(name, h)| keep.after([name], h));
        Ok(Shaped {
            header: cols.header(&[ASSIGNED]),
            rows: stream(rows),
            key: cols.kept_key(1),
            notes: Some(notes),
        })
    }
}
