// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! "Add columns from another list": a lookup brings columns of another list
//! into each row, matched by a key column, before any question is asked.
//!
//! A row may match any number of the list's rows, all of them when there is
//! no key. Which rows have each key ([`Index`]) is found out once for a list,
//! kept with it and shared by all lookups that match it by the same column. So
//! is what many rows bring, so that a row looked up walks through [`FEW`] of
//! them at most.

use std::cell::OnceCell;
use std::collections::HashMap;
use std::hash::{BuildHasher as _, RandomState};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use super::calc::round_cell;
use super::cond::{eq_fold, go_lower, norm_word, parse_number};
use super::header::Header;
use super::plan::Join;
use super::room::{Room, Space};
use super::table::{wide, Table, Texts, Unread};
use super::List;
use crate::connections::fetch::MAX_COLUMNS;
use crate::files;

const MAX_LOOKUP_ROWS: usize = 1_000_000;

/// How many rows a key may have for what they bring to be worked out for
/// each row that asks.
const FEW: usize = 16;

/// What is taken of the rows with a key.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Several {
    First,
    Sum,
    Avg,
    Count,
    Min,
    Max,
}

impl Several {
    /// What `l` says to take; none when that is no word it could say.
    fn of(l: &Join) -> Option<Several> {
        Some(match or(&go_lower(&l.several), "first") {
            "first" => Several::First,
            "sum" => Several::Sum,
            "avg" => Several::Avg,
            "count" => Several::Count,
            "min" => Several::Min,
            "max" => Several::Max,
            _ => return None,
        })
    }
}

/// What a lookup wants of its list, by the places of the list's columns.
#[derive(Clone, Debug)]
struct Wanted {
    /// The one it is matched by; none when every row takes the whole list.
    by: Option<usize>,
    bring: Vec<usize>,
    several: Several,
}

impl Wanted {
    /// What `l` wants of a list with these columns; none when it can't have
    /// it, for which [`Lookup::new`] has the words.
    fn of(l: &Join, columns: &Header) -> Option<Wanted> {
        let by = match l.column.trim() {
            "" => None,
            _ => Some(columns.place(list_column(l))?),
        };
        let bring = l.bring.iter().map(|b| columns.place(b));
        Some(Wanted {
            by,
            bring: bring.collect::<Option<_>>()?,
            several: Several::of(l)?,
        })
    }
}

/// A list by what one of its columns says, case and spacing aside. It takes
/// 20 to 30 bytes a row and the texts of its keys, in a few pieces.
#[derive(Debug)]
struct Index {
    /// Each key once. Its number is its place here.
    keys: Texts,
    /// The number of each key and 1, where its hash says or in the next place
    /// that was free. 0 is a free one, as at least half of them are.
    slots: Vec<u32>,
    hash: RandomState,
    /// The rows with the first key, in the list's order, then those with the
    /// second, and so on.
    rows: Vec<u32>,
    /// Where the rows of each key end.
    ends: Vec<u32>,
    /// The keys with more than [`FEW`] rows, in order.
    many: Vec<u32>,
    space: Space,
}

/// Numbers a row takes in an index: its place among the rows of its key and,
/// at most, where they end and that they are many. The last is of the making.
const NUMBERS: usize = 4;

impl Index {
    /// `table` by its column `by`, or all its rows under "" for none. Rows too
    /// short to have the column are left out. The error is how many bytes it
    /// would take when there is no `room` for them.
    fn of(table: &Table, by: Option<usize>, room: &Room) -> Result<Index, usize> {
        let mut out = Index {
            keys: Texts::default(),
            slots: vec![0; 2],
            hash: RandomState::new(),
            rows: Vec::new(),
            ends: Vec::new(),
            many: Vec::new(),
            space: room.space(),
        };
        let fixed = table.count() * NUMBERS * size_of::<u32>();
        // The key of each row, and 1; 0 for none.
        let mut keys = Vec::new();
        for row in table.rows() {
            let key = by.map_or(Some(""), |by| row.get(by));
            let n = match key {
                Some(key) => out.number(&norm_word(key)).ok_or(usize::MAX)?,
                None => 0,
            };
            keys.push(n);
            // How many rows each key has, for now.
            if let Some(n) = n.checked_sub(1) {
                match out.ends.get_mut(wide(n)) {
                    Some(rows) => *rows += 1,
                    None => out.ends.push(1),
                }
            }
            let bytes = fixed + out.keys.bytes() + size_of_val(out.slots.as_slice());
            if !out.space.fits(bytes) {
                return Err(bytes);
            }
        }
        // Then where the first row of each goes.
        let mut first = 0;
        for end in &mut out.ends {
            let rows = std::mem::replace(end, first);
            first += rows;
        }
        out.rows = vec![0; wide(first)];
        // Then where the next one goes, which is where they end once all are
        // there.
        for (row, n) in (0..).zip(&keys) {
            let n = n.checked_sub(1).map(wide);
            let Some(next) = n.and_then(|n| out.ends.get_mut(n)) else {
                continue;
            };
            if let Some(place) = out.rows.get_mut(wide(*next)) {
                *place = row;
            }
            *next += 1;
        }
        let many = (0..).take(out.ends.len());
        out.many = many.filter(|n| out.rows(wide(*n)).len() > FEW).collect();
        out.keys.shrink();
        out.ends.shrink_to_fit();
        out.space.settle(out.bytes());
        Ok(out)
    }

    /// Where the number of `key` is, or the free place it would get. There is
    /// always a free one to end at.
    fn slot(&self, key: &str) -> usize {
        let slots = self.slots.len().max(1);
        let hash = self.hash.hash_one(key) % u64::try_from(slots).unwrap_or(1);
        let mut at = usize::try_from(hash).unwrap_or(0);
        loop {
            match self.number_at(at) {
                Some(n) if self.keys.get(n) != Some(key) => at = (at + 1) % slots,
                _ => return at,
            }
        }
    }

    fn number_at(&self, slot: usize) -> Option<usize> {
        self.slots.get(slot)?.checked_sub(1).map(wide)
    }

    /// The number of `key` and 1, a new one when it is new; none when the keys
    /// are too much.
    fn number(&mut self, key: &str) -> Option<u32> {
        let slot = self.slot(key);
        let there = *self.slots.get(slot)?;
        if there > 0 {
            return Some(there);
        }
        if !self.keys.push(key) {
            return None;
        }
        let n = u32::try_from(self.keys.count()).ok()?;
        *self.slots.get_mut(slot)? = n;
        if self.keys.count() * 2 > self.slots.len() {
            self.spread();
        }
        Some(n)
    }

    /// Gives the keys twice as many slots.
    fn spread(&mut self) {
        self.slots = vec![0; self.slots.len() * 2];
        for (i, n) in (0..self.keys.count()).zip(1..) {
            let slot = self.keys.get(i).map(|key| self.slot(key));
            if let Some(slot) = slot.and_then(|slot| self.slots.get_mut(slot)) {
                *slot = n;
            }
        }
    }

    fn find(&self, key: &str) -> Option<usize> {
        self.number_at(self.slot(key))
    }

    /// The rows with the key of this number.
    fn rows(&self, key: usize) -> &[u32] {
        let end = |key: usize| self.ends.get(key).map(|end| wide(*end));
        let first = key.checked_sub(1).map_or(Some(0), end);
        let rows = first.zip(end(key));
        rows.and_then(|(first, end)| self.rows.get(first..end))
            .unwrap_or_default()
    }

    /// What the rows of each key with many bring of the list's column `b`.
    /// The error is as for [`Index::of`].
    fn work_out(
        &self,
        table: &Table,
        b: usize,
        several: Several,
        room: &Room,
    ) -> Result<Worked, usize> {
        let (mut cells, mut space) = (Texts::default(), room.space());
        for key in &self.many {
            let cell = brought(table, self.rows(wide(*key)), b, several);
            if !cells.push(&cell) {
                return Err(usize::MAX);
            }
            if !space.fits(cells.bytes()) {
                return Err(cells.bytes());
            }
        }
        cells.shrink();
        space.settle(cells.bytes());
        Ok(Worked {
            cells,
            _space: space,
        })
    }

    fn bytes(&self) -> usize {
        let numbers = [&self.slots, &self.rows, &self.ends, &self.many];
        let numbers = numbers.map(|n| size_of_val(n.as_slice()));
        self.keys.bytes() + numbers.iter().sum::<usize>()
    }
}

/// What keys with many rows bring, in the order of [`Index::many`].
#[derive(Debug)]
struct Worked {
    cells: Texts,
    _space: Space,
}

/// The list's column `b` over the rows found.
fn brought(table: &Table, found: &[u32], b: usize, several: Several) -> String {
    let cell = |r: &u32| {
        let row = table.row(wide(*r));
        row.and_then(|row| row.get(b)).map_or("", str::trim)
    };
    if several == Several::First {
        return found.first().map_or("", cell).to_owned();
    }
    let filled = found.iter().map(cell).filter(|c| !c.is_empty());
    if several == Several::Count {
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
    round_cell(match several {
        Several::Sum => sum,
        Several::Avg => sum / n,
        Several::Min => lo,
        _ => hi,
    })
}

/// The column many rows are matched by, the one they bring and what is taken
/// of it.
type Brought = (Option<usize>, usize, Several);

#[derive(Debug, Default)]
struct Parts {
    by: HashMap<Option<usize>, Arc<Index>>,
    worked: HashMap<Brought, Arc<Worked>>,
}

/// What lookups made of a list, kept with it for those after them.
#[derive(Debug, Default)]
pub(super) struct Made(Mutex<Parts>);

impl Made {
    fn lock(&self) -> MutexGuard<'_, Parts> {
        // Every change under the lock is complete in itself.
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// How many bytes it takes.
    pub fn bytes(&self) -> usize {
        let parts = self.lock();
        let by = parts.by.values().map(|index| index.bytes());
        let worked = parts.worked.values().map(|worked| worked.cells.bytes());
        by.chain(worked).sum()
    }
}

/// What a lookup reads of its list.
#[derive(Clone, Debug)]
struct Ready {
    by: Arc<Index>,
    /// For each column it brings, what was worked out; none where a key brings
    /// its first row, or none has many.
    worked: Vec<Option<Arc<Worked>>>,
}

/// What a list has of one column for a key.
enum Found<'a> {
    /// What its rows bring, worked out before.
    Cell(&'a str),
    /// The rows to look at.
    Rows(&'a [u32]),
}

impl Ready {
    /// What there is for the key of this number of the `i`th column brought.
    fn found(&self, key: usize, i: usize, several: Several) -> Found<'_> {
        let rows = self.by.rows(key);
        if several == Several::First {
            return Found::Rows(rows.get(..1).unwrap_or(rows));
        }
        let cell = || {
            let key = u32::try_from(key).ok()?;
            let place = self.by.many.binary_search(&key).ok()?;
            self.worked.get(i)?.as_ref()?.cells.get(place)
        };
        cell().map_or(Found::Rows(rows), Found::Cell)
    }
}

impl Table {
    /// What a lookup wants of it, when all of that was made.
    fn ready(&self, wanted: &Wanted) -> Option<Ready> {
        let parts = self.made.lock();
        let by = parts.by.get(&wanted.by)?.clone();
        let worked = |b: &usize| {
            if wanted.several == Several::First || by.many.is_empty() {
                return Some(None);
            }
            let worked = parts.worked.get(&(wanted.by, *b, wanted.several))?;
            Some(Some(worked.clone()))
        };
        let worked = wanted.bring.iter().map(worked).collect::<Option<_>>()?;
        Some(Ready { by, worked })
    }

    /// Makes what of that wasn't: about as much work as reading the list.
    fn make(&self, wanted: &Wanted, room: &Room) -> Result<(), Unread> {
        let too_large = |more: usize| Unread::TooLarge(self.bytes().saturating_add(more));
        let there = self.made.lock().by.get(&wanted.by).cloned();
        let by = match there {
            Some(by) => by,
            None => {
                let made = Index::of(self, wanted.by, room).map_err(too_large)?;
                let mut parts = self.made.lock();
                let made = parts.by.entry(wanted.by).or_insert(Arc::new(made));
                made.clone()
            }
        };
        if wanted.several == Several::First || by.many.is_empty() {
            return Ok(());
        }
        for b in &wanted.bring {
            let brought = (wanted.by, *b, wanted.several);
            if self.made.lock().worked.contains_key(&brought) {
                continue;
            }
            let made = by.work_out(self, *b, wanted.several, room);
            let made = Arc::new(made.map_err(too_large)?);
            self.made.lock().worked.insert(brought, made);
        }
        Ok(())
    }
}

/// Whether what `joins` want of a list was made.
pub(super) fn is_ready(list: &Table, joins: &[Join]) -> bool {
    let mut wanted = joins.iter().filter_map(|l| Wanted::of(l, list.columns()));
    wanted.all(|w| list.ready(&w).is_some())
}

/// Makes what `joins` want of a list, unless there is no `room` for it. Not on
/// a core.
pub(super) fn make_ready(list: &Table, joins: &[Join], room: &Room) -> Result<(), Unread> {
    let mut wanted = joins.iter().filter_map(|l| Wanted::of(l, list.columns()));
    wanted.try_for_each(|w| list.make(&w, room))
}

/// A lookup ready to answer rows.
#[derive(Clone, Debug)]
pub struct Lookup {
    pub name: String,
    /// The row's column the list is matched by; none when every row takes the
    /// whole list.
    mine: Option<usize>,
    wanted: Arc<Wanted>,
    /// Made once, before the first row is looked up; none when the list's keys
    /// are too much. It goes before the list, which knows how to let go of it.
    ready: OnceCell<Option<Ready>>,
    list: Arc<Table>,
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

/// What the list's column is called that `l` matches by.
fn list_column(l: &Join) -> &str {
    or(l.list_column.trim(), l.column.trim())
}

impl Lookup {
    /// A lookup made ready for rows whose columns are `known`, or why it can't
    /// be. The first `own` of those are the rows' own, the others what the
    /// lookups before it bring.
    pub fn new(l: &Join, known: &[String], own: usize, list: &List) -> Result<Lookup, String> {
        let name = or(l.list.trim(), "another list");
        let Some(several) = Several::of(l) else {
            return Err(format!(
                "{name}: when several rows match, take the first, sum, avg, count, min or max"
            ));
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
        let table = list.table();
        if table.count() > MAX_LOOKUP_ROWS {
            return Err(format!("{name} has more than {MAX_LOOKUP_ROWS} rows"));
        }
        let col = l.column.trim();
        let (mut mine, mut by) = (None, None);
        if !col.is_empty() {
            mine = known.iter().position(|c| eq_fold(c, col));
            if mine.is_none() {
                return Err(format!(
                    "{name}: there's no column called {col} in your list"
                ));
            }
            by = table.columns().place(list_column(l));
            if by.is_none() {
                return Err(format!(
                    "{name} has no column called {} to match with",
                    or(&l.list_column, col)
                ));
            }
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
            let found = table.columns().place(b);
            let Some((i, h)) = found.and_then(|i| Some((i, table.header().get(i)?))) else {
                return Err(format!("{name} has no column called {b}"));
            };
            bring.push(i);
            names.push(h.clone());
        }
        let wanted = Wanted { by, bring, several };
        Ok(Lookup {
            name: name.to_owned(),
            mine,
            wanted: Arc::new(wanted),
            ready: OnceCell::new(),
            list: table.clone(),
            names,
            drop,
        })
    }

    /// Reads the list by its key, away from the core when it is long, unless
    /// that was done with the list.
    pub async fn prepare(&self) {
        if self.ready.get().is_some() {
            return;
        }
        if self.list.ready(&self.wanted).is_none() {
            let (list, wanted) = (self.list.clone(), self.wanted.clone());
            let make = move || list.make(&wanted, &Room::own(usize::MAX));
            // What is too much for an index leaves it as it was.
            let _ = files::work(self.work(), make).await;
        }
        let _ = self.ready.set(self.list.ready(&self.wanted));
    }

    /// About how much work that is, as reading this many bytes.
    fn work(&self) -> usize {
        let row = self.names.len().saturating_mul(20).saturating_add(100);
        self.list.count().saturating_mul(row)
    }

    /// What the lookup brings into `row`, and whether the list has a row for
    /// it.
    pub fn cells(&self, row: &[String]) -> (Vec<String>, bool) {
        let make = || {
            let _ = self.list.make(&self.wanted, &Room::own(usize::MAX));
            self.list.ready(&self.wanted)
        };
        let ready = self.ready.get_or_init(make).as_ref();
        let key = match self.mine {
            Some(mine) => row.get(mine).map(|c| norm_word(c)),
            None => Some(String::new()),
        };
        let found = ready.and_then(|ready| Some((ready, ready.by.find(&key?)?)));
        let Some((ready, key)) = found else {
            let none = match self.wanted.several {
                Several::Count => "0",
                _ => "",
            };
            return (vec![none.to_owned(); self.names.len()], false);
        };
        let several = self.wanted.several;
        let cell = |(i, b): (usize, &usize)| match ready.found(key, i, several) {
            Found::Cell(cell) => cell.to_owned(),
            Found::Rows(rows) => brought(&self.list, rows, *b, several),
        };
        let bring = self.wanted.bring.iter().enumerate();
        (bring.map(cell).collect(), true)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    /// `n` visits of two shops, one after the other, and one of a third.
    fn visits(n: usize) -> List {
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
        list(rows)
    }

    fn list(rows: Vec<Vec<String>>) -> List {
        let header = ["Shop", "Sold", "Note"].map(String::from).to_vec();
        List::made("Visits", header, &rows)
    }

    fn lookup(list: &List, by: &str, several: &str) -> Lookup {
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
        let ready = l.ready.get().unwrap().as_ref().unwrap();
        let keys = 0..ready.by.keys.count();
        let all = keys.flat_map(|key| (0..l.names.len()).map(move |i| (key, i)));
        let rows = all.map(|(key, i)| match ready.found(key, i, l.wanted.several) {
            Found::Rows(rows) => rows.len(),
            Found::Cell(_) => 0,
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
            let none = list(Vec::new());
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
