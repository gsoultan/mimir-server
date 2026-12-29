// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Go's package drift: whether a model's recent questions still look
//! like the examples it learned from, column by column. Each column's
//! cells are sorted into a few buckets, and the share of each in recent
//! questions is weighed against its share in the examples with the
//! population stability index, less what chance alone gives.

use mimir_data::gomath::{g, log};
use mimir_data::gorand::{Pcg, Rand};
use mimir_data::plain;
use mimir_data::schema::{self, CATEGORY, KEY, NUMBER, PHOTO, YES_NO};
use mimir_data::text::go_quote;
use serde_json::{json, Map, Value};
use std::borrow::Cow;
use std::collections::HashMap;

use crate::teach::float_json;

/// How many recent questions a check needs.
pub const MIN_QUESTIONS: usize = 100;
/// The scores at which a column has changed a little (shown) and a lot
/// (alerted): the index's usual lines.
pub const LITTLE: f64 = 0.1;
pub const A_LOT: f64 = 0.25;
/// How many ranges a number column is cut into.
const BINS: usize = 10;
/// How many of a number column's cells are kept to find its ranges.
const SAMPLE_CAP: usize = 20_000;

/// What one input column's cells looked like in the examples, kept with
/// the model as JSON.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Column {
    pub name: String,
    pub kind: String,
    /// Each bucket's share of the cells: empty first, then for a number
    /// one per range and "not a number", for a category or key one per
    /// value and "never seen", for yes or no those two and "neither", for
    /// text "filled".
    pub shares: Vec<f64>,
    pub rows: i64,
    /// What cuts a number column's cells into ranges of about equal
    /// share: a cell up to `edges[i]` falls in range i.
    pub edges: Vec<f64>,
    /// The middle 80% of a number column's cells.
    pub low: f64,
    pub high: f64,
    /// A category or key column's values.
    pub values: Vec<String>,
    /// How people write a question's cells.
    pub reads: String,
}

/// A column whose recent cells differ from the examples'.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Change {
    pub column: String,
    pub score: f64,
    /// Whether the change is big enough to alert about.
    pub a_lot: bool,
    /// What changed, in plain words.
    pub summary: String,
}

impl Change {
    /// As Go keeps it in JSON.
    pub fn to_json(&self) -> Value {
        json!({
            "column": self.column,
            "score": float_json(self.score),
            "a_lot": self.a_lot,
            "summary": self.summary,
        })
    }
}

fn text(v: &Value, k: &str) -> String {
    v.get(k).and_then(Value::as_str).unwrap_or("").to_owned()
}

fn list<T>(v: &Value, k: &str, f: impl Fn(&Value) -> T) -> Vec<T> {
    let list = v.get(k).and_then(Value::as_array);
    list.into_iter().flatten().map(f).collect()
}

impl Column {
    /// As Go keeps it in JSON.
    pub fn to_json(&self) -> Value {
        let floats = |v: &[f64]| v.iter().copied().map(float_json).collect::<Value>();
        let mut m = Map::new();
        let mut set = |k: &str, v: Value| m.insert(k.to_owned(), v);
        set("name", self.name.as_str().into());
        set("kind", self.kind.as_str().into());
        set("shares", floats(&self.shares));
        set("rows", self.rows.into());
        if !self.edges.is_empty() {
            set("edges", floats(&self.edges));
        }
        if self.low != 0.0 {
            set("low", float_json(self.low));
        }
        if self.high != 0.0 {
            set("high", float_json(self.high));
        }
        if !self.values.is_empty() {
            set("values", self.values.clone().into());
        }
        if !self.reads.is_empty() {
            set("reads", self.reads.as_str().into());
        }
        Value::Object(m)
    }

    /// A column as Go kept it.
    pub fn from_json(v: &Value) -> Column {
        let float = |v: &Value| v.as_f64().unwrap_or(0.0);
        Column {
            name: text(v, "name"),
            kind: text(v, "kind"),
            shares: list(v, "shares", float),
            rows: v.get("rows").and_then(Value::as_i64).unwrap_or(0),
            edges: list(v, "edges", float),
            low: v.get("low").map_or(0.0, float),
            high: v.get("high").map_or(0.0, float),
            values: list(v, "values", |v| v.as_str().unwrap_or("").to_owned()),
            reads: text(v, "reads"),
        }
    }

    fn how(&self) -> How<'_> {
        How {
            kind: &self.kind,
            edges: &self.edges,
            values: &self.values,
        }
    }

    /// A question's cell as the examples hold it.
    fn plain<'a>(&self, v: &'a str) -> Cow<'a, str> {
        if self.reads.is_empty() {
            return Cow::Borrowed(v);
        }
        let c = schema::Column {
            kind: self.kind.clone(),
            reads: self.reads.clone(),
            ..schema::Column::default()
        };
        Cow::Owned(c.plain(v))
    }
}

/// Whether a column of this kind is compared at all: photos are not.
pub fn checked(kind: &str) -> bool {
    kind != PHOTO
}

/// How a column's cells fall into buckets.
#[derive(Clone, Copy)]
struct How<'a> {
    kind: &'a str,
    edges: &'a [f64],
    values: &'a [String],
}

impl How<'_> {
    /// How many buckets there are.
    fn size(self) -> usize {
        match self.kind {
            NUMBER => self.edges.len() + 3,
            CATEGORY | KEY => self.values.len() + 2,
            YES_NO => 4,
            _ => 2,
        }
    }

    /// The bucket cell `v` falls in, and `v` as a number when it is one.
    fn bucket(self, v: &str) -> (usize, Option<f64>) {
        let v = v.trim();
        if v.is_empty() {
            return (0, None);
        }
        let i = match self.kind {
            NUMBER => match schema::parse_number(v) {
                None => self.edges.len() + 2,
                Some(f) => return (1 + range_of(self.edges, f), Some(f)),
            },
            CATEGORY | KEY => {
                let at = self.values.iter().position(|x| x == v);
                at.unwrap_or(self.values.len()) + 1
            }
            YES_NO => match plain::yes_no(v) {
                None => 3,
                Some(true) => 1,
                Some(false) => 2,
            },
            _ => 1,
        };
        (i, None)
    }
}

/// The range of `edges` that f falls in.
fn range_of(edges: &[f64], f: f64) -> usize {
    edges.partition_point(|&e| e < f)
}

/// Adds one to the count of bucket i.
fn count(counts: &mut [f64], i: usize) {
    if let Some(n) = counts.get_mut(i) {
        *n += 1.0;
    }
}

/// What a `Builder` holds of one column.
struct Learned {
    column: schema::Column,
    /// Per bucket; a number's ranges come later, so for one it holds
    /// empty, a number, and not a number.
    counts: Vec<f64>,
    /// Up to `SAMPLE_CAP` of a number column's cells, each with the same
    /// chance to be kept.
    sample: Vec<f64>,
    /// How many cells were read as numbers.
    seen: usize,
}

/// Go's `Builder`: makes the columns of a table's examples from its rows,
/// one at a time. It holds at most `SAMPLE_CAP` numbers a column.
pub struct Builder {
    cols: Vec<Learned>,
    rows: i64,
    rand: Rand,
}

impl Builder {
    /// A builder for rows of `cols`, in that order.
    pub fn new(cols: &[schema::Column]) -> Builder {
        let learned = |c: &schema::Column| {
            let how = How {
                kind: &c.kind,
                edges: &[],
                values: &c.values,
            };
            Learned {
                counts: vec![0.0; how.size()],
                column: c.clone(),
                sample: Vec::new(),
                seen: 0,
            }
        };
        Builder {
            cols: cols.iter().map(learned).collect(),
            rows: 0,
            rand: Rand::new(Pcg::new(1, 2)),
        }
    }

    /// Reads one row, with a cell for each column.
    pub fn add<S: AsRef<str>>(&mut self, cells: &[S]) {
        self.rows += 1;
        for (j, c) in self.cols.iter_mut().enumerate() {
            if checked(&c.column.kind) {
                c.add(cells.get(j).map_or("", AsRef::as_ref), &mut self.rand);
            }
        }
    }

    /// What the rows read so far look like.
    pub fn columns(&self) -> Vec<Column> {
        if self.rows == 0 {
            return Vec::new();
        }
        let cols = self.cols.iter().filter(|c| checked(&c.column.kind));
        cols.map(|c| c.column(self.rows)).collect()
    }
}

impl Learned {
    fn add(&mut self, v: &str, rand: &mut Rand) {
        let how = How {
            kind: &self.column.kind,
            edges: &[],
            values: &self.column.values,
        };
        let (i, number) = how.bucket(v);
        count(&mut self.counts, i);
        let Some(f) = number else { return };
        self.seen += 1;
        if self.sample.len() < SAMPLE_CAP {
            self.sample.push(f);
        } else if let Some(x) = self.sample.get_mut(rand.int_n(self.seen)) {
            *x = f;
        }
    }

    fn column(&self, rows: i64) -> Column {
        let c = &self.column;
        let mut col = Column {
            name: c.name.clone(),
            kind: c.kind.clone(),
            rows,
            reads: c.reads.clone(),
            ..Column::default()
        };
        if matches!(c.kind.as_str(), CATEGORY | KEY) {
            col.values = c.values.clone();
        }
        let mut counts = self.counts.clone();
        if c.kind == NUMBER {
            let mut s = self.sample.clone();
            s.sort_unstable_by(f64::total_cmp);
            col.edges = edges(&s);
            (col.low, col.high) = (quantile(&s, 0.1), quantile(&s, 0.9));
            counts = self.ranges(&col.edges, &s);
        }
        let n = rows as f64;
        col.shares = counts.iter().map(|k| k / n).collect();
        col
    }

    /// The count of each bucket of a number column, the ranges' worked
    /// out from the cells kept.
    fn ranges(&self, edges: &[f64], sorted: &[f64]) -> Vec<f64> {
        let mut ranges = vec![0.0; edges.len() + 1];
        for &f in sorted {
            count(&mut ranges, range_of(edges, f));
        }
        let of = |i: usize| self.counts.get(i).copied().unwrap_or(0.0);
        let kept = sorted.len().max(1) as f64;
        let mut out = vec![of(0)];
        out.extend(ranges.iter().map(|k| of(1) * k / kept));
        out.push(of(2));
        out
    }
}

/// Go's `edges`: sorted numbers cut into ranges of about equal share; a
/// value that fills more than one range keeps one edge.
fn edges(s: &[f64]) -> Vec<f64> {
    let mut out: Vec<f64> = Vec::new();
    if s.is_empty() {
        return out;
    }
    for i in 1..BINS {
        let e = quantile(s, i as f64 / BINS as f64);
        if out.last().is_none_or(|&last| e > last) {
            out.push(e);
        }
    }
    out
}

/// The value below which share q of sorted s falls.
fn quantile(s: &[f64], q: f64) -> f64 {
    let last = s.len().saturating_sub(1);
    let i = (q * last as f64).round() as usize;
    s.get(i).copied().unwrap_or(0.0)
}

/// Go's `Compare`: weighs recent questions, each a cell by column name,
/// against the examples' columns, and gives the columns that changed at
/// least a little, the biggest change first. Nothing for fewer than
/// `MIN_QUESTIONS` questions.
pub fn compare(base: &[Column], questions: &[HashMap<String, String>]) -> Vec<Change> {
    if questions.len() < MIN_QUESTIONS {
        return Vec::new();
    }
    // Shares of another length were written by another version.
    let known = |c: &&Column| c.shares.len() == c.how().size() && c.rows != 0;
    let mut out: Vec<Change> = base
        .iter()
        .filter(known)
        .filter_map(|c| changed(c, questions))
        .collect();
    out.sort_by(|a, b| crate::gosort::compare_f64(b.score, a.score));
    out
}

/// How column c changed, when it did at least a little.
fn changed(c: &Column, questions: &[HashMap<String, String>]) -> Option<Change> {
    let how = c.how();
    let n = questions.len() as f64;
    let mut recent = Recent {
        shares: vec![0.0; how.size()],
        ..Recent::default()
    };
    let last = how.size() - 1;
    for q in questions {
        let v = q.get(&c.name).map_or("", String::as_str);
        let (i, number) = how.bucket(&c.plain(v));
        count(&mut recent.shares, i);
        recent.numbers.extend(number);
        if matches!(how.kind, CATEGORY | KEY) && i == last {
            *recent.unseen.entry(v.trim()).or_insert(0) += 1;
        }
    }
    let (score, parts) = psi(&c.shares, c.rows as f64, &recent.shares, n);
    if score < LITTLE {
        return None;
    }
    for k in &mut recent.shares {
        *k /= n;
    }
    recent.numbers.sort_unstable_by(f64::total_cmp);
    Some(Change {
        column: c.name.clone(),
        score: (score * 1000.0).round() / 1000.0,
        a_lot: score >= A_LOT,
        summary: summary(c, &recent, &parts),
    })
}

/// What the recent questions had in one column.
#[derive(Default)]
struct Recent<'a> {
    /// Each bucket's count, then its share.
    shares: Vec<f64>,
    /// The cells that are numbers, sorted.
    numbers: Vec<f64>,
    /// How often each value never seen while learning came.
    unseen: HashMap<&'a str, usize>,
}

/// Go's `psi`: the population stability index of recent counts (out of
/// n) against base shares (out of rows), less what sampling alone gives,
/// and each bucket's part of it. Counts are smoothed, so an empty bucket
/// on one side doesn't read as an endless change.
fn psi(base: &[f64], rows: f64, counts: &[f64], n: f64) -> (f64, Vec<f64>) {
    let k = base.len() as f64;
    let mut parts = vec![0.0; base.len()];
    let (mut total, mut used) = (0.0, 0usize);
    for ((part, &share), &count) in parts.iter_mut().zip(base).zip(counts) {
        if share == 0.0 && count == 0.0 {
            continue;
        }
        used += 1;
        let p = (share * rows + 0.5) / (rows + 0.5 * k);
        let q = (count + 0.5) / (n + 0.5 * k);
        *part = (q - p) * log(q / p);
        total += *part;
    }
    // Two samples of one source differ by about (buckets-1)(1/n + 1/rows),
    // give or take sqrt(2(buckets-1)) times that unit: take off three of
    // those too, so chance alone almost never reads as a change.
    let df = used.saturating_sub(1) as f64;
    let noise = (df + 3.0 * (2.0 * df).sqrt()) * (1.0 / n + 1.0 / rows);
    ((total - noise).max(0.0), parts)
}

/// Go's `summary`: what changed most in column c, in plain words.
fn summary(c: &Column, recent: &Recent, parts: &[f64]) -> String {
    let mut top = 0;
    for (i, p) in parts.iter().enumerate() {
        if parts.get(top).is_some_and(|best| p > best) {
            top = i;
        }
    }
    let share = |v: &[f64]| v.get(top).copied().unwrap_or(0.0);
    let (was, now) = (share(&c.shares), share(&recent.shares));
    let is_last = top + 1 == parts.len();
    if top == 0 {
        if now >= 0.999 {
            return "Recent questions leave it out.".into();
        }
        return format!(
            "Empty in {} of recent questions, against {} of the examples it learned from.",
            pct(now),
            pct(was)
        );
    }
    match c.kind.as_str() {
        NUMBER if is_last => format!(
            "{} of recent questions have something other than a number here, against {} of the examples.",
            upper(&pct(now)),
            pct(was)
        ),
        NUMBER if !recent.numbers.is_empty() => format!(
            "Mostly {} to {} in the examples it learned from; mostly {} to {} in recent questions.",
            num(c.low),
            num(c.high),
            num(quantile(&recent.numbers, 0.1)),
            num(quantile(&recent.numbers, 0.9))
        ),
        CATEGORY | KEY if is_last => {
            let such = match common(&recent.unseen) {
                "" => String::new(),
                v => format!(", such as {}", go_quote(v)),
            };
            format!(
                "{} of recent questions have a value it never saw while learning{such}.",
                upper(&pct(now))
            )
        }
        CATEGORY | KEY => format!(
            "{} is in {} of recent questions, against {} of the examples it learned from.",
            go_quote(c.values.get(top - 1).map_or("", String::as_str)),
            pct(now),
            pct(was)
        ),
        YES_NO if is_last => format!(
            "{} of recent questions have something other than yes or no here.",
            upper(&pct(now))
        ),
        YES_NO => format!(
            "{} in {} of recent questions, against {} of the examples it learned from.",
            if top == 2 { "No" } else { "Yes" },
            pct(now),
            pct(was)
        ),
        _ => "Recent questions look different here from the examples it learned from.".into(),
    }
}

/// The most frequent of the values, the first by name on a tie.
fn common<'a>(m: &HashMap<&'a str, usize>) -> &'a str {
    let best = m.iter().max_by(|a, b| a.1.cmp(b.1).then(b.0.cmp(a.0)));
    best.map_or("", |(v, _)| v)
}

fn pct(f: f64) -> String {
    let p = f * 100.0;
    if p > 0.0 && p < 1.0 {
        return "under 1%".into();
    }
    format!("{}%", p.round() as i64)
}

/// s with its first letter (always a plain one or a digit) in capitals.
fn upper(s: &str) -> String {
    let mut out = s.to_owned();
    if let Some(first) = out.get_mut(..1) {
        first.make_ascii_uppercase();
    }
    out
}

/// Go's `num`: a number written short, with 3 significant digits, or
/// whole with its thousands grouped from 1,000 on.
fn num(f: f64) -> String {
    let sign = if f < 0.0 { "-" } else { "" };
    if f.abs() >= 1000.0 {
        let whole = crate::daysoff::thousands(f.abs().round() as usize);
        return format!("{sign}{whole}");
    }
    let short: f64 = format!("{f:.2e}").parse().unwrap_or(f);
    if short.abs() >= 1000.0 {
        return format!("{sign}1e+03");
    }
    g(short)
}
