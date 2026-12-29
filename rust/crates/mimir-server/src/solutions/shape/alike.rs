// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Who has what, who is like whom, and what those like each id have that
//! it doesn't: the counting under recommendations from similar ids
//! ([`super::similar`]). Go's `recommendSimilar`.
//!
//! An id is compared with the ones near it, or, when no distance is set or
//! nobody is near, with everyone like it. What everyone like it has is
//! counted once for all the ids it is the same for, rather than again for
//! each of them.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

use super::cells::{compare, Cells, Ticks};
use super::place::{Circle, Place, Places};
use super::similar::{Item, Similar, MAX_KM};
use super::MAX_ROWS;
use crate::solutions::cond::{norm_word, parse_number};

/// What is known of one id: where it is, and what it shares.
#[derive(Clone, Copy, Default)]
struct Spot {
    place: Option<Place>,
    /// Which of the values similar ones share.
    same: Option<usize>,
}

/// How much of one item an id has.
struct Has {
    item: usize,
    /// All it took and gave back (returns are negative).
    amount: f64,
    /// What it took, over how many lines that weren't returns, for how much
    /// it takes an order.
    bought: f64,
    lines: u32,
    /// Whether any of its amounts is a number.
    known: bool,
}

impl Has {
    /// Whether all of it went back: then they don't have it.
    fn returned(&self) -> bool {
        self.known && self.amount <= 0.0
    }

    /// How much an order takes; none when no line says.
    fn an_order(&self) -> Option<f64> {
        (self.known && self.lines > 0).then(|| self.bought / f64::from(self.lines))
    }
}

/// One id of the list. Go's `similarOne`.
#[derive(Default)]
struct One {
    spot: Spot,
    has: Vec<Has>,
}

/// An id to recommend for.
struct Ask {
    spot: Spot,
    /// It among the list's ids, when it is one.
    who: Option<usize>,
    /// How far to look; 0 for any distance.
    km: f64,
}

/// An item to offer: how many of the similar ones have it, and the usual
/// amount an order, when known.
#[derive(Clone, Copy)]
pub struct Pick {
    pub item: usize,
    pub with: usize,
    pub usual: Option<f64>,
}

/// What one id is offered.
#[derive(Default)]
pub struct Asked {
    pub id: String,
    pub name: String,
    /// The items it reorders and how much, the most first.
    pub reorder: Vec<(usize, f64)>,
    pub picks: Vec<Pick>,
    /// How many it was compared with, and within how many km; none when at
    /// any distance.
    pub near: usize,
    pub within: Option<f64>,
}

/// What everyone is offered.
pub struct Found {
    /// The ids in the order they came, and where each is by its name as
    /// `norm_word` writes it.
    pub asked: Vec<Asked>,
    pub at: HashMap<String, usize>,
    pub items: Vec<Item>,
    /// Why ids got nothing new: how many had nobody like them, have all the
    /// others have, or had nothing enough of them have.
    pub lonely: usize,
    pub has_all: usize,
    pub too_few: usize,
}

/// Numbers for words, from 0 in the order they come.
#[derive(Default)]
struct Numbers(HashMap<String, usize>);

impl Numbers {
    /// The word's number, and whether it is new.
    fn of(&mut self, word: &str) -> (usize, bool) {
        if let Some(n) = self.0.get(word) {
            return (*n, false);
        }
        let n = self.0.len();
        self.0.insert(word.to_owned(), n);
        (n, true)
    }
}

/// What was read of the list, and of the rows so far.
pub struct Alike<'s> {
    s: &'s Similar,
    items: Vec<Item>,
    item_at: Numbers,
    sames: Numbers,
    ones: Vec<One>,
    one_at: Numbers,
    places: Places,
    asks: Vec<Ask>,
    asked: Vec<Asked>,
    at: HashMap<String, usize>,
    /// Which items each id reorders already, to take each once.
    reordered: HashSet<(usize, usize)>,
}

impl<'s> Alike<'s> {
    /// Reads who has what, and where each one is when the list says.
    pub fn read(s: &'s Similar, ticks: &mut Ticks<'_>) -> Result<Alike<'s>, String> {
        let mut a = Alike {
            s,
            items: Vec::new(),
            item_at: Numbers::default(),
            sames: Numbers::default(),
            ones: Vec::new(),
            one_at: Numbers::default(),
            places: Places::default(),
            asks: Vec::new(),
            asked: Vec::new(),
            at: HashMap::new(),
            reordered: HashSet::new(),
        };
        let mut held: HashMap<(usize, usize), usize> = HashMap::new();
        for row in &s.list.rows {
            ticks.tick(1)?;
            a.line(row, &mut held)?;
        }
        Ok(a)
    }

    fn item(&mut self, id: &str) -> usize {
        let (i, new) = self.item_at.of(id);
        if new {
            self.items.push(Item {
                id: id.to_owned(),
                name: String::new(),
            });
        }
        i
    }

    /// The number of a value similar ones share; none when it is empty.
    fn same(&mut self, v: &str) -> Option<usize> {
        let v = norm_word(v);
        (!v.is_empty()).then(|| self.sames.of(&v).0)
    }

    /// Reads one row of the list. `held` is where each id's item is among
    /// what it has.
    fn line(
        &mut self,
        row: &[String],
        held: &mut HashMap<(usize, usize), usize>,
    ) -> Result<(), String> {
        let s = self.s;
        let id = norm_word(row.cell(Some(s.list_key)));
        let item = row.cell(Some(s.list_item));
        if id.is_empty() || item.is_empty() {
            return Ok(());
        }
        let (who, new) = self.one_at.of(&id);
        if new {
            if self.ones.len() >= MAX_ROWS {
                return Err(format!(
                    "{} has more than {MAX_ROWS} ids to compare",
                    s.list.name
                ));
            }
            self.ones.push(One::default());
        }
        let item = self.item(item);
        if let Some(i) = self.items.get_mut(item).filter(|i| i.name.is_empty()) {
            row.cell(s.list_name).clone_into(&mut i.name);
        }
        let same = match self.ones.get(who) {
            Some(one) if one.spot.same.is_none() => self.same(row.cell(s.list_at.same)),
            _ => None,
        };
        let Some(one) = self.ones.get_mut(who) else {
            return Ok(());
        };
        one.spot.same = one.spot.same.or(same);
        if one.spot.place.is_none() && s.list_at.lat.is_some() && s.list_at.lon.is_some() {
            let (lat, lon) = (row.cell(s.list_at.lat), row.cell(s.list_at.lon));
            one.spot.place = Place::read(lat, lon);
            self.places.count(one.spot.place.is_some(), lat, lon);
        }
        let at = *held.entry((who, item)).or_insert_with(|| {
            one.has.push(Has {
                item,
                amount: 0.0,
                bought: 0.0,
                lines: 0,
                known: false,
            });
            one.has.len() - 1
        });
        let amount = match s.list_amount {
            Some(_) => parse_number(row.cell(s.list_amount)),
            None => Some(1.0),
        };
        if let (Some(amount), Some(h)) = (amount, one.has.get_mut(at)) {
            // A return is a negative amount and takes from the total.
            h.amount += amount;
            h.known = true;
            if amount > 0.0 {
                h.bought += amount;
                h.lines = h.lines.saturating_add(1);
            }
        }
        Ok(())
    }

    /// Reads one row to recommend for. An id's first row says where it is
    /// and what it shares, which win over the list's.
    pub fn ask(
        &mut self,
        row: &(impl Cells + ?Sized),
        key_name: Option<usize>,
    ) -> Result<(), String> {
        let shown = row.cell(Some(self.s.key));
        let id = norm_word(shown);
        if id.is_empty() {
            return Ok(());
        }
        let n = match self.at.get(&id) {
            Some(&n) => n,
            None => self.first(row, id, shown)?,
        };
        if let Some(a) = self.asked.get_mut(n).filter(|a| a.name.is_empty()) {
            row.cell(key_name).clone_into(&mut a.name);
        }
        // Each row is one item it takes.
        let Some(r) = self.s.reorder else {
            return Ok(());
        };
        let item = row.cell(Some(r.item));
        let by = parse_number(row.cell(Some(r.by))).filter(|by| *by > 0.0);
        if let (Some(by), false) = (by, item.is_empty()) {
            let item = self.item(item);
            if self.reordered.insert((n, item)) {
                if let Some(a) = self.asked.get_mut(n) {
                    a.reorder.push((item, by));
                }
            }
        }
        Ok(())
    }

    /// Reads an id's first row.
    fn first(
        &mut self,
        row: &(impl Cells + ?Sized),
        id: String,
        shown: &str,
    ) -> Result<usize, String> {
        let s = self.s;
        let n = self.asks.len();
        if n >= MAX_ROWS {
            return Err(format!("Recommendations are for up to {MAX_ROWS} ids"));
        }
        let who = self.one_at.0.get(&id).copied();
        let mut spot = who
            .and_then(|who| self.ones.get(who))
            .map(|one| one.spot)
            .unwrap_or_default();
        if s.at.lat.is_some() {
            let (lat, lon) = (row.cell(s.at.lat), row.cell(s.at.lon));
            spot.place = Place::read(lat, lon).or(spot.place);
            self.places.count(spot.place.is_some(), lat, lon);
        }
        spot.same = self.same(row.cell(s.at.same)).or(spot.same);
        let km = parse_number(row.cell(s.km_column)).filter(|km| *km > 0.0);
        if let Some(one) = who.and_then(|who| self.ones.get_mut(who)) {
            one.spot = spot;
        }
        self.asks.push(Ask {
            spot,
            who,
            km: km.map_or(s.km, |km| km.min(MAX_KM)),
        });
        self.asked.push(Asked {
            id: shown.to_owned(),
            ..Asked::default()
        });
        self.at.insert(id, n);
        Ok(n)
    }

    /// What every id is offered.
    pub fn find(self, ticks: &mut Ticks<'_>) -> Result<Found, String> {
        self.places.check()?;
        let mut finding = Finding::new(self.s, &self.ones, &self.items);
        let mut found = Found {
            asked: self.asked,
            at: self.at,
            items: Vec::new(),
            lonely: 0,
            has_all: 0,
            too_few: 0,
        };
        for (n, (ask, out)) in self.asks.iter().zip(&mut found.asked).enumerate() {
            finding.owned(n + 1, ask, &mut out.reorder);
            if ask.km > 0.0 {
                finding.near(ask, ticks)?;
            }
            out.within = (finding.size > 0).then_some(ask.km);
            if finding.size == 0 {
                finding.everyone(ask, ticks)?;
            }
            out.near = std::mem::take(&mut finding.size);
            let had = finding.picks.len();
            if out.near == 0 {
                found.lonely += 1;
            } else if had == 0 {
                found.has_all += 1;
            }
            out.picks = finding.best(out.near);
            if had > 0 && out.picks.is_empty() {
                found.too_few += 1;
            }
        }
        found.items = self.items;
        Ok(found)
    }
}

/// A place of the list, sorted by latitude, so that a look around one reads
/// only the band of latitudes it can reach.
struct At {
    place: Place,
    who: usize,
    same: Option<usize>,
}

/// What everyone who shares a value has.
struct Crowd {
    size: usize,
    items: Vec<CrowdItem>,
    /// The amounts of an order, each item's sorted.
    amounts: Vec<f64>,
}

struct CrowdItem {
    item: usize,
    with: usize,
    /// Where its amounts are.
    amounts: std::ops::Range<usize>,
}

/// How many have each item, and their amounts, reused for every id.
struct Tally {
    with: Vec<usize>,
    amounts: Vec<Vec<f64>>,
    /// The items counted.
    touched: Vec<usize>,
}

impl Tally {
    fn add(&mut self, h: &Has) {
        let (Some(with), Some(amounts)) =
            (self.with.get_mut(h.item), self.amounts.get_mut(h.item))
        else {
            return;
        };
        if *with == 0 {
            self.touched.push(h.item);
        }
        *with += 1;
        // Each one's own amount an order, so one with many orders counts as
        // much as one with few.
        amounts.extend(h.an_order());
    }

    /// Hands each item counted to `take`, its amounts sorted, and starts
    /// again from nothing.
    fn drain(&mut self, mut take: impl FnMut(usize, usize, &[f64])) {
        for item in self.touched.drain(..) {
            let (Some(with), Some(amounts)) =
                (self.with.get_mut(item), self.amounts.get_mut(item))
            else {
                continue;
            };
            amounts.sort_unstable_by(|a, b| compare(*a, *b));
            take(item, std::mem::take(with), amounts);
            amounts.clear();
        }
    }
}

/// The middle of sorted amounts without the one at `skip`; none when there
/// are none left.
fn middle(v: &[f64], skip: Option<usize>) -> Option<f64> {
    let n = v.len().checked_sub(usize::from(skip.is_some()))?;
    let at = |i: usize| v.get(i + usize::from(skip.is_some_and(|s| i >= s))).copied();
    let high = at(n / 2)?;
    if n % 2 == 1 {
        return Some(high);
    }
    Some((at((n / 2).checked_sub(1)?)? + high) / 2.0)
}

/// Finds what each id is offered, one after the other.
struct Finding<'f> {
    s: &'f Similar,
    ones: &'f [One],
    items: &'f [Item],
    by_lat: Vec<At>,
    /// Who shares each value.
    sharing: Vec<Vec<usize>>,
    crowds: HashMap<Option<usize>, Crowd>,
    tally: Tally,
    /// The id being looked at, from 1, and whether it has each item: the
    /// last id that did.
    n: usize,
    owned: Vec<usize>,
    /// How many it is compared with, and what they have.
    size: usize,
    picks: Vec<Pick>,
}

impl<'f> Finding<'f> {
    fn new(s: &'f Similar, ones: &'f [One], items: &'f [Item]) -> Finding<'f> {
        let mut by_lat = Vec::new();
        let mut sharing: Vec<Vec<usize>> = Vec::new();
        for (who, one) in ones.iter().enumerate() {
            let same = one.spot.same;
            if let Some(place) = one.spot.place {
                by_lat.push(At { place, who, same });
            }
            if let Some(same) = same {
                if sharing.len() <= same {
                    sharing.resize_with(same + 1, Vec::new);
                }
                if let Some(of) = sharing.get_mut(same) {
                    of.push(who);
                }
            }
        }
        by_lat.sort_unstable_by(|a, b| compare(a.place.lat, b.place.lat));
        Finding {
            s,
            ones,
            items,
            by_lat,
            sharing,
            crowds: HashMap::new(),
            tally: Tally {
                with: vec![0; items.len()],
                amounts: vec![Vec::new(); items.len()],
                touched: Vec::new(),
            },
            n: 0,
            owned: vec![0; items.len()],
            size: 0,
            picks: Vec::new(),
        }
    }

    /// Starts on id number `n`: marks what isn't new to it, and leaves the
    /// most of what it reorders.
    fn owned(&mut self, n: usize, ask: &Ask, reorder: &mut Vec<(usize, f64)>) {
        self.n = n;
        let own = match ask.who.and_then(|who| self.ones.get(who)) {
            Some(one) if !self.s.keep_owned => one.has.as_slice(),
            _ => &[],
        };
        let own = own.iter().map(|h| h.item);
        for item in own.chain(reorder.iter().map(|(item, _)| *item)) {
            if let Some(o) = self.owned.get_mut(item) {
                *o = n;
            }
        }
        if let Some(r) = self.s.reorder {
            reorder.sort_by(|a, b| compare(b.1, a.1));
            reorder.truncate(r.top);
        }
    }

    fn is_new(&self, item: usize) -> bool {
        self.owned.get(item).is_some_and(|n| *n != self.n)
    }

    /// Counts what those like it within its km have.
    fn near(&mut self, ask: &Ask, ticks: &mut Ticks<'_>) -> Result<(), String> {
        let Some(place) = ask.spot.place else {
            return Ok(());
        };
        let circle = Circle::new(place, ask.km);
        let from = self.by_lat.partition_point(|a| a.place.lat < circle.from);
        let mut looked = 1;
        for a in self.by_lat.get(from..).unwrap_or(&[]) {
            if a.place.lat > circle.to {
                break;
            }
            looked += 1;
            let alike = self.s.at.same.is_none()
                || ask.spot.same.is_none()
                || a.same == ask.spot.same;
            if !alike || ask.who == Some(a.who) || !circle.has(&a.place) {
                continue;
            }
            self.size += 1;
            let has = self.ones.get(a.who).map_or(&[][..], |one| &one.has);
            looked += has.len();
            for h in has {
                if !h.returned() && self.is_new(h.item) {
                    self.tally.add(h);
                }
            }
        }
        let picks = &mut self.picks;
        self.tally.drain(|item, with, amounts| {
            picks.push(Pick {
                item,
                with,
                usual: middle(amounts, None),
            });
        });
        ticks.tick(looked)
    }

    /// Counts what everyone like it has, at any distance.
    fn everyone(&mut self, ask: &Ask, ticks: &mut Ticks<'_>) -> Result<(), String> {
        let same = ask.spot.same.filter(|_| self.s.at.same.is_some());
        if !self.crowds.contains_key(&same) {
            let crowd = self.crowd(same, ticks)?;
            self.crowds.insert(same, crowd);
        }
        let Some(crowd) = self.crowds.get(&same) else {
            return Ok(());
        };
        // An id of the list is one of its own crowd: it shares what it
        // shares with itself. What it has comes off the count.
        let own = ask.who.and_then(|who| self.ones.get(who));
        self.size = crowd.size - usize::from(own.is_some()).min(crowd.size);
        let mut mine: HashMap<usize, Option<f64>> = HashMap::new();
        if self.s.keep_owned {
            let has = own.map_or(&[][..], |one| &one.has);
            let has = has.iter().filter(|h| !h.returned());
            mine.extend(has.map(|h| (h.item, h.an_order())));
        }
        for c in &crowd.items {
            if !self.is_new(c.item) {
                continue;
            }
            let amounts = crowd.amounts.get(c.amounts.clone()).unwrap_or(&[]);
            let mine = mine.get(&c.item);
            let with = c.with - usize::from(mine.is_some()).min(c.with);
            if with == 0 {
                continue;
            }
            let skip = mine
                .copied()
                .flatten()
                .map(|v| amounts.partition_point(|a| *a < v));
            self.picks.push(Pick {
                item: c.item,
                with,
                usual: middle(amounts, skip),
            });
        }
        ticks.tick(crowd.items.len() + 1)
    }

    /// Counts what everyone who shares `same` has; everyone in the list for
    /// none.
    fn crowd(&mut self, same: Option<usize>, ticks: &mut Ticks<'_>) -> Result<Crowd, String> {
        let mut size = 0;
        let mut add = |one: &One| {
            size += 1;
            for h in one.has.iter().filter(|h| !h.returned()) {
                self.tally.add(h);
            }
            ticks.tick(one.has.len() + 1)
        };
        match same {
            None => self.ones.iter().try_for_each(&mut add)?,
            Some(same) => {
                let who = self.sharing.get(same).map_or(&[][..], Vec::as_slice);
                for one in who.iter().filter_map(|who| self.ones.get(*who)) {
                    add(one)?;
                }
            }
        }
        let mut crowd = Crowd {
            size,
            items: Vec::with_capacity(self.tally.touched.len()),
            amounts: Vec::new(),
        };
        self.tally.drain(|item, with, amounts| {
            let from = crowd.amounts.len();
            crowd.amounts.extend_from_slice(amounts);
            crowd.items.push(CrowdItem {
                item,
                with,
                amounts: from..crowd.amounts.len(),
            });
        });
        Ok(crowd)
    }

    /// The best of what was counted that enough of the `near` have: had by
    /// the most, then the largest usual amount, then by name.
    fn best(&mut self, near: usize) -> Vec<Pick> {
        let least = self.s.min_share * near;
        self.picks.retain(|p| p.with * 100 >= least);
        let items = self.items;
        let name = |p: &Pick| items.get(p.item).map(|i| i.id.as_str());
        let usual = |p: &Pick| p.usual.unwrap_or(f64::NEG_INFINITY);
        let order = |a: &Pick, b: &Pick| -> Ordering {
            b.with
                .cmp(&a.with)
                .then_with(|| compare(usual(b), usual(a)))
                .then_with(|| name(a).cmp(&name(b)))
        };
        let top = self.s.top;
        if self.picks.len() > top {
            self.picks.select_nth_unstable_by(top, order);
            self.picks.truncate(top);
        }
        self.picks.sort_unstable_by(order);
        let best = self.picks.as_slice().into();
        self.picks.clear();
        best
    }
}
