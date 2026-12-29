// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Recommendations from what similar ids have: for each id, the items that
//! others like it have and it doesn't yet, from another list of who has
//! what (order lines: a customer and a product, and how many). Others are
//! like it when they share its value in the Same column, such as the
//! customer's category, and are within some km of its place. No model is
//! asked: it counts ([`super::alike`]), so it can be made of a list alone.
//! Go's solutionnearby.go.

use std::sync::Arc;

use mimir_api::mimir::v1::SolutionResult as Settings;

use super::alike::{Alike, Asked, Found};
use super::best::{name_header, notes_of, top, RANK};
use super::cells::Ticks;
use super::people::guess;
use super::ready::{Checking, Columns};
use super::wording::{warnings, Say};
use super::{stream, Reader, Shaped, Source};
use crate::solutions::calc::round_cell;
use crate::solutions::cond::parse_number;
use crate::solutions::lists::List;
use crate::solutions::plan::list_key;

// The columns a recommendation from similar ids adds.
const WITH_IT: &str = "Similar that have it";
const USUAL: &str = "Usual amount an order";
const COMPARED: &str = "Compared with";
const WITHIN: &str = "Within km";
const SAYS: &str = "Says";
const FOR: &str = "For";

/// The farthest a recommendation looks around each id. Go's `maxNearKm`.
pub const MAX_KM: f64 = 20_000.0;

/// Items an id reorders when it isn't said how many.
const REORDER_TOP: usize = 5;

/// What an id already takes, when it reorders too.
#[derive(Clone, Copy)]
pub struct Reorder {
    pub item: usize,
    /// How much of it.
    pub by: usize,
    /// The most items for each id.
    pub top: usize,
}

/// Where the columns that say how alike two ids are lie.
#[derive(Clone, Copy, Default)]
pub struct Where {
    pub lat: Option<usize>,
    pub lon: Option<usize>,
    /// What similar ones share.
    pub same: Option<usize>,
}

/// What a recommendation from similar ids reads.
pub struct Similar {
    pub list: Arc<List>,
    // The list's columns: whose a row is, what they have, how many of it,
    // and the item's name.
    pub list_key: usize,
    pub list_item: usize,
    pub list_amount: Option<usize>,
    pub list_name: Option<usize>,
    pub list_at: Where,
    // The rows' columns.
    pub key: usize,
    pub at: Where,
    /// How many km around each id to look, or the column that says it; 0
    /// for any distance.
    pub km: f64,
    pub km_column: Option<usize>,
    pub reorder: Option<Reorder>,
    pub top: usize,
    /// Keep only what at least this percent of them have.
    pub min_share: usize,
    /// Offer what an id already has too.
    pub keep_owned: bool,
    say: Vec<Say>,
}

impl Similar {
    /// Go's `newFromSimilar`.
    pub fn new(c: &Checking<'_>, key: usize) -> Result<Similar, String> {
        let r = c.r;
        let list = c.lists.get(&list_key(&r.from_list)).ok_or_else(|| {
            format!(
                "There's no list called {} to recommend from; add it first",
                r.from_list
            )
        })?;
        let l = Arc::clone(list);
        let key_name = match r.from_key.trim() {
            "" => c.find.name(key),
            name => name,
        };
        let list_key = l.col(key_name).ok_or_else(|| {
            format!(
                "{} has no column called {key_name} that says whose each row is. Pick the one that does",
                l.name
            )
        })?;
        if r.item.trim().is_empty() {
            return Err(format!(
                "Pick the column of {} with what to recommend",
                l.name
            ));
        }
        let column = |name: &str, what: &str| {
            l.col(name)
                .ok_or_else(|| format!("{} has no column called {name} {what}", l.name))
        };
        let maybe = |name: &str, what: &str| match name.trim() {
            "" => Ok(None),
            name => column(name, what).map(Some),
        };
        let list_item = column(&r.item, "with what to recommend")?;
        let list_amount = maybe(&r.from_amount, "with how many")?;
        let list_name = maybe(&r.item_name, "with each item's name")?;
        let same = c.find.any(&r.same, "that similar rows share")?;
        if !(0..=100).contains(&r.min_share) {
            return Err("Keep what between 0 and 100 percent of them have".into());
        }
        let mut s = Similar {
            list_key,
            list_item,
            list_amount,
            list_name,
            list_at: Where {
                same: same.and_then(|i| l.col(c.find.name(i))),
                ..Where::default()
            },
            key,
            at: Where {
                same,
                ..Where::default()
            },
            km: 0.0,
            km_column: None,
            reorder: reorder(c)?,
            top: top(c),
            min_share: usize::try_from(r.min_share).unwrap_or(0),
            keep_owned: r.keep_owned,
            say: Say::all(&r.say, list_amount.is_some())?,
            list: Arc::clone(&l),
        };
        s.near(c, r)?;
        Ok(s)
    }

    /// Reads how far to look around each id, and which columns say where
    /// they are.
    fn near(&mut self, c: &Checking<'_>, r: &Settings) -> Result<(), String> {
        let near = r.near_km.trim();
        if near.is_empty() {
            return Ok(());
        }
        match parse_number(near) {
            Some(v) if v > 0.0 && v <= MAX_KM => self.km = v,
            Some(_) => {
                return Err(format!(
                    "Look between 0 and {MAX_KM} km around each row"
                ))
            }
            None => {
                let what = "with how many km to look around each row";
                self.km_column = Some(c.find.need(near, what)?);
            }
        }
        let column = |set: &str, names: &[&str], what: &str| match set.trim() {
            "" => c.find.need(guess(c.find.0, names), what),
            set => c.find.need(set, what),
        };
        let lat = column(&r.lat, &["latitude", "lat"], "with each row's latitude")?;
        let lon = column(
            &r.lon,
            &["longitude", "lon", "lng", "long"],
            "with each row's longitude",
        )?;
        (self.at.lat, self.at.lon) = (Some(lat), Some(lon));
        self.list_at.lat = self.list.col(c.find.name(lat));
        self.list_at.lon = self.list.col(c.find.name(lon));
        Ok(())
    }

    /// The result: what each id reorders and what similar ones have. Go's
    /// `recommendSimilar`.
    pub fn apply<'a>(&self, cols: &Columns, mut next: Reader<'a>) -> Result<Shaped<'a>, String> {
        let mut alike = Alike::read(self, &mut next.ticks)?;
        while let Some(row) = next.next()? {
            alike.ask(row.as_slice(), cols.key_name)?;
        }
        let found = alike.find(&mut next.ticks)?;
        let l = &self.list;
        let name = |i: usize| l.header.get(i).map_or("", String::as_str);
        let mut header = vec![cols.name(self.key), RANK, name(self.list_item), WITH_IT];
        if self.list_amount.is_some() {
            header.push(USUAL);
        }
        header.extend([COMPARED, WITHIN]);
        if !self.say.is_empty() {
            header.push(SAYS);
        }
        if let Some(r) = self.reorder {
            header.extend([cols.name(r.by), FOR]);
        }
        let mut header = header.into_iter().map(str::to_owned).collect();
        let mut notes = name_header(cols, &mut header, self.list_name.map(name));
        let said = warnings(self, cols, &found);
        if !said.is_empty() {
            notes.insert("warnings".into(), said.into());
        }
        let lines = Lines {
            amount: self.list_amount.is_some(),
            say: self.say.clone(),
            reorder: self.reorder.is_some(),
            key_name: cols.key_name.is_some(),
            item_name: self.list_name.is_some(),
        };
        let Found { asked, items, .. } = found;
        let rows = asked
            .into_iter()
            .flat_map(move |a| lines.of(&a, &items).into_iter());
        Ok(Shaped {
            header,
            rows: stream(rows),
            key: Some(0),
            notes: notes_of(notes),
        })
    }
}

fn reorder(c: &Checking<'_>) -> Result<Option<Reorder>, String> {
    let r = c.r;
    if r.reorder_item.is_empty() && r.reorder_by.is_empty() {
        return Ok(None);
    }
    let item = c.find.need(&r.reorder_item, "with what each row reorders")?;
    let by = c.find.need(&r.reorder_by, "with how much each row reorders")?;
    if !(0..=100).contains(&r.reorder_top) {
        return Err("Reorder between 1 and 100 items for each id".into());
    }
    let top = usize::try_from(r.reorder_top).ok().filter(|n| *n > 0);
    Ok(Some(Reorder {
        item,
        by,
        top: top.unwrap_or(REORDER_TOP),
    }))
}

/// An item: what its list calls it, and the name people read, if any.
#[derive(Default)]
pub struct Item {
    pub id: String,
    pub name: String,
}

impl Item {
    /// Its name, or its id when it has none.
    pub fn shown(&self) -> &str {
        super::cells::or(&self.name, &self.id)
    }
}

/// Which columns each row of the result has.
struct Lines {
    amount: bool,
    say: Vec<Say>,
    reorder: bool,
    key_name: bool,
    item_name: bool,
}

impl Lines {
    /// The rows of one id: what it reorders, then what's new to it, each
    /// ranked from 1.
    fn of(&self, a: &Asked, items: &[Item]) -> Vec<Vec<String>> {
        let mut out = Vec::with_capacity(a.reorder.len() + a.picks.len());
        let none = Item::default();
        for (rank, (i, by)) in (1_usize..).zip(&a.reorder) {
            let item = items.get(*i).unwrap_or(&none);
            let mut row = vec![a.id.clone(), rank.to_string(), item.id.clone()];
            let blank = 3 + usize::from(self.amount) + usize::from(!self.say.is_empty());
            row.resize(row.len() + blank, String::new());
            row.extend([round_cell(*by), "reorder".into()]);
            out.push(self.named(row, a, item));
        }
        let within = a.within.map_or_else(String::new, round_cell);
        for (rank, p) in (1_usize..).zip(&a.picks) {
            let item = items.get(p.item).unwrap_or(&none);
            let mut row = vec![
                a.id.clone(),
                rank.to_string(),
                item.id.clone(),
                p.with.to_string(),
            ];
            if self.amount {
                row.push(p.usual.map_or_else(String::new, round_cell));
            }
            row.extend([a.near.to_string(), within.clone()]);
            if !self.say.is_empty() {
                row.push(Say::line(&self.say, item.shown(), p, a.near, &within));
            }
            if self.reorder {
                row.extend([String::new(), "new".into()]);
            }
            out.push(self.named(row, a, item));
        }
        out
    }

    fn named(&self, mut row: Vec<String>, a: &Asked, item: &Item) -> Vec<String> {
        if self.key_name {
            row.push(a.name.clone());
        }
        if self.item_name {
            row.push(item.name.clone());
        }
        row
    }
}

/// The work of finding, for the offers of a plan's visits.
impl Similar {
    /// What each id among `rows` is offered.
    pub fn found<'r, R: super::cells::Cells + 'r>(
        &self,
        rows: impl Iterator<Item = &'r R>,
        ticks: &mut Ticks<'_>,
    ) -> Result<Found, String> {
        let mut alike = Alike::read(self, ticks)?;
        for row in rows {
            ticks.tick(1)?;
            alike.ask(row, None)?;
        }
        alike.find(ticks)
    }
}
