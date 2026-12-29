// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Go's package sample: the rows a model learns from, picked of a query
//! that gives more than it can learn from at once. The rows are read
//! once, as they come, and no more are held than are kept:
//!
//!   - a table with an answer keeps a random share of each answer, so
//!     every answer keeps its share and rare ones aren't lost; without an
//!     answer, or with a number for one, plain random;
//!   - a history of many customers or machines keeps the whole history of
//!     some of them, picked at random, so no history has holes in it;
//!   - a history of only a few keeps all of them and their most recent
//!     rows, since leaving one out would lose too much.
//!
//! How many rows are kept depends on the memory for training and on how
//! wide the rows are, up to what training takes. Exact copies of a row
//! are dropped when the table has an id column, as a repeated id means
//! the row was loaded twice. The rows kept are then checked against all
//! of them. The picking is random but repeatable, and picks the rows the
//! Go server picks.

use std::cmp::{Ordering, Reverse};
use std::collections::{BinaryHeap, HashMap, HashSet};
use std::hash::{DefaultHasher, Hasher};
use std::sync::Arc;

use mimir_data::gorand::{Pcg, Rand};
use mimir_data::gotime;

use crate::daysoff::{date, parse_day};
use crate::forecast::equal_fold;

mod check;

pub use check::Check;
use check::{compare, Stats};

/// The ways rows are picked: every row, as there were few enough;
pub const ALL: &str = "all";
/// at random;
pub const RANDOM: &str = "random";
/// at random within each answer;
pub const STRATIFIED: &str = "stratified";
/// every row of ids picked at random;
pub const WHOLE: &str = "whole";
/// every id, its most recent rows.
pub const RECENT: &str = "recent";

/// What decides how many rows are kept: training's own limit on rows,
pub const BY_TRAINING: &str = "training";
/// or the memory there is for training.
pub const BY_MEMORY: &str = "memory";

/// How many different ids a history needs in its first rows to be
/// sampled by whole ids rather than by time.
pub const MIN_GROUPS: usize = 200;
/// The seed every sample of a query uses, so a profile, a dataset and
/// each renewal pick the same rows.
pub const SEED: u64 = 0x006d_696d_6972;
/// The most rows a sample reads.
pub const MAX_SCAN: i64 = 50_000_000;
/// The most answer values sampled one by one; more is sampled at random.
const MAX_CLASSES: usize = 100;
/// How many rows of each answer are kept aside, so a rare one keeps its
/// exact share.
const FLOOR: usize = 1000;
/// The most rows looked at for exact copies.
const MAX_COPIES: usize = 8_000_000;
/// The fewest rows a memory limit leaves.
const MIN_KEEP: i64 = 10_000;
/// How many rows are read before their width is measured.
const WIDTH_ROWS: i64 = 1000;
/// The share of the memory for training one table may use.
const MEMORY_SHARE: f64 = 0.25;
/// The threshold under which every id is kept.
const EVERY_ID: f64 = 2.0;

/// The columns a sample goes by; any may be "".
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Columns {
    /// The answer column of a table.
    pub answer: String,
    /// The id and date columns of a history.
    pub who: String,
    pub when: String,
}

/// Works out the columns to go by from a query's columns and first rows.
pub type Decide = Box<dyn FnOnce(&[String], &[&[String]]) -> Columns + Send>;

/// What is being sampled.
#[derive(Default)]
pub struct Plan {
    /// The most rows training takes; 0 is a million.
    pub max: usize,
    /// The memory there is for training, in bytes; 0 leaves the limit to
    /// `max`.
    pub memory: i64,
    pub columns: Columns,
    /// Asked once the rows pass the limit, with the rows read so far, for
    /// the columns left empty.
    pub decide: Option<Decide>,
    /// Makes the picking repeatable; 0 is `SEED`.
    pub seed: u64,
    /// Keeps the newest rows by their day, of every id, however many ids
    /// there are: for rows that are all needed up to now, such as a
    /// forecast's orders, where leaving a customer out would leave them
    /// out of every plan.
    pub newest: bool,
}

/// What was kept, and why.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Report {
    pub method: String,
    /// The rows read, without copies, and the rows kept.
    pub seen: i64,
    pub kept: i64,
    /// How many rows could be kept, and what set it.
    pub limit: i64,
    pub limit_by: String,
    /// The memory for training, what one row takes while a model learns,
    /// how many rows fit in the share one table may use, and training's
    /// own limit.
    pub memory: i64,
    pub row_bytes: i64,
    pub fits: i64,
    pub max: i64,
    /// An estimate of the different ids in a history, and how many had
    /// their rows kept.
    pub groups: i64,
    pub groups_kept: i64,
    /// The earliest day kept by `RECENT`, as 2006-01-02.
    pub from: String,
    /// Exact copies left out, of the id column `id_column`.
    pub copies: i64,
    pub id_column: String,
    /// Whether the query had more rows than are read.
    pub capped: bool,
    /// The key under which `WHOLE` kept an id (see `group_key`); 2 when
    /// every id was kept.
    pub threshold: f64,
    /// The columns the picking went by.
    pub answer: String,
    pub who: String,
    pub when: String,
    /// The rows kept against all of them; `matches` says every check
    /// passed. Empty when every row was kept or the newest were.
    pub checks: Vec<Check>,
    pub matches: bool,
}

/// One row, and what decides whether it stays.
#[derive(Debug, Default)]
struct Item {
    /// Its place among the rows read.
    id: i64,
    row: Vec<String>,
    /// For a random pick: its key, and which answer it has.
    key: f64,
    class: usize,
    /// For the newest rows: its day, when it could be read.
    day: Option<i64>,
}

impl Item {
    fn cell(&self, i: usize) -> &str {
        cell(&self.row, i)
    }
}

fn cell(row: &[String], i: usize) -> &str {
    row.get(i).map_or("", String::as_str)
}

/// Items with the smallest keys, the largest on top.
struct ByKey(Arc<Item>);

impl Ord for ByKey {
    fn cmp(&self, other: &ByKey) -> Ordering {
        let (a, b) = (&self.0, &other.0);
        a.key.total_cmp(&b.key).then(a.id.cmp(&b.id))
    }
}

/// The newest items: one without a day counts as older than any with
/// one, and of one day the later rows count as newer.
struct ByDay(Arc<Item>);

impl Ord for ByDay {
    fn cmp(&self, other: &ByDay) -> Ordering {
        let (a, b) = (&self.0, &other.0);
        a.day.cmp(&b.day).then(a.id.cmp(&b.id))
    }
}

/// An id kept, by its key.
struct ById {
    key: f64,
    who: String,
}

impl Ord for ById {
    fn cmp(&self, other: &ById) -> Ordering {
        let by_key = self.key.total_cmp(&other.key);
        by_key.then_with(|| self.who.cmp(&other.who))
    }
}

/// The rest of an order that `Ord` gives.
macro_rules! ordered {
    ($($t:ty),*) => {$(
        impl PartialOrd for $t {
            fn partial_cmp(&self, other: &$t) -> Option<Ordering> {
                Some(self.cmp(other))
            }
        }
        impl PartialEq for $t {
            fn eq(&self, other: &$t) -> bool {
                self.cmp(other) == Ordering::Equal
            }
        }
        impl Eq for $t {}
    )*};
}

ordered!(ByKey, ByDay, ById);

/// Adds `it` to `heap` while it holds fewer than n; after that, in place
/// of the top when it comes before it.
fn keep<T: Ord>(heap: &mut BinaryHeap<T>, it: T, n: usize) {
    if heap.len() < n {
        heap.push(it);
        return;
    }
    if let Some(mut top) = heap.peek_mut() {
        if it < *top {
            *top = it;
        }
    }
}

/// The rows of one answer: how many came, and the ones kept aside.
#[derive(Default)]
struct Class {
    count: i64,
    aside: BinaryHeap<ByKey>,
}

/// The way rows are being picked, once there are too many.
enum Mode {
    /// Every row is still kept.
    Every(Vec<Item>),
    Random(BinaryHeap<ByKey>),
    Stratified {
        /// The answer's column.
        at: usize,
        top: BinaryHeap<ByKey>,
        /// Each answer's place in `classes`.
        names: HashMap<String, usize>,
        classes: Vec<Class>,
    },
    Whole {
        /// The id's column.
        at: usize,
        groups: HashMap<String, Vec<Item>>,
        order: BinaryHeap<ById>,
        /// The rows held for every id together.
        held: usize,
    },
    Recent {
        /// The day's column.
        at: usize,
        newest: BinaryHeap<Reverse<ByDay>>,
    },
}

/// What is known of exact copies.
enum Copies {
    /// Rows are remembered until it is known whether there is an id.
    Undecided(HashSet<u64>),
    /// There is no id column, so equal rows are all kept.
    Allowed,
    /// The rows seen, to leave out those that come again, and the id.
    Dropped(HashSet<u64>, usize),
}

/// Go's `Sampler`: takes a query's rows one at a time.
pub struct Sampler {
    plan: Plan,
    cols: Vec<String>,
    answer: Option<usize>,
    who: Option<usize>,
    when: Option<usize>,
    limit: usize,
    limit_by: &'static str,
    row_bytes: i64,
    fits: i64,
    /// The bytes of the first rows, to measure how wide they are.
    width: i64,
    mode: Mode,
    seen: i64,
    next: i64,
    copied: i64,
    capped: bool,
    copies: Copies,
    rand: Rand,
    threshold: f64,
    /// Every row, for the checks.
    all: Stats,
}

/// Go's `index`: the column named `name`, case and spaces aside.
fn index(cols: &[String], name: &str) -> Option<usize> {
    if name.is_empty() {
        return None;
    }
    cols.iter().position(|c| equal_fold(c.trim(), name.trim()))
}

/// A row's cells as one number, to find copies by.
fn hash_row(row: &[String]) -> u64 {
    let mut h = DefaultHasher::new();
    for c in row {
        h.write(c.as_bytes());
        h.write_u8(0);
    }
    h.finish()
}

/// How many different values column c has, stopping at `most`.
fn distinct(items: &[Item], c: usize, most: usize) -> usize {
    let mut vals = HashSet::new();
    for it in items {
        vals.insert(it.cell(c));
        if vals.len() >= most {
            break;
        }
    }
    vals.len()
}

fn or(a: &str, b: String) -> String {
    if a.is_empty() {
        b
    } else {
        a.to_owned()
    }
}

/// Go's `GroupKey`: places an id at random in [0, 1), the same for the
/// same seed. Ids under a threshold are kept, so tables sampled with the
/// same seed keep the same ids.
pub fn group_key(seed: u64, id: &str) -> f64 {
    // FNV-1a, then splitmix64.
    let mut h = 14_695_981_039_346_656_037 ^ seed;
    for &b in id.as_bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(1_099_511_628_211);
    }
    h = h.wrapping_add(0x9e37_79b9_7f4a_7c15);
    h = (h ^ (h >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    h = (h ^ (h >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    h ^= h >> 31;
    (h >> 11) as f64 / (1_u64 << 53) as f64
}

impl Sampler {
    /// Starts a sample of rows with these columns.
    pub fn new(cols: Vec<String>, mut plan: Plan) -> Sampler {
        if plan.max == 0 {
            plan.max = 1_000_000;
        }
        if plan.seed == 0 {
            plan.seed = SEED;
        }
        let by = plan.columns.clone();
        let mut s = Sampler {
            limit: plan.max,
            limit_by: BY_TRAINING,
            rand: Rand::new(Pcg::new(plan.seed, plan.seed ^ 0x9e37_79b9_7f4a_7c15)),
            all: Stats::new(cols.len()),
            plan,
            cols,
            answer: None,
            who: None,
            when: None,
            row_bytes: 0,
            fits: 0,
            width: 0,
            mode: Mode::Every(Vec::new()),
            seen: 0,
            next: 0,
            copied: 0,
            capped: false,
            copies: Copies::Undecided(HashSet::new()),
            threshold: EVERY_ID,
        };
        s.go_by(&by);
        s
    }

    fn go_by(&mut self, c: &Columns) {
        self.answer = index(&self.cols, &c.answer);
        self.who = index(&self.cols, &c.who);
        self.when = index(&self.cols, &c.when);
    }

    /// Whether no more rows are wanted: `MAX_SCAN` were read.
    pub fn full(&self) -> bool {
        self.capped
    }

    /// Takes the next row.
    pub fn add(&mut self, row: Vec<String>) {
        if self.capped {
            return;
        }
        if self.seen + self.copied >= MAX_SCAN {
            self.capped = true;
            return;
        }
        if self.is_copy(&row) {
            return;
        }
        self.seen += 1;
        self.all.add(&row);
        let it = Item {
            id: self.next,
            row,
            ..Item::default()
        };
        self.next += 1;
        if !matches!(self.mode, Mode::Every(_)) {
            self.pick(it);
            return;
        }
        if self.seen <= WIDTH_ROWS {
            self.width += it.row.iter().map(|c| c.len() as i64 + 1).sum::<i64>();
            if self.seen == WIDTH_ROWS {
                self.set_limit();
            }
        }
        if let Mode::Every(items) = &mut self.mode {
            items.push(it);
            if items.len() > self.limit && self.limit_set() {
                self.choose();
            }
        }
    }

    fn limit_set(&self) -> bool {
        self.seen >= WIDTH_ROWS
    }

    /// Works out how many rows fit, from the rows read so far.
    fn set_limit(&mut self) {
        let raw = self.width / self.seen.max(1);
        // A row is held as text, then as CSV, then as numbers in the
        // tensors a model learns from, with the copies training makes
        // along the way.
        self.row_bytes = 3 * raw + self.cols.len() as i64 * 4 * 6 + 160;
        (self.limit, self.limit_by) = (self.plan.max, BY_TRAINING);
        if self.plan.memory > 0 {
            self.fits = (self.plan.memory as f64 * MEMORY_SHARE) as i64 / self.row_bytes;
            let max = i64::try_from(self.limit).unwrap_or(i64::MAX);
            if self.fits < max {
                self.limit = usize::try_from(self.fits.max(MIN_KEEP)).unwrap_or(usize::MAX);
                self.limit_by = BY_MEMORY;
            }
        }
    }

    /// Go's `copy`: whether row repeats an earlier row exactly, in a
    /// table with an id column; until that is known the row is only
    /// remembered.
    fn is_copy(&mut self, row: &[String]) -> bool {
        match &mut self.copies {
            Copies::Allowed => false,
            Copies::Undecided(seen) => {
                if seen.len() < MAX_COPIES {
                    seen.insert(hash_row(row));
                }
                false
            }
            Copies::Dropped(seen, _) => {
                if seen.len() >= MAX_COPIES || seen.insert(hash_row(row)) {
                    return false;
                }
                self.copied += 1;
                true
            }
        }
    }

    /// Looks for an id column in the rows read so far, and when there is
    /// one takes the copies out of them.
    fn decide_copies(&mut self) {
        let Copies::Undecided(_) = self.copies else {
            return;
        };
        let Copies::Undecided(remembered) = std::mem::replace(&mut self.copies, Copies::Allowed)
        else {
            return;
        };
        let Mode::Every(items) = &mut self.mode else {
            return;
        };
        let Some(id) = find_id(&self.cols, self.who, items) else {
            return;
        };
        self.copies = Copies::Dropped(remembered, id);
        let mut seen = HashSet::with_capacity(items.len());
        let (all, dropped) = (&mut self.all, &mut self.copied);
        items.retain(|it| {
            let new = seen.insert(hash_row(&it.row));
            if !new {
                *dropped += 1;
                all.remove(&it.row);
            }
            new
        });
        self.seen -= self.copied;
    }

    /// Picks the way to sample once the rows pass the limit, and moves
    /// the rows read so far into it.
    fn choose(&mut self) {
        self.decide_copies();
        let Mode::Every(items) = &mut self.mode else {
            return;
        };
        if items.len() <= self.limit {
            return; // the copies brought it back under
        }
        let items = std::mem::take(items);
        if let Some(decide) = self.plan.decide.take() {
            let rows: Vec<&[String]> = items.iter().map(|it| it.row.as_slice()).collect();
            let found = decide(&self.cols, &rows);
            let had = &self.plan.columns;
            let by = Columns {
                answer: or(&had.answer, found.answer),
                who: or(&had.who, found.who),
                when: or(&had.when, found.when),
            };
            self.go_by(&by);
        }
        self.mode = self.way(&items);
        for it in items {
            self.pick(it);
        }
    }

    /// The way that fits the columns and the rows read so far.
    fn way(&self, items: &[Item]) -> Mode {
        if let Some(at) = self.when {
            let few = |who| distinct(items, who, MIN_GROUPS) < MIN_GROUPS;
            if self.plan.newest || self.who.is_some_and(few) {
                return Mode::Recent {
                    at,
                    newest: BinaryHeap::new(),
                };
            }
        }
        if let Some(at) = self.who {
            return Mode::Whole {
                at,
                groups: HashMap::new(),
                order: BinaryHeap::new(),
                held: 0,
            };
        }
        match self.answer {
            Some(at) if distinct(items, at, MAX_CLASSES + 1) <= MAX_CLASSES => Mode::Stratified {
                at,
                top: BinaryHeap::new(),
                names: HashMap::new(),
                classes: Vec::new(),
            },
            _ => Mode::Random(BinaryHeap::new()),
        }
    }

    /// Go's `add`: takes a row the way chosen.
    fn pick(&mut self, mut it: Item) {
        match &mut self.mode {
            Mode::Every(items) => items.push(it),
            Mode::Random(top) => {
                it.key = self.rand.float64();
                keep(top, ByKey(Arc::new(it)), self.limit);
            }
            Mode::Stratified {
                at,
                top,
                names,
                classes,
            } => {
                it.key = self.rand.float64();
                let v = it.cell(*at);
                it.class = match names.get(v) {
                    Some(&c) => c,
                    None => {
                        names.insert(v.to_owned(), classes.len());
                        classes.push(Class::default());
                        classes.len() - 1
                    }
                };
                let it = Arc::new(it);
                if let Some(c) = classes.get_mut(it.class) {
                    c.count += 1;
                    keep(&mut c.aside, ByKey(it.clone()), FLOOR);
                }
                let room = self.limit + (self.limit / 50).max(FLOOR);
                keep(top, ByKey(it), room);
            }
            Mode::Whole {
                at,
                groups,
                order,
                held,
            } => {
                let who = it.cell(*at);
                let key = group_key(self.plan.seed, who);
                if key >= self.threshold {
                    return;
                }
                if let Some(rows) = groups.get_mut(who) {
                    rows.push(it);
                } else {
                    let who = who.to_owned();
                    groups.insert(who.clone(), vec![it]);
                    order.push(ById { key, who });
                }
                *held += 1;
                while *held > self.limit {
                    let Some(out) = order.pop() else { break };
                    self.threshold = out.key;
                    *held -= groups.remove(&out.who).map_or(0, |rows| rows.len());
                }
            }
            Mode::Recent { at, newest } => {
                it.day = parse_day(it.cell(*at).trim());
                keep(newest, Reverse(ByDay(Arc::new(it))), self.limit);
            }
        }
    }

    /// The way the rows are being picked.
    fn method(&self) -> &'static str {
        match self.mode {
            Mode::Every(_) => ALL,
            Mode::Random(_) => RANDOM,
            Mode::Stratified { .. } => STRATIFIED,
            Mode::Whole { .. } => WHOLE,
            Mode::Recent { .. } => RECENT,
        }
    }

    /// The rows kept, in the order they came, and what happened.
    pub fn done(mut self) -> (Vec<Vec<String>>, Report) {
        if !self.limit_set() {
            self.set_limit();
        }
        self.decide_copies();
        if matches!(&self.mode, Mode::Every(items) if items.len() > self.limit) {
            self.choose();
        }
        let mut r = self.report();
        let mode = std::mem::replace(&mut self.mode, Mode::Every(Vec::new()));
        let checked = !matches!(mode, Mode::Every(_) | Mode::Recent { .. });
        let mut kept: Vec<Item> = match mode {
            Mode::Every(items) => items,
            Mode::Random(top) => owned(top.into_iter().map(|k| k.0).collect()),
            Mode::Stratified { top, classes, .. } => owned(stratified(top, classes, self.limit)),
            Mode::Whole { groups, .. } => groups.into_values().flatten().collect(),
            Mode::Recent { newest, .. } => {
                let first = newest.iter().filter_map(|it| it.0 .0.day).min();
                r.from = first.map_or_else(String::new, date);
                owned(newest.into_iter().map(|it| it.0 .0).collect())
            }
        };
        kept.sort_unstable_by_key(|it| it.id);
        let rows: Vec<Vec<String>> = kept.into_iter().map(|it| it.row).collect();
        r.kept = rows.len() as i64;
        if checked {
            let mut some = Stats::new(self.cols.len());
            for row in &rows {
                some.add(row);
            }
            (r.checks, r.matches) = compare(&self.cols, self.answer, &self.all, &some);
        }
        (rows, r)
    }

    /// The report, without what the rows kept say.
    fn report(&self) -> Report {
        let name = |i: Option<usize>| {
            let name = i.and_then(|i| self.cols.get(i));
            name.cloned().unwrap_or_default()
        };
        let mut r = Report {
            method: self.method().into(),
            seen: self.seen,
            limit: self.limit as i64,
            limit_by: self.limit_by.into(),
            memory: self.plan.memory,
            row_bytes: self.row_bytes,
            fits: self.fits,
            max: self.plan.max as i64,
            copies: self.copied,
            capped: self.capped,
            threshold: self.threshold,
            answer: name(self.answer),
            who: name(self.who),
            when: name(self.when),
            ..Report::default()
        };
        if let Copies::Dropped(_, id) = self.copies {
            r.id_column = name(Some(id));
        }
        if let Mode::Whole { groups, .. } = &self.mode {
            r.groups_kept = groups.len() as i64;
            // The ids kept are those under the threshold, a share of all
            // of them as large as the threshold.
            if self.threshold > 0.0 && self.threshold < EVERY_ID {
                r.groups = (r.groups_kept as f64 / self.threshold).round() as i64;
            }
        }
        r
    }
}

/// The items themselves; each is held once by now.
fn owned(items: Vec<Arc<Item>>) -> Vec<Item> {
    let own = |it: Arc<Item>| {
        Arc::try_unwrap(it).unwrap_or_else(|it| Item {
            id: it.id,
            row: it.row.clone(),
            ..Item::default()
        })
    };
    items.into_iter().map(own).collect()
}

/// Go's `findID`: a column named like an id whose values are nearly all
/// different in the rows read so far.
fn find_id(cols: &[String], who: Option<usize>, items: &[Item]) -> Option<usize> {
    if items.len() < 20 {
        return None;
    }
    let is_id = |i: usize| {
        let mut vals = HashSet::with_capacity(items.len());
        for it in items {
            let v = it.cell(i);
            if v.is_empty() {
                return false;
            }
            vals.insert(v);
        }
        vals.len() as f64 >= 0.98 * items.len() as f64
    };
    let named = |c: &str| {
        let n = mimir_data::schema::go_lower(c.trim());
        n.ends_with("id")
    };
    let mut cols = cols.iter().enumerate();
    cols.find(|(i, c)| Some(*i) != who && named(c) && is_id(*i))
        .map(|(i, _)| i)
}

/// How many of `limit` rows each answer gets: its share, the rows left
/// over going to those cut the most.
fn shares(classes: &[Class], limit: usize) -> Vec<usize> {
    let total: i64 = classes.iter().map(|c| c.count).sum();
    let mut want = Vec::with_capacity(classes.len());
    let mut rest = Vec::with_capacity(classes.len());
    let mut left = limit;
    for (i, c) in classes.iter().enumerate() {
        let exact = limit as f64 * c.count as f64 / total as f64;
        let n = (exact as usize).min(usize::try_from(c.count).unwrap_or(0));
        want.push(n);
        left = left.saturating_sub(n);
        rest.push((i, exact - exact.floor()));
    }
    rest.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
    for (i, _) in rest {
        if left == 0 {
            break;
        }
        if let (Some(n), Some(c)) = (want.get_mut(i), classes.get(i)) {
            if (*n as i64) < c.count {
                *n += 1;
                left -= 1;
            }
        }
    }
    want
}

/// Go's `stratified`: takes from each answer its share of the rows kept.
fn stratified(top: BinaryHeap<ByKey>, classes: Vec<Class>, limit: usize) -> Vec<Arc<Item>> {
    let want = shares(&classes, limit);
    // Each answer's rows with the smallest keys: those in the main heap
    // and those kept aside.
    let mut seen = HashSet::with_capacity(top.len());
    let mut pool: Vec<Vec<ByKey>> = classes.iter().map(|_| Vec::new()).collect();
    let aside = classes.into_iter().flat_map(|c| c.aside);
    for it in top.into_iter().chain(aside) {
        if seen.insert(it.0.id) {
            if let Some(p) = pool.get_mut(it.0.class) {
                p.push(it);
            }
        }
    }
    let mut out = Vec::with_capacity(limit);
    let mut rest = Vec::new();
    let mut short = 0;
    for (mut p, want) in pool.into_iter().zip(want) {
        p.sort_unstable();
        let k = want.min(p.len());
        short += want - k;
        rest.extend(p.split_off(k));
        out.append(&mut p);
    }
    // Rarely an answer has fewer than its share at hand; the others make
    // up the difference, smallest keys first.
    if short > 0 {
        rest.sort_unstable();
        rest.truncate(short);
        out.append(&mut rest);
    }
    out.into_iter().map(|k| k.0).collect()
}

/// One table of a history, sampled on its own: its rows, what happened,
/// and the columns it is read by.
pub struct Part<'a> {
    pub columns: &'a [String],
    pub rows: &'a mut Vec<Vec<String>>,
    pub report: &'a mut Report,
    pub who: &'a str,
    pub when: &'a str,
}

/// Go's `Align`: makes the tables of one history keep the same ids and
/// the same time. Tables sampled by whole ids each kept the ids under
/// their own threshold, so every table keeps those under the lowest;
/// tables sampled by time each kept their own newest rows, so every table
/// starts from the latest start.
pub fn align(parts: &mut [Part], seed: u64) {
    let seed = if seed == 0 { SEED } else { seed };
    let mut threshold = EVERY_ID;
    let mut from = "";
    for p in parts.iter() {
        if p.report.method == WHOLE {
            threshold = threshold.min(p.report.threshold);
        }
        if p.report.method == RECENT && p.report.from.as_str() > from {
            from = &p.report.from;
        }
    }
    if threshold >= EVERY_ID && from.is_empty() {
        return;
    }
    let from = gotime::parse(gotime::RFC3339, &format!("{from}T00:00:00Z"))
        .map_or(0, |t| t.unix() / 86400);
    for p in parts {
        let who = index(p.columns, p.who).filter(|_| threshold < EVERY_ID);
        let when = index(p.columns, p.when).filter(|_| from != 0);
        p.rows.retain(|row| {
            who.is_none_or(|i| group_key(seed, cell(row, i)) < threshold)
                && when.is_none_or(|i| parse_day(cell(row, i).trim()).is_none_or(|d| d >= from))
        });
        p.report.kept = p.rows.len() as i64;
    }
}
