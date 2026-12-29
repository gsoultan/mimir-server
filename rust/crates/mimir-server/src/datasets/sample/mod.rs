// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Picking rows to stand for a query that gives more than a model can learn
//! from at once. It reads the rows once, as they come, and holds no more than
//! it keeps:
//!
//! - a table with an answer keeps a random share of each answer, so every
//!   answer keeps its share and rare ones aren't lost; without an answer,
//!   or with a number for one, plain random;
//! - a history of many customers or machines keeps the whole history of
//!   some of them, picked at random, so no history has holes in it;
//! - a history of only a few keeps all of them and their most recent rows,
//!   since leaving one out would lose too much.
//!
//! How many rows it keeps depends on the memory the server has for training
//! and on how wide the first rows are, up to what training takes. When later
//! ones turn out so wide that they take twice the memory meant for them, it
//! keeps fewer. Exact copies of a row are dropped when the table has an id
//! column, as a repeated id means the row was loaded twice. The rows kept are
//! then checked against all of them.
//!
//! The picking is random but repeatable: the same rows, in the same order,
//! give the same sample every time, as it did in the versions before 0.8.

mod stats;

use std::cmp::Ordering;
use std::collections::hash_map::RandomState;
use std::collections::{BinaryHeap, HashMap, HashSet};
use std::hash::{BuildHasher, Hasher};
use std::sync::Arc;

use chrono::{DateTime, NaiveDate};

use crate::gorand::{Pcg, Rand};
pub use crate::memguard::budget as memory;
use crate::settings::daysoff::parse_day;
use stats::{compare, Stats};

/// The seed every sample of a query uses ("mimir"), so a profile, a dataset
/// and each pass of keep-learning pick the same rows.
pub const SEED: u64 = 0x006d_696d_6972;

/// How many different ids a history needs in its first rows to be sampled
/// by whole ids rather than by time.
const MIN_GROUPS: usize = 200;

/// The most answers sampled one by one; more is sampled at random.
const MAX_CLASSES: usize = 100;

/// How many rows of each answer are kept aside, so a rare one keeps its
/// exact share.
const FLOOR: usize = 1000;

/// Bounds the rows looked at for exact copies.
const MAX_COPIES: usize = 8_000_000;

/// The fewest rows a memory limit leaves.
const MIN_KEEP: i64 = 10_000;

/// How many rows are read before the width is measured.
const WIDTH_ROWS: i64 = 1000;

/// The share of the training memory one table may use.
const MEMORY_SHARE: f64 = 0.25;

/// What the rows held may take however little memory there is, in bytes.
const MIN_HELD: i64 = 64 << 20;

/// Bounds the rows a sample reads.
const MAX_SCAN: i64 = 50_000_000;

/// The way rows are picked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Method {
    /// Every row: there were few enough.
    All,
    /// At random.
    Random,
    /// At random within each answer.
    Stratified,
    /// Every row of ids picked at random.
    Whole,
    /// Every id, its most recent rows.
    Recent,
}

impl Method {
    /// As it is kept and sent.
    pub fn name(self) -> &'static str {
        match self {
            Method::All => "all",
            Method::Random => "random",
            Method::Stratified => "stratified",
            Method::Whole => "whole",
            Method::Recent => "recent",
        }
    }
}

/// The columns a sample goes by; any may be "".
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct By {
    /// The answer of a table.
    pub answer: String,
    /// The id and the date of a history.
    pub who: String,
    pub when: String,
}

/// Asked once the rows pass the limit, with the rows read so far, for the
/// columns a plan left empty.
pub type Decide = Box<dyn Fn(&[String], &[&Row]) -> By + Send>;

/// Says what is being sampled.
#[derive(Default)]
pub struct Plan {
    /// The most rows training takes; 0 for a million.
    pub max: usize,
    /// The memory the server has for training, in bytes; 0 leaves the limit
    /// to `max`.
    pub memory: i64,
    pub by: By,
    pub decide: Option<Decide>,
    /// Makes the picking repeatable; 0 for [`SEED`].
    pub seed: u64,
    /// Keeps the newest rows by date, of every id, however many ids there
    /// are: for rows that are all needed up to now, such as a forecast's
    /// orders, where leaving a customer out would leave them out of every
    /// plan.
    pub newest: bool,
}

/// What was kept and why.
#[derive(Clone, Debug, PartialEq)]
pub struct Report {
    pub method: Method,
    /// The rows read, after copies, and the rows kept.
    pub seen: i64,
    pub kept: i64,
    /// How many rows could be kept, and what set it: "training" or
    /// "memory".
    pub limit: i64,
    pub limit_by: &'static str,
    /// The memory for training, what one row takes while a model learns,
    /// how many rows fit in the share one table may use, and training's own
    /// limit.
    pub memory: i64,
    pub row_bytes: i64,
    pub fits: i64,
    pub max: i64,
    /// An estimate of the different ids in a history, and those whose rows
    /// were kept.
    pub groups: i64,
    pub groups_kept: i64,
    /// The earliest day kept by [`Method::Recent`], as 2006-01-02.
    pub from: String,
    /// Exact copies left out, of the id column `id_column`.
    pub copies: i64,
    pub id_column: String,
    /// Whether the query had more rows than are read.
    pub capped: bool,
    /// The key under which [`Method::Whole`] kept an id (see
    /// [`group_key`]); 2 when every id was kept.
    pub threshold: f64,
    /// The columns the picking went by.
    pub by: By,
    /// Compare the rows kept with all of them; `matches` when every check
    /// passed. Empty when every row was kept or the newest were.
    pub checks: Vec<Check>,
    pub matches: bool,
}

/// Compares one column's share of a value, or its average, between all rows
/// and the rows kept.
#[derive(Clone, Debug, PartialEq)]
pub struct Check {
    pub column: String,
    /// The value whose share is compared; "" for the average.
    pub value: String,
    pub all: f64,
    pub kept: f64,
    pub ok: bool,
}

/// A row as it is held: the text of its cells end to end, and where each one
/// ends. As a `String` each, short cells would take many times their text.
#[derive(Debug, Default, PartialEq)]
pub struct Row {
    text: Box<str>,
    ends: Box<[u32]>,
}

impl Row {
    fn of(cells: &[String]) -> Row {
        let mut text = String::with_capacity(cells.iter().map(String::len).sum());
        let ends = cells.iter().map(|cell| {
            text.push_str(cell);
            // No row of 4 GB gets this far.
            u32::try_from(text.len()).unwrap_or(u32::MAX)
        });
        Row {
            ends: ends.collect(),
            text: text.into_boxed_str(),
        }
    }

    /// The cell at this place, or "" when the row is short.
    fn cell(&self, at: usize) -> &str {
        let end = |i: usize| self.ends.get(i).map(|&end| end as usize);
        let start = at.checked_sub(1).map_or(Some(0), end);
        let within = start.zip(end(at)).map(|(start, end)| start..end);
        within.and_then(|w| self.text.get(w)).unwrap_or_default()
    }

    pub fn cells(&self) -> impl Iterator<Item = &str> {
        (0..self.ends.len()).map(|i| self.cell(i))
    }

    /// How many bytes its cells have, with what is between them.
    fn width(&self) -> i64 {
        i64::try_from(self.text.len() + self.ends.len()).unwrap_or(i64::MAX)
    }
}

/// One row and what its picking goes by.
#[derive(Debug)]
struct Item {
    id: i64,
    row: Row,
    key: f64,
    class: usize,
    /// `None` for a row with no date, which counts as the oldest.
    day: Option<i64>,
}

/// An item ordered by its random key, the largest on top.
#[derive(Clone, Debug)]
struct ByKey(Arc<Item>);

/// An item ordered by its day, the oldest on top; of one day the later rows
/// count as newer.
#[derive(Debug)]
struct ByDay(Arc<Item>);

/// An id of a history ordered by its key, the largest on top.
#[derive(Debug, PartialEq)]
struct ById(f64, String);

macro_rules! ordered {
    ($kind:ty, $cmp:expr) => {
        impl Ord for $kind {
            fn cmp(&self, other: &Self) -> Ordering {
                $cmp(self, other)
            }
        }
        impl PartialOrd for $kind {
            fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
                Some(self.cmp(other))
            }
        }
        impl Eq for $kind {}
    };
}

ordered!(ByKey, |a: &ByKey, b: &ByKey| {
    a.0.key.total_cmp(&b.0.key).then(a.0.id.cmp(&b.0.id))
});
ordered!(ByDay, |a: &ByDay, b: &ByDay| {
    (b.0.day, b.0.id).cmp(&(a.0.day, a.0.id))
});
ordered!(ById, |a: &ById, b: &ById| {
    a.0.total_cmp(&b.0).then_with(|| a.1.cmp(&b.1))
});

impl PartialEq for ByKey {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}

impl PartialEq for ByDay {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}

/// Keeps the `most` least items of a heap, and gives the one there was no
/// room for.
fn keep<T: Ord>(heap: &mut BinaryHeap<T>, item: T, most: usize) -> Option<T> {
    if heap.len() < most {
        heap.push(item);
        return None;
    }
    match heap.peek_mut() {
        Some(mut top) if item < *top => Some(std::mem::replace(&mut *top, item)),
        _ => Some(item),
    }
}

/// The answers of a stratified sample.
#[derive(Debug, Default)]
struct Classes {
    index: HashMap<String, usize>,
    counts: Vec<i64>,
    floors: Vec<BinaryHeap<ByKey>>,
    /// How many rows of each answer its floor keeps, when that is fewer than
    /// [`FLOOR`].
    fewer: Option<usize>,
}

impl Classes {
    fn floor(&self) -> usize {
        self.fewer.unwrap_or(FLOOR)
    }
}

/// The rows kept so far, the way they are picked.
#[derive(Debug)]
enum Picked {
    /// Every row, while there are few enough.
    All(Vec<Item>),
    Random {
        top: BinaryHeap<ByKey>,
        capacity: usize,
        /// Of a stratified sample.
        classes: Option<Classes>,
    },
    Whole {
        groups: HashMap<String, Vec<Item>>,
        order: BinaryHeap<ById>,
        rows: usize,
        threshold: f64,
    },
    Recent(BinaryHeap<ByDay>),
}

/// Whether copies of a row are left out.
#[derive(Debug)]
enum Copies {
    /// Not known yet: the rows are only remembered.
    Undecided(HashSet<u64>),
    /// The table has an id column.
    LeftOut(HashSet<u64>),
    Kept,
}

/// Takes a query's rows one at a time.
pub struct Sampler {
    plan: Plan,
    columns: Vec<String>,
    answer: Option<usize>,
    who: Option<usize>,
    when: Option<usize>,
    limit: usize,
    limit_by: &'static str,
    row_bytes: i64,
    fits: i64,
    width: i64,
    seen: i64,
    next: i64,
    copies: i64,
    capped: bool,
    rng: Rand,
    id_column: Option<usize>,
    hasher: RandomState,
    rows: Copies,
    picked: Picked,
    /// What the rows held take, by [`Sampler::takes`], and may take; and
    /// whether there was too little room for as many as the limit allowed.
    bytes: i64,
    most: i64,
    tight: bool,
    /// The checks, over every row.
    all: Stats,
}

/// The column called `name`, whatever its case.
fn index(columns: &[String], name: &str) -> Option<usize> {
    if name.is_empty() {
        return None;
    }
    let want = crate::datasets::schema::go_lower(name.trim());
    columns
        .iter()
        .position(|c| crate::datasets::schema::go_lower(c.trim()) == want)
}

fn cell(row: &Row, column: Option<usize>) -> &str {
    column.map_or("", |i| row.cell(i))
}

/// Places an id at random in [0, 1), the same for the same seed. Ids under
/// a threshold are kept, so tables sampled with the same seed keep the same
/// ids.
pub fn group_key(seed: u64, id: &str) -> f64 {
    // FNV-1a, then splitmix64.
    let mut h = 14_695_981_039_346_656_037_u64 ^ seed;
    for b in id.bytes() {
        h = (h ^ u64::from(b)).wrapping_mul(1_099_511_628_211);
    }
    h = h.wrapping_add(0x9e37_79b9_7f4a_7c15);
    h = (h ^ (h >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    h = (h ^ (h >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    h ^= h >> 31;
    (h >> 11) as f64 / (1_u64 << 53) as f64
}

impl Sampler {
    /// Starts a sample of rows with these columns.
    pub fn new(columns: &[String], mut plan: Plan) -> Sampler {
        if plan.max == 0 {
            plan.max = 1_000_000;
        }
        if plan.seed == 0 {
            plan.seed = SEED;
        }
        let most = match plan.memory {
            1.. => ((plan.memory as f64 * MEMORY_SHARE * 2.0) as i64).max(MIN_HELD),
            _ => i64::MAX,
        };
        Sampler {
            answer: index(columns, &plan.by.answer),
            who: index(columns, &plan.by.who),
            when: index(columns, &plan.by.when),
            limit: plan.max,
            limit_by: "training",
            row_bytes: 0,
            fits: 0,
            width: 0,
            seen: 0,
            next: 0,
            copies: 0,
            capped: false,
            rng: Rand::new(Pcg::new(plan.seed, plan.seed ^ 0x9e37_79b9_7f4a_7c15)),
            id_column: None,
            hasher: RandomState::new(),
            rows: Copies::Undecided(HashSet::new()),
            picked: Picked::All(Vec::new()),
            bytes: 0,
            most,
            tight: false,
            all: Stats::new(columns.len()),
            columns: columns.to_vec(),
            plan,
        }
    }

    /// The plan back, to start over with.
    pub fn into_plan(self) -> Plan {
        self.plan
    }

    /// Whether no more rows are wanted: as many as are read were.
    pub fn full(&self) -> bool {
        self.capped
    }

    /// Takes the next row.
    pub fn add(&mut self, row: Vec<String>) {
        if self.capped {
            return;
        }
        if self.seen + self.copies >= MAX_SCAN {
            self.capped = true;
            return;
        }
        let row = Row::of(&row);
        if self.is_copy(&row) {
            self.copies += 1;
            return;
        }
        self.seen += 1;
        self.all.add(&row);
        let item = Item {
            id: self.next,
            row,
            key: 0.0,
            class: 0,
            day: None,
        };
        self.next += 1;
        self.width += item.row.width();
        let all = matches!(self.picked, Picked::All(_));
        if all && self.seen == WIDTH_ROWS {
            self.set_limit();
        }
        self.pick(item);
        if all && self.seen >= WIDTH_ROWS && self.held() > self.limit {
            self.choose();
        }
        if self.bytes > self.most {
            self.make_room();
        }
    }

    /// The rows held while every one is.
    fn held(&self) -> usize {
        match &self.picked {
            Picked::All(rows) => rows.len(),
            _ => 0,
        }
    }

    /// What a row of this width takes. It is held as text, then as CSV, then
    /// as numbers in the tensors a model learns from, with the copies training
    /// makes along the way.
    fn takes(&self, width: i64) -> i64 {
        let columns = i64::try_from(self.columns.len()).unwrap_or(i64::MAX);
        3 * width + columns * 4 * 6 + 160
    }

    /// Works out what a row takes and how many fit, from the rows read so far.
    fn measure(&mut self) {
        self.row_bytes = self.takes(self.width / self.seen.max(1));
        if self.plan.memory > 0 {
            self.fits = (self.plan.memory as f64 * MEMORY_SHARE) as i64 / self.row_bytes;
        }
    }

    /// Sets how many rows are kept, from the rows read so far.
    fn set_limit(&mut self) {
        self.measure();
        (self.limit, self.limit_by) = (self.plan.max, "training");
        let max = i64::try_from(self.plan.max).unwrap_or(i64::MAX);
        if self.plan.memory > 0 && self.fits < max {
            self.limit = usize::try_from(self.fits.max(MIN_KEEP)).unwrap_or(usize::MAX);
            self.limit_by = "memory";
        }
    }

    /// Lowers the limit until the rows held fit the memory for them. What goes
    /// is what would have gone had the limit been this low from the start.
    fn make_room(&mut self) {
        self.measure();
        self.tight = true;
        self.limit_by = "memory";
        while self.bytes > self.most && self.limit > 1 {
            self.limit -= (self.limit / 8).max(1);
            if self.held() > self.limit {
                self.choose();
            }
            self.trim();
        }
    }

    /// Lets go of the rows held that are over the limit.
    fn trim(&mut self) {
        let limit = self.limit;
        let mut gone: Vec<Arc<Item>> = Vec::new();
        match &mut self.picked {
            Picked::All(_) => {}
            Picked::Random {
                top,
                capacity,
                classes,
            } => {
                *capacity = limit;
                if let Some(many) = classes.take_if(|c| c.floors.len() > MAX_CLASSES) {
                    // Most of them turned up later. Rows of each can't be
                    // kept aside, so from here on it is plain random.
                    gone.extend(many.floors.into_iter().flatten().map(|i| i.0));
                } else if let Some(classes) = classes {
                    *capacity += (limit / 50).max(FLOOR.min(limit / 4));
                    // Together the floors keep no more than the rest.
                    let floor = FLOOR.min(limit / classes.floors.len().max(1) + 1);
                    classes.fewer = Some(floor);
                    for rows in &mut classes.floors {
                        gone.extend(over(rows, floor).map(|i| i.0));
                    }
                }
                gone.extend(over(top, *capacity).map(|i| i.0));
            }
            Picked::Whole { .. } => self.trim_groups(),
            Picked::Recent(newest) => gone.extend(over(newest, limit).map(|i| i.0)),
        }
        for item in gone {
            self.let_go(Some(item));
        }
    }

    /// Lets go of whole ids until the rows of the others fit the limit.
    fn trim_groups(&mut self) {
        let Picked::Whole {
            groups,
            order,
            rows,
            threshold,
        } = &mut self.picked
        else {
            return;
        };
        let mut gone = Vec::new();
        while *rows > self.limit {
            let Some(ById(key, who)) = order.pop() else {
                break;
            };
            *threshold = key;
            let group = groups.remove(&who).unwrap_or_default();
            *rows -= group.len();
            gone.extend(group);
        }
        for item in gone {
            self.bytes -= self.takes(item.row.width());
        }
    }

    /// Counts a row that was let go of, unless it is still held elsewhere.
    fn let_go(&mut self, item: Option<Arc<Item>>) {
        if let Some(item) = item.and_then(Arc::into_inner) {
            self.bytes -= self.takes(item.row.width());
        }
    }

    fn hash(&self, row: &Row) -> u64 {
        let mut h = self.hasher.build_hasher();
        for c in row.cells() {
            h.write(c.as_bytes());
            h.write_u8(0);
        }
        h.finish()
    }

    /// Whether `row` repeats an earlier row exactly, in a table with an id
    /// column; until that's known it only remembers the row.
    fn is_copy(&mut self, row: &Row) -> bool {
        let seen = match &self.rows {
            Copies::Kept => return false,
            Copies::Undecided(seen) | Copies::LeftOut(seen) => seen.len(),
        };
        if seen >= MAX_COPIES {
            return false;
        }
        let h = self.hash(row);
        match &mut self.rows {
            Copies::Kept => false,
            Copies::Undecided(seen) => {
                // Kept for now, and taken out if there is an id column.
                seen.insert(h);
                false
            }
            Copies::LeftOut(seen) => !seen.insert(h),
        }
    }

    /// Looks for an id column in the rows read so far, and when there is
    /// one takes the copies out of them.
    fn decide_copies(&mut self) {
        let Copies::Undecided(_) = &self.rows else {
            return;
        };
        let rows = std::mem::replace(&mut self.rows, Copies::Kept);
        self.id_column = self.find_id();
        let (Some(_), Copies::Undecided(remembered)) = (self.id_column, rows) else {
            return;
        };
        self.rows = Copies::LeftOut(remembered);
        let Picked::All(held) = std::mem::replace(&mut self.picked, Picked::All(Vec::new())) else {
            return;
        };
        let mut seen = HashSet::with_capacity(held.len());
        let mut kept = Vec::with_capacity(held.len());
        for item in held {
            if seen.insert(self.hash(&item.row)) {
                kept.push(item);
            } else {
                self.copies += 1;
                self.seen -= 1;
                self.bytes -= self.takes(item.row.width());
                self.all.remove(&item.row);
            }
        }
        self.picked = Picked::All(kept);
    }

    /// A column named like an id whose values are nearly all different in
    /// the rows read so far.
    fn find_id(&self) -> Option<usize> {
        let Picked::All(held) = &self.picked else {
            return None;
        };
        if held.len() < 20 {
            return None;
        }
        (0..self.columns.len()).find(|&i| {
            let name = self.columns.get(i).map_or("", |c| c.trim());
            let name = crate::datasets::schema::go_lower(name);
            if Some(i) == self.who || !(name.ends_with("id")) {
                return false;
            }
            let mut values = HashSet::with_capacity(held.len());
            for item in held {
                let v = cell(&item.row, Some(i));
                if v.is_empty() {
                    return false;
                }
                values.insert(v);
            }
            values.len() as f64 >= 0.98 * held.len() as f64
        })
    }

    /// Picks the way to sample once the rows pass the limit, and moves the
    /// rows read so far into it.
    fn choose(&mut self) {
        self.decide_copies();
        // The copies may bring it back under.
        if self.held() <= self.limit {
            return;
        }
        let Picked::All(held) = std::mem::replace(&mut self.picked, Picked::All(Vec::new())) else {
            return;
        };
        if let Some(decide) = &self.plan.decide {
            let rows: Vec<&Row> = held.iter().map(|i| &i.row).collect();
            let found = decide(&self.columns, &rows);
            let or = |a: &str, b: &str| index(&self.columns, if a.is_empty() { b } else { a });
            let by = &self.plan.by;
            (self.answer, self.who, self.when) = (
                or(&by.answer, &found.answer),
                or(&by.who, &found.who),
                or(&by.when, &found.when),
            );
        }
        let fewer = |column: Option<usize>, most: usize| {
            let mut values = HashSet::new();
            for item in &held {
                values.insert(cell(&item.row, column));
                if values.len() >= most {
                    return false;
                }
            }
            true
        };
        let recent = self.when.is_some()
            && (self.plan.newest || (self.who.is_some() && fewer(self.who, MIN_GROUPS)));
        self.picked = if recent {
            Picked::Recent(BinaryHeap::new())
        } else if self.who.is_some() {
            Picked::Whole {
                groups: HashMap::new(),
                order: BinaryHeap::new(),
                rows: 0,
                threshold: 2.0,
            }
        } else if self.answer.is_some() && fewer(self.answer, MAX_CLASSES + 1) {
            Picked::Random {
                top: BinaryHeap::new(),
                capacity: self.limit + (self.limit / 50).max(FLOOR),
                classes: Some(Classes::default()),
            }
        } else {
            Picked::Random {
                top: BinaryHeap::new(),
                capacity: self.limit,
                classes: None,
            }
        };
        self.bytes = 0;
        for item in held {
            self.pick(item);
        }
    }

    /// Keeps `item` the way rows are being picked, or lets it go.
    fn pick(&mut self, mut item: Item) {
        self.bytes += self.takes(item.row.width());
        match &mut self.picked {
            Picked::All(rows) => rows.push(item),
            Picked::Random {
                top,
                capacity,
                classes,
            } => {
                item.key = self.rng.float64();
                if let Some(classes) = classes {
                    let answer = cell(&item.row, self.answer);
                    let class = match classes.index.get(answer) {
                        Some(&class) => class,
                        None => {
                            let class = classes.counts.len();
                            classes.index.insert(answer.to_owned(), class);
                            classes.counts.push(0);
                            classes.floors.push(BinaryHeap::new());
                            class
                        }
                    };
                    item.class = class;
                    let item = Arc::new(item);
                    if let Some(n) = classes.counts.get_mut(class) {
                        *n += 1;
                    }
                    let most = classes.floor();
                    let floor = classes.floors.get_mut(class);
                    let aside = floor.and_then(|rows| keep(rows, ByKey(item.clone()), most));
                    let out = keep(top, ByKey(item), *capacity);
                    self.let_go(aside.map(|i| i.0));
                    self.let_go(out.map(|i| i.0));
                } else {
                    let out = keep(top, ByKey(Arc::new(item)), *capacity);
                    self.let_go(out.map(|i| i.0));
                }
            }
            Picked::Whole {
                groups,
                order,
                rows,
                threshold,
            } => {
                let who = cell(&item.row, self.who).to_owned();
                let key = group_key(self.plan.seed, &who);
                if key >= *threshold {
                    self.let_go(Some(Arc::new(item)));
                    return;
                }
                groups
                    .entry(who)
                    .or_insert_with_key(|who| {
                        order.push(ById(key, who.clone()));
                        Vec::new()
                    })
                    .push(item);
                *rows += 1;
                self.trim_groups();
            }
            Picked::Recent(newest) => {
                item.day = parse_day(cell(&item.row, self.when));
                let out = keep(newest, ByDay(Arc::new(item)), self.limit);
                self.let_go(out.map(|i| i.0));
            }
        }
    }

    /// The rows kept, in the order they came, and what happened.
    pub fn done(mut self) -> (Vec<Row>, Report) {
        if self.seen < WIDTH_ROWS && !self.tight {
            self.set_limit();
        }
        self.decide_copies();
        if self.held() > self.limit {
            self.choose();
        }
        let (mut method, mut groups, mut groups_kept) = (Method::All, 0, 0);
        let mut threshold = 2.0;
        let mut from = String::new();
        let picked = std::mem::replace(&mut self.picked, Picked::All(Vec::new()));
        let mut kept: Vec<Item> = match picked {
            Picked::All(rows) => rows,
            Picked::Random {
                top,
                classes: Some(classes),
                ..
            } => {
                method = Method::Stratified;
                own(stratified(top, classes, self.limit))
            }
            Picked::Random { top, .. } => {
                method = Method::Random;
                own(top.into_iter().map(|i| i.0).collect())
            }
            Picked::Whole {
                groups: held,
                threshold: under,
                ..
            } => {
                method = Method::Whole;
                threshold = under;
                groups_kept = i64::try_from(held.len()).unwrap_or(i64::MAX);
                // The ids kept are those under the threshold, a share of all
                // of them as large as the threshold.
                if under > 0.0 && under < 2.0 {
                    groups = (groups_kept as f64 / under).round() as i64;
                }
                held.into_values().flatten().collect()
            }
            Picked::Recent(newest) => {
                method = Method::Recent;
                let first = newest.iter().filter_map(|i| i.0.day).min();
                from = first.and_then(day_text).unwrap_or_default();
                own(newest.into_iter().map(|i| i.0).collect())
            }
        };
        kept.sort_by_key(|item| item.id);
        let rows: Vec<Row> = kept.into_iter().map(|item| item.row).collect();
        let (mut checks, mut matches) = (Vec::new(), false);
        if !matches!(method, Method::All | Method::Recent) {
            let mut some = Stats::new(self.columns.len());
            for row in &rows {
                some.add(row);
            }
            (checks, matches) = compare(&self.columns, self.answer, &self.all, &some);
        }
        let name = |column: Option<usize>| {
            column
                .and_then(|i| self.columns.get(i))
                .cloned()
                .unwrap_or_default()
        };
        let report = Report {
            method,
            seen: self.seen,
            kept: i64::try_from(rows.len()).unwrap_or(i64::MAX),
            limit: i64::try_from(self.limit).unwrap_or(i64::MAX),
            limit_by: self.limit_by,
            memory: self.plan.memory,
            row_bytes: self.row_bytes,
            fits: self.fits,
            max: i64::try_from(self.plan.max).unwrap_or(i64::MAX),
            groups,
            groups_kept,
            from,
            copies: self.copies,
            id_column: name(self.id_column),
            capped: self.capped,
            threshold,
            by: By {
                answer: name(self.answer),
                who: name(self.who),
                when: name(self.when),
            },
            checks,
            matches,
        };
        (rows, report)
    }
}

/// Takes the largest items of a heap until it has `most`.
fn over<T: Ord>(heap: &mut BinaryHeap<T>, most: usize) -> impl Iterator<Item = T> + '_ {
    std::iter::from_fn(move || (heap.len() > most).then(|| heap.pop()).flatten())
}

/// The items themselves; nothing else holds them by now.
fn own(items: Vec<Arc<Item>>) -> Vec<Item> {
    items.into_iter().filter_map(Arc::into_inner).collect()
}

/// Days since 1970 as 2006-01-02.
fn day_text(day: i64) -> Option<String> {
    let at = DateTime::from_timestamp(day.checked_mul(86_400)?, 0)?;
    let day: NaiveDate = at.date_naive();
    Some(day.format("%Y-%m-%d").to_string())
}

/// Takes from each answer its share of the rows kept.
fn stratified(top: BinaryHeap<ByKey>, classes: Classes, limit: usize) -> Vec<Arc<Item>> {
    let total: i64 = classes.counts.iter().sum();
    let mut left = limit;
    let mut want: Vec<usize> = Vec::with_capacity(classes.counts.len());
    let mut remainders = Vec::with_capacity(classes.counts.len());
    for (class, &count) in classes.counts.iter().enumerate() {
        let exact = limit as f64 * count as f64 / total.max(1) as f64;
        let share = (exact as usize).min(usize::try_from(count).unwrap_or(0));
        want.push(share);
        left = left.saturating_sub(share);
        remainders.push((class, exact - exact.floor()));
    }
    remainders.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
    for (class, _) in remainders {
        if left == 0 {
            break;
        }
        let count = classes.counts.get(class).copied().unwrap_or(0);
        if let Some(n) = want.get_mut(class) {
            if i64::try_from(*n).is_ok_and(|n| n < count) {
                *n += 1;
                left -= 1;
            }
        }
    }
    // Each answer's rows with the smallest keys: those in the main heap and
    // those kept aside.
    let mut pool: Vec<Vec<Arc<Item>>> = vec![Vec::new(); classes.counts.len()];
    let mut seen = HashSet::new();
    let aside = classes.floors.into_iter().flatten();
    for ByKey(item) in top.into_iter().chain(aside) {
        if seen.insert(item.id) {
            if let Some(rows) = pool.get_mut(item.class) {
                rows.push(item);
            }
        }
    }
    let by_key = |a: &Arc<Item>, b: &Arc<Item>| a.key.total_cmp(&b.key);
    let mut out = Vec::with_capacity(limit);
    let mut rest = Vec::new();
    let mut short = 0;
    for (mut rows, want) in pool.into_iter().zip(want) {
        rows.sort_by(by_key);
        let take = want.min(rows.len());
        short += want - take;
        let over = rows.split_off(take);
        out.append(&mut rows);
        rest.extend(over);
    }
    // Rarely an answer has fewer than its share at hand; the others make up
    // the difference, smallest keys first.
    if short > 0 {
        rest.sort_by(by_key);
        rest.truncate(short);
        out.append(&mut rest);
    }
    out
}

/// One table of a history, sampled on its own: its rows, what happened, and
/// the columns it is read by.
pub struct Part {
    pub columns: Vec<String>,
    pub rows: Vec<Row>,
    pub report: Report,
    pub who: String,
    pub when: String,
}

/// Makes the tables of one history keep the same ids and the same time:
/// tables sampled by whole ids each kept the ids under their own threshold,
/// so every table keeps those under the lowest; tables sampled by time each
/// kept their own newest rows, so every table starts from the latest start.
/// A table with no rows to align is left as it is.
pub fn align(parts: &mut [Part], seed: u64) {
    let seed = if seed == 0 { SEED } else { seed };
    let mut threshold = 2.0_f64;
    let mut from = "";
    for p in parts.iter() {
        match p.report.method {
            Method::Whole => threshold = threshold.min(p.report.threshold),
            Method::Recent if p.report.from.as_str() > from => from = &p.report.from,
            _ => {}
        }
    }
    if threshold >= 2.0 && from.is_empty() {
        return;
    }
    let cut = parse_day(from);
    for p in parts.iter_mut() {
        let who = index(&p.columns, &p.who);
        let when = index(&p.columns, &p.when);
        p.rows.retain(|row| {
            let other =
                threshold < 2.0 && who.is_some() && group_key(seed, cell(row, who)) >= threshold;
            let before = when.is_some()
                && cut.is_some_and(|cut| parse_day(cell(row, when)).is_some_and(|d| d < cut));
            !other && !before
        });
        p.report.kept = i64::try_from(p.rows.len()).unwrap_or(i64::MAX);
    }
}

#[cfg(test)]
mod tests;
