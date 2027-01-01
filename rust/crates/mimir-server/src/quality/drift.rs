// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Says when the questions a table model is asked have stopped looking like
//! the examples it learned from, column by column. It needs no feedback, only
//! the questions themselves.
//!
//! Each column's cells are sorted into a few buckets (empty, a range of
//! numbers, one of the values it knows, something it never saw), and the
//! share in each bucket of recent questions is weighed against the share
//! in the examples with the population stability index (PSI). The score is
//! lowered by what chance alone gives a sample that size, so a model asked
//! a hundred questions isn't warned about noise.

use std::collections::HashMap;

use serde_json::{Map, Value};

use crate::csv;
use crate::gorand::{Pcg, Rand};
use crate::text::go_quote;
use mimir_data::schema::{self, Column};
use mimir_data::table::MAX_ROWS;
use mimir_data::{gomath, plain};

/// How many recent questions a check needs.
pub const MIN_QUESTIONS: usize = 100;
/// The scores at which a column has changed a little (shown) and a lot
/// (alerted): PSI's usual lines.
const LITTLE: f64 = 0.1;
const A_LOT: f64 = 0.25;
/// How many ranges a number column is cut into.
const BINS: usize = 10;
/// How many of a number column's cells are kept to find its ranges.
const SAMPLE: usize = 20_000;

/// What one input column's cells looked like in the examples.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Shape {
    pub name: String,
    pub kind: String,
    /// Each bucket's share of the cells; see [`Shape::buckets`].
    pub shares: Vec<f64>,
    pub rows: i64,
    /// Cut a number column's cells into ranges of about equal share: a
    /// cell up to `edges[i]` falls in range i.
    pub edges: Vec<f64>,
    /// The middle 80% of a number column's cells.
    pub low: f64,
    pub high: f64,
    /// A category or key column's values.
    pub values: Vec<String>,
    /// How people write the cells of a question.
    pub reads: String,
}

/// A column whose recent cells differ from the examples', or something told of
/// photos, sounds or answers that does.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Change {
    pub column: String,
    pub score: f64,
    /// Whether the change is big enough to alert about.
    pub a_lot: bool,
    /// What changed, in plain words.
    pub summary: String,
    /// For what isn't a column: what it is of, which way it changed, and its
    /// average in the examples and lately ([`super::looks`]).
    pub of: String,
    pub way: String,
    pub was: f64,
    pub now: f64,
}

fn text(v: &Value, key: &str) -> String {
    v.get(key).and_then(Value::as_str).unwrap_or("").to_owned()
}

fn number(v: &Value, key: &str) -> f64 {
    v.get(key).and_then(Value::as_f64).unwrap_or(0.0)
}

fn list<T>(v: &Value, key: &str, of: impl Fn(&Value) -> Option<T>) -> Vec<T> {
    let all = v.get(key).and_then(Value::as_array);
    all.into_iter().flatten().filter_map(of).collect()
}

/// Shapes as a data check keeps them.
pub fn shapes_from(v: &Value) -> Vec<Shape> {
    let all = v.as_array().into_iter().flatten();
    // What is told of photos and sounds is kept beside them.
    let all = all.filter(|c| c.get("of").is_none());
    all.map(|c| Shape {
        name: text(c, "name"),
        kind: text(c, "kind"),
        shares: list(c, "shares", Value::as_f64),
        rows: c.get("rows").and_then(Value::as_i64).unwrap_or(0),
        edges: list(c, "edges", Value::as_f64),
        low: number(c, "low"),
        high: number(c, "high"),
        values: list(c, "values", |v| v.as_str().map(str::to_owned)),
        reads: text(c, "reads"),
    })
    .collect()
}

/// Shapes, leaving out what is empty.
pub fn shapes_json(shapes: &[Shape]) -> Value {
    let one = |c: &Shape| {
        let mut m = Map::new();
        m.insert("name".into(), c.name.clone().into());
        m.insert("kind".into(), c.kind.clone().into());
        m.insert("shares".into(), c.shares.clone().into());
        m.insert("rows".into(), c.rows.into());
        if !c.edges.is_empty() {
            m.insert("edges".into(), c.edges.clone().into());
        }
        for (k, v) in [("low", c.low), ("high", c.high)] {
            if v != 0.0 {
                m.insert(k.into(), v.into());
            }
        }
        if !c.values.is_empty() {
            m.insert("values".into(), c.values.clone().into());
        }
        if !c.reads.is_empty() {
            m.insert("reads".into(), c.reads.clone().into());
        }
        Value::Object(m)
    };
    Value::Array(shapes.iter().map(one).collect())
}

/// Changes as a data check keeps them.
pub fn changes_json(changes: &[Change]) -> Value {
    let one = |c: &Change| {
        let mut v = serde_json::json!({
            "column": c.column, "score": c.score, "a_lot": c.a_lot, "summary": c.summary,
        });
        if let Some(m) = v.as_object_mut().filter(|_| !c.of.is_empty()) {
            m.insert("of".into(), c.of.clone().into());
            m.insert("way".into(), c.way.clone().into());
            m.insert("was".into(), c.was.into());
            m.insert("now".into(), c.now.into());
        }
        v
    };
    Value::Array(changes.iter().map(one).collect())
}

/// How a column's cells are told apart. After bucket 0 (empty) come: for
/// numbers, one per range, then "not a number"; for categories and keys,
/// one per value, then "a value it never saw"; for yes or no: yes, no,
/// then "neither"; for the rest: filled.
struct Sorter<'a> {
    kind: &'a str,
    edges: &'a [f64],
    values: &'a [String],
    /// Turns a cell people wrote into the plain one.
    reads: Column,
}

fn is_choice(kind: &str) -> bool {
    kind == schema::CATEGORY || kind == schema::KEY
}

impl<'a> Sorter<'a> {
    fn new(kind: &'a str, edges: &'a [f64], values: &'a [String], reads: &str) -> Sorter<'a> {
        Sorter {
            kind,
            edges,
            values,
            reads: Column {
                kind: kind.to_owned(),
                reads: reads.to_owned(),
                ..Column::default()
            },
        }
    }

    fn of(c: &'a Shape) -> Sorter<'a> {
        Sorter::new(&c.kind, &c.edges, &c.values, &c.reads)
    }

    fn size(&self) -> usize {
        match self.kind {
            schema::NUMBER => self.edges.len() + 3,
            schema::YES_NO => 4,
            k if is_choice(k) => self.values.len() + 2,
            _ => 2,
        }
    }

    /// Which bucket cell `v` falls in, and `v` as a number when it is one.
    fn bucket(&self, v: &str) -> (usize, Option<f64>) {
        let v = self.reads.plain(v);
        let v = v.trim();
        if v.is_empty() {
            return (0, None);
        }
        match self.kind {
            schema::NUMBER => match schema::parse_number(v) {
                Some(f) => (1 + range(self.edges, f), Some(f)),
                None => (self.edges.len() + 2, None),
            },
            schema::YES_NO => match plain::yes_no(v) {
                Some(true) => (1, None),
                Some(false) => (2, None),
                None => (3, None),
            },
            k if is_choice(k) => {
                let at = self.values.iter().position(|x| x == v);
                (at.unwrap_or(self.values.len()) + 1, None)
            }
            _ => (1, None),
        }
    }
}

/// Which range `f` falls in: the first whose edge isn't below it.
fn range(edges: &[f64], f: f64) -> usize {
    edges.partition_point(|e| *e < f)
}

/// What is counted of one column as its rows are read.
struct Count<'a> {
    column: &'a Column,
    /// Per bucket; for a number column: empty, a number, not a number.
    counts: Vec<f64>,
    /// A number column's cells, up to [`SAMPLE`], and how many were read.
    sample: Vec<f64>,
    seen: usize,
}

/// Makes the [`Shape`]s of a table's examples from its rows, read one at
/// a time.
pub struct Builder<'a> {
    columns: Vec<Count<'a>>,
    rows: i64,
    rand: Rand,
}

impl<'a> Builder<'a> {
    pub fn new(columns: &'a [Column]) -> Builder<'a> {
        let columns = columns
            .iter()
            .map(|c| Count {
                column: c,
                counts: vec![0.0; Sorter::new(&c.kind, &[], &c.values, "").size()],
                sample: Vec::new(),
                seen: 0,
            })
            .collect();
        Builder {
            columns,
            rows: 0,
            rand: Rand::new(Pcg::new(1, 2)),
        }
    }

    /// Reads one row, `cell(j)` being column j's.
    pub fn add<'c>(&mut self, cell: impl Fn(usize) -> &'c str) {
        self.rows += 1;
        for (j, n) in self.columns.iter_mut().enumerate() {
            let v = cell(j);
            match n.column.kind.as_str() {
                schema::PHOTO => {}
                schema::NUMBER => n.number(v.trim(), &mut self.rand),
                kind => {
                    let (i, _) = Sorter::new(kind, &[], &n.column.values, "").bucket(v);
                    add_one(&mut n.counts, i);
                }
            }
        }
    }

    /// What the rows read so far look like.
    pub fn shapes(self) -> Vec<Shape> {
        if self.rows == 0 {
            return Vec::new();
        }
        let rows = self.rows;
        self.columns
            .into_iter()
            .filter(|n| n.column.kind != schema::PHOTO)
            .map(|n| n.shape(rows))
            .collect()
    }
}

fn add_one(counts: &mut [f64], i: usize) {
    if let Some(n) = counts.get_mut(i) {
        *n += 1.0;
    }
}

fn at(xs: &[f64], i: usize) -> f64 {
    xs.get(i).copied().unwrap_or(0.0)
}

impl Count<'_> {
    fn number(&mut self, v: &str, rand: &mut Rand) {
        if v.is_empty() {
            return add_one(&mut self.counts, 0);
        }
        let Some(f) = schema::parse_number(v) else {
            return add_one(&mut self.counts, 2);
        };
        add_one(&mut self.counts, 1);
        // A reservoir: every number cell has the same chance to be kept.
        self.seen += 1;
        if self.sample.len() < SAMPLE {
            self.sample.push(f);
        } else if let Some(kept) = self.sample.get_mut(rand.int_n(self.seen)) {
            *kept = f;
        }
    }

    fn shape(mut self, rows: i64) -> Shape {
        let c = self.column;
        let mut out = Shape {
            name: c.name.clone(),
            kind: c.kind.clone(),
            rows,
            reads: c.reads.clone(),
            ..Shape::default()
        };
        if is_choice(&c.kind) {
            out.values = c.values.clone();
        }
        let mut counts = std::mem::take(&mut self.counts);
        if c.kind == schema::NUMBER {
            self.sample.sort_by(f64::total_cmp);
            let s = &self.sample;
            out.edges = edges(s);
            out.low = quantile(s, 0.1);
            out.high = quantile(s, 0.9);
            let mut ranges = vec![0.0; out.edges.len() + 1];
            for f in s {
                add_one(&mut ranges, range(&out.edges, *f));
            }
            let of = s.len().max(1) as f64;
            let (empty, numbers, others) = (at(&counts, 0), at(&counts, 1), at(&counts, 2));
            counts = std::iter::once(empty)
                .chain(ranges.iter().map(|r| numbers * r / of))
                .chain(std::iter::once(others))
                .collect();
        }
        out.shares = counts.iter().map(|k| k / rows as f64).collect();
        out
    }
}

/// Cuts sorted numbers into ranges of about equal share; a value that
/// fills more than one range keeps one edge.
fn edges(s: &[f64]) -> Vec<f64> {
    let mut out: Vec<f64> = Vec::new();
    if s.is_empty() {
        return out;
    }
    for i in 1..BINS {
        let e = quantile(s, i as f64 / BINS as f64);
        if out.last().is_none_or(|last| e > *last) {
            out.push(e);
        }
    }
    out
}

/// The value below which share `q` of sorted `s` falls.
fn quantile(s: &[f64], q: f64) -> f64 {
    let last = s.len().saturating_sub(1);
    at(s, (q * last as f64).round() as usize)
}

/// Weighs recent questions, each its cells by column, against the
/// examples' columns, and gives the columns that changed at least a
/// little, the biggest change first. Fewer than [`MIN_QUESTIONS`] say
/// nothing.
pub fn compare(base: &[Shape], questions: &[HashMap<String, String>]) -> Vec<Change> {
    if questions.len() < MIN_QUESTIONS {
        return Vec::new();
    }
    let mut out: Vec<Change> = base.iter().filter_map(|c| changed(c, questions)).collect();
    out.sort_by(|a, b| b.score.total_cmp(&a.score));
    out
}

/// How column `c` changed, when it did at least a little.
fn changed(c: &Shape, questions: &[HashMap<String, String>]) -> Option<Change> {
    let sorter = Sorter::of(c);
    if c.shares.len() != sorter.size() || c.rows <= 0 {
        return None; // written by another version of the server
    }
    let mut counts = vec![0.0; sorter.size()];
    let mut numbers = Vec::new();
    let mut unseen: HashMap<&str, usize> = HashMap::new();
    for q in questions {
        let v = q.get(&c.name).map_or("", String::as_str);
        let (i, f) = sorter.bucket(v);
        add_one(&mut counts, i);
        numbers.extend(f);
        if is_choice(&c.kind) && i + 1 == counts.len() {
            *unseen.entry(v.trim()).or_insert(0) += 1;
        }
    }
    let n = questions.len() as f64;
    let (score, parts) = psi(&c.shares, c.rows as f64, &counts, n);
    if score < LITTLE {
        return None;
    }
    numbers.sort_by(f64::total_cmp);
    let recent: Vec<f64> = counts.iter().map(|k| k / n).collect();
    Some(Change {
        column: c.name.clone(),
        score: (score * 1000.0).round() / 1000.0,
        a_lot: score >= A_LOT,
        summary: summary(c, &recent, &parts, &numbers, &unseen),
        ..Change::default()
    })
}

/// The population stability index of recent counts (out of `n`) against
/// base shares (out of `rows`), less what sampling alone gives, and each
/// bucket's part of it. Counts are smoothed so an empty bucket on one side
/// doesn't read as an endless change.
fn psi(base: &[f64], rows: f64, counts: &[f64], n: f64) -> (f64, Vec<f64>) {
    let k = base.len() as f64;
    let mut parts = vec![0.0; base.len()];
    let (mut total, mut used) = (0.0, 0usize);
    for ((share, count), part) in base.iter().zip(counts).zip(&mut parts) {
        if *share == 0.0 && *count == 0.0 {
            continue;
        }
        used += 1;
        let p = (share * rows + 0.5) / (rows + 0.5 * k);
        let q = (count + 0.5) / (n + 0.5 * k);
        *part = (q - p) * gomath::log(q / p);
        total += *part;
    }
    // Two samples of one source differ by about (buckets-1)(1/n + 1/rows),
    // give or take sqrt(2(buckets-1)) times that unit: take off three of
    // those too, so chance alone almost never reads as a change.
    let df = used.saturating_sub(1) as f64;
    let noise = (df + 3.0 * (2.0 * df).sqrt()) * (1.0 / n + 1.0 / rows);
    ((total - noise).max(0.0), parts)
}

/// Says in plain words what changed most in column `c`.
fn summary(
    c: &Shape,
    recent: &[f64],
    parts: &[f64],
    numbers: &[f64],
    unseen: &HashMap<&str, usize>,
) -> String {
    let mut top = 0;
    for (i, p) in parts.iter().enumerate() {
        if *p > at(parts, top) {
            top = i;
        }
    }
    let (was, now) = (at(&c.shares, top), at(recent, top));
    let (was, now_said) = (percent(was), percent(now));
    let last = top + 1 == parts.len();
    match c.kind.as_str() {
        _ if top == 0 && now >= 0.999 => "Recent questions leave it out.".into(),
        _ if top == 0 => format!(
            "Empty in {now_said} of recent questions, against {was} of the examples it learned from."
        ),
        schema::NUMBER if last => format!(
            "{} of recent questions have something other than a number here, against {was} of the examples.",
            upper(&now_said)
        ),
        schema::NUMBER if !numbers.is_empty() => format!(
            "Mostly {} to {} in the examples it learned from; mostly {} to {} in recent questions.",
            short(c.low),
            short(c.high),
            short(quantile(numbers, 0.1)),
            short(quantile(numbers, 0.9))
        ),
        k if is_choice(k) && last => {
            let such = common(unseen);
            let such = if such.is_empty() {
                String::new()
            } else {
                format!(", such as {}", go_quote(such))
            };
            format!(
                "{} of recent questions have a value it never saw while learning{such}.",
                upper(&now_said)
            )
        }
        k if is_choice(k) => format!(
            "{} is in {now_said} of recent questions, against {was} of the examples it learned from.",
            go_quote(c.values.get(top - 1).map_or("", String::as_str))
        ),
        schema::YES_NO if last => format!(
            "{} of recent questions have something other than yes or no here.",
            upper(&now_said)
        ),
        schema::YES_NO => format!(
            "{} in {now_said} of recent questions, against {was} of the examples it learned from.",
            if top == 2 { "No" } else { "Yes" }
        ),
        _ => "Recent questions look different here from the examples it learned from.".into(),
    }
}

/// The most frequent of the values, the first by name on a tie.
fn common<'a>(m: &HashMap<&'a str, usize>) -> &'a str {
    m.iter()
        .max_by(|a, b| a.1.cmp(b.1).then_with(|| b.0.cmp(a.0)))
        .map_or("", |(v, _)| v)
}

fn percent(f: f64) -> String {
    let p = f * 100.0;
    if p > 0.0 && p < 1.0 {
        return "under 1%".into();
    }
    format!("{}%", p.round() as i64)
}

fn upper(s: &str) -> String {
    let mut out = s.to_owned();
    if let Some(first) = out.get_mut(..1) {
        first.make_ascii_uppercase();
    }
    out
}

/// A number written short: 3 significant digits, thousands grouped.
fn short(f: f64) -> String {
    if f.abs() < 1000.0 {
        return three_digits(f);
    }
    let whole = (f.abs().round() as i64).to_string();
    let mut out = String::from(if f < 0.0 { "-" } else { "" });
    for (i, d) in whole.chars().enumerate() {
        if i > 0 && (whole.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(d);
    }
    out
}

/// Go's `FormatFloat(f, 'g', 3, 64)`, for a finite `f` under 1000.
fn three_digits(f: f64) -> String {
    let sci = format!("{f:.2e}");
    let Some((digits, exp)) = sci.split_once('e') else {
        return sci;
    };
    let exp: i32 = exp.parse().unwrap_or(0);
    if (-4..3).contains(&exp) {
        let places = usize::try_from(2 - exp).unwrap_or(0);
        let plain = format!("{f:.places$}");
        if !plain.contains('.') {
            return plain;
        }
        return plain.trim_end_matches('0').trim_end_matches('.').to_owned();
    }
    let digits = digits.trim_end_matches('0').trim_end_matches('.');
    let sign = if exp < 0 { '-' } else { '+' };
    format!("{digits}e{sign}{:02}", exp.unsigned_abs())
}

/// Describes the rows of a table a model learned from, for the columns it
/// reads: training's `Baseline`. The answer's column is `target`, or the
/// last one without a name for it.
pub fn baseline(table: &[u8], target: &str, columns: &[Column]) -> Result<Vec<Shape>, String> {
    if columns.is_empty() {
        return Ok(Vec::new());
    }
    let mut r = csv::Reader::new(table);
    r.trim_leading_space = true;
    let mut rec = csv::Record::default();
    let header: Vec<String> = match r.read_into(&mut rec) {
        csv::Step::Record => rec
            .fields()
            .iter()
            .map(|h| h.strip_prefix('\u{feff}').unwrap_or(h).trim().to_owned())
            .collect(),
        _ => return Err("the first row must name the columns".into()),
    };
    let find = |name: &str| header.iter().position(|h| h == name);
    // None: the table has no such column, so every row counts.
    let answer = if target.is_empty() {
        header.len().checked_sub(1)
    } else {
        find(target)
    };
    let places: Vec<Option<usize>> = columns.iter().map(|c| find(&c.name)).collect();
    let mut shape = Builder::new(columns);
    for _ in 0..MAX_ROWS {
        match r.read_into(&mut rec) {
            csv::Step::Record => {}
            csv::Step::End => break,
            csv::Step::Broken(e) => return Err(e.to_string()),
        }
        let cells = rec.fields();
        let cell = |i: usize| cells.get(i).map_or("", String::as_str);
        // Rows without an answer weren't learned from.
        if answer.is_some_and(|i| cell(i).trim().is_empty()) {
            continue;
        }
        shape.add(|j| places.get(j).copied().flatten().map_or("", cell));
    }
    Ok(shape.shapes())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;

    /// Go's own shapes and changes for 14 made-up tables and the
    /// questions asked after them.
    #[test]
    fn finds_the_changes_go_finds() {
        let b = std::fs::read("testdata/drift.json").unwrap();
        let cases: Vec<Value> = serde_json::from_slice(&b).unwrap();
        assert_eq!(cases.len(), 14);
        for (i, c) in cases.iter().enumerate() {
            let columns: Vec<Column> = c["columns"]
                .as_array()
                .unwrap()
                .iter()
                .map(Column::from_json)
                .collect();
            let table = c["table"].as_str().unwrap().as_bytes();
            let shapes = baseline(table, c["target"].as_str().unwrap(), &columns).unwrap();
            assert_eq!(shapes, shapes_from(&c["baseline"]), "table {i}");
            assert_eq!(shapes_from(&shapes_json(&shapes)), shapes);
            let mut rows = csv::Reader::new(c["questions"].as_str().unwrap().as_bytes())
                .read_all()
                .unwrap();
            let names = rows.remove(0);
            let asked: Vec<HashMap<String, String>> = rows
                .into_iter()
                .map(|r| names.iter().cloned().zip(r).collect())
                .collect();
            let changes = changes_json(&compare(&shapes, &asked));
            let want = match &c["changes"] {
                Value::Null => serde_json::json!([]),
                v => v.clone(),
            };
            assert_eq!(changes, want, "table {i}");
        }
    }

    #[test]
    fn numbers_are_written_short() {
        for (f, want) in [
            (0.0, "0"),
            (20.0, "20"),
            (100.0, "100"),
            (999.4, "999"),
            (999.9, "1e+03"),
            (0.5, "0.5"),
            (12.345, "12.3"),
            (-0.00012344, "-0.000123"),
            (0.00001, "1e-05"),
            (1234.5, "1,235"),
            (-1234567.0, "-1,234,567"),
        ] {
            assert_eq!(short(f), want);
        }
        assert_eq!(percent(0.004), "under 1%");
        assert_eq!(upper("under 1%"), "Under 1%");
    }
}
