// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Explaining an answer (Go's explain.go). Each column's effect is its
//! Shapley value: the average change it makes to the answer when it is
//! added to the typical row, over every order the columns could be added
//! in. With few columns that differ from the typical row, every mix of
//! them is asked; with more, a sample of orders is. The effects then add
//! up to the answer less the typical row's.
//!
//! Each column fills a stretch of its own in the numbers a model reads, so
//! a mix of two rows is put together from the numbers of both, and no text
//! is read twice.

use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;

use kakarot::{Code, Ctx, Error, Result};
use mimir_api::mimir::v1 as pb;
use mimir_arch::registry::{input, output};
use mimir_data::csv::Record;
use mimir_data::gorand::{Pcg, Rand};
use mimir_data::plain::{number_mark, Mark};
use mimir_data::schema::{encode_row, Column, CATEGORY, NUMBER, PHOTO, YES_NO};
use mimir_runtime::{Answer, Cancel};
use mimir_store as tables;
use stormbreaker::driver::postgres::AsyncPgDb;
use stormbreaker::Model;

use super::ask::{ready, too_big, Question};
use super::Asks;
use crate::asking::{Engine, Fault, Ready};
use crate::auth::{internal, Principal};
use crate::files;
use crate::models::service::{caller, invalid, precondition};
use crate::models::store;
use crate::quality;
use crate::rows::{clean_header, Rows};
use crate::solutions::excel::gostr::format_g;
use crate::text::go_quote;

/// How many differing columns are explained exactly: 2^10 rows to ask.
const EXACT_COLUMNS: usize = 10;
/// The most columns explained at all.
const MOST_COLUMNS: usize = 60;
/// Bounds the rows asked for one estimated explanation.
const EXPLAIN_BUDGET: usize = 512;
/// Bounds them for each row of a model's overview.
const OVERVIEW_BUDGET: usize = 96;
/// How many rows a model's overview averages.
const OVERVIEW_ROWS: usize = 24;
/// How many of the latest answers they are looked for in.
const OVERVIEW_ANSWERS: u64 = 200;
/// How many rows are asked at once; the first that fails ends it.
const AT_ONCE: usize = 64;

/// One column a model reads, and where in its numbers.
pub(super) struct Part {
    pub column: Column,
    /// Its cell in the typical row.
    pub typical: String,
    pub at: Range<usize>,
}

/// Asks one model about mixes of a row and the typical row.
pub(super) struct Explainer {
    engine: Engine,
    pub m: Rc<Ready>,
    pub parts: Vec<Part>,
    /// The numbers of the typical row.
    typical: Vec<f32>,
}

/// A row by column name.
pub(super) type Row = HashMap<String, String>;

/// A column's cell in the typical row: a number column's average, a
/// category's most common value, and empty for the rest, which reads as
/// "no" or no text.
fn typical_cell(c: &Column) -> String {
    match c.kind.as_str() {
        NUMBER => written(c, c.fill),
        CATEGORY => c.values.first().cloned().unwrap_or_default(),
        // An empty cell says something of its own.
        YES_NO if c.blank => "no".to_owned(),
        _ => String::new(),
    }
}

/// A number to four digits: Go's `FormatFloat(v, 'g', 4, 64)`, whose e is
/// small where Excel's is not.
pub(super) fn four_digits(v: f64) -> String {
    format_g(v, 4).replace('E', "e")
}

/// A number to four digits, as the cells of column c write one: Go's
/// `Write`.
pub(super) fn written(c: &Column, v: f64) -> String {
    let mut out = four_digits(v);
    let either = |s: &str| number_mark(s, false).is_some_and(|(_, mark)| mark == Mark::EitherDot);
    if c.reads == "comma" && either(&out) {
        out.push('0');
    }
    out
}

/// A typical cell as people read it.
fn shown(c: &Column, cell: &str) -> String {
    let text = match cell {
        _ if c.kind == YES_NO => "no",
        "" => "empty",
        cell => cell,
    };
    text.to_owned()
}

/// Which of the numbers is the largest, the first of equals.
fn largest(p: &[f32]) -> usize {
    let mut best = (0, f32::NEG_INFINITY);
    for (i, v) in p.iter().enumerate() {
        if *v > best.1 {
            best = (i, *v);
        }
    }
    best.0
}

/// Go's `joinFew`: the first n of a list, quoted.
fn few(all: &[String], n: usize) -> String {
    let mut out: Vec<String> = all.iter().take(n).map(|s| go_quote(s)).collect();
    if all.len() > n {
        out.push(go_quote("…"));
    }
    format!("[{}]", out.join(" "))
}

/// Why a model couldn't be asked, as Go's `explainError` says it.
fn unanswered(f: &Fault) -> Error {
    match f {
        Fault::Model(e) if e.is_too_big() => too_big(e),
        f => silent(f),
    }
}

fn silent(why: impl std::fmt::Display) -> Error {
    Error::new(
        Code::UNAVAILABLE,
        format!("The model couldn't answer: {why}"),
    )
}

impl Explainer {
    /// Checks that the answers of m can be explained: it reads table rows
    /// with named columns and picks a label or answers with a number.
    fn new(engine: Engine, m: Rc<Ready>) -> Result<Explainer> {
        let (kind, name) = (&m.kind, &m.name);
        let answers = [output::CLASS, output::NUMBER].contains(&kind.answers.as_str());
        if kind.input != input::TABLE || kind.fixed() || !answers {
            return Err(invalid(&format!("{name} doesn't read rows of a table and answer with a label or a number, so there's no column to explain its answers by.")));
        }
        if m.columns.is_empty() {
            return Err(invalid(&format!("{name} was taught before the server kept its columns' kinds; teach it again to explain its answers.")));
        }
        let (mut parts, mut typical) = (Vec::with_capacity(m.columns.len()), Vec::new());
        for c in m.columns.iter().filter(|c| c.kind != PHOTO) {
            let cell = [typical_cell(c)];
            let from = typical.len();
            encode_row(&mut typical, std::slice::from_ref(c), &cell, |_| {});
            let [cell] = cell;
            parts.push(Part {
                column: c.clone(),
                typical: cell,
                at: from..typical.len(),
            });
        }
        Ok(Explainer {
            engine,
            m,
            parts,
            typical,
        })
    }

    /// The cells of `fields` that the model reads.
    pub fn row(&self, fields: &Row) -> Row {
        let cell = |p: &Part| fields.get(&p.column.name).cloned().unwrap_or_default();
        let all = self.parts.iter();
        all.map(|p| (p.column.name.clone(), cell(p))).collect()
    }

    /// The numbers of a row, or why it has none.
    pub async fn read(&self, row: Row) -> Result<Vec<f32>> {
        let read = Question::of_fields(row).read(&self.m).await;
        read.map_err(|why| invalid(&why))
    }

    /// The model's answers to rows, in their order, up to the first that
    /// fails.
    pub async fn answers(&self, rows: impl Iterator<Item = Vec<f32>>) -> Result<Vec<Answer>> {
        let mut rows = rows.peekable();
        let mut out = Vec::new();
        // Dropped with the call, the engine takes its questions back.
        let stop = Cancel::new();
        while rows.peek().is_some() {
            let some: Vec<Vec<f32>> = rows.by_ref().take(AT_ONCE).collect();
            for a in self.engine.answer_all(&self.m, some, &stop).await {
                out.push(a.map_err(|f| unanswered(&f))?);
            }
        }
        Ok(out)
    }

    pub async fn answer(&self, row: Vec<f32>) -> Result<Answer> {
        let mut all = self.answers(std::iter::once(row)).await?;
        all.pop().ok_or_else(|| silent("the model gave no answer"))
    }

    fn number(&self) -> bool {
        self.m.kind.answers == output::NUMBER
    }

    /// The answer explained: the chance of label k, or the number.
    fn value(&self, a: &Answer, k: usize) -> Result<f64> {
        if self.number() {
            let first = a.output.first().map(|v| f64::from(*v));
            return first.ok_or_else(|| silent("the model gave no number"));
        }
        Ok(a.probability.get(k).map_or(0.0, |v| f64::from(*v)))
    }

    /// The label the model gives for these chances, as `Predict` gives it:
    /// the likeliest, or by a yes or no model's cut-off, which needn't be
    /// the likelier one.
    pub fn top(&self, a: &Answer) -> usize {
        let labels = &self.m.spec.labels;
        if self.m.cutoff.on() && a.probability.len() == 2 {
            let first = a.top_with(labels, 1, &self.m.cutoff).into_iter().next();
            let at = first.and_then(|g| labels.iter().position(|l| *l == g.label));
            if let Some(at) = at {
                return at;
            }
        }
        largest(&a.probability)
    }

    pub fn label(&self, k: usize) -> String {
        let label = self.m.spec.labels.get(k).cloned();
        label.unwrap_or_else(|| k.to_string())
    }

    /// Which label to explain: the one asked for, or the model's own
    /// answer.
    async fn explained(&self, row: &[f32], label: &str) -> Result<usize> {
        let a = self.answer(row.to_vec()).await?;
        if label.is_empty() {
            return Ok(self.top(&a));
        }
        let labels = &self.m.spec.labels;
        labels.iter().position(|l| l == label).ok_or_else(|| {
            invalid(&format!(
                "{} doesn't answer {}; it answers {}.",
                self.m.name,
                go_quote(label),
                few(labels, 8)
            ))
        })
    }

    /// Works out each column's effect on the model's answer to `row`: on
    /// the chance of `label` (its own answer when empty), or on its number.
    /// `budget` bounds how many rows an estimate asks.
    async fn explain(&self, row: Row, label: &str, budget: usize) -> Result<Explained> {
        let cells = self.row(&row);
        let numbers = self.read(cells.clone()).await?;
        let mut out = Explained::default();
        let mut k = 0;
        if !self.number() {
            k = self.explained(&numbers, label).await?;
            out.label = self.label(k);
        }
        let differs = |p: &&Part| numbers.get(p.at.clone()) != self.typical.get(p.at.clone());
        let players: Vec<&Part> = self.parts.iter().filter(differs).collect();
        let n = players.len();
        if n > MOST_COLUMNS {
            return Err(invalid(&format!("This row differs from the typical one in {n} columns; at most {MOST_COLUMNS} can be explained.")));
        }
        out.exact = n <= EXACT_COLUMNS;
        let orders = if out.exact {
            Vec::new()
        } else {
            orders(seed(&players, &cells), n, budget)
        };
        let masks = masks(n, &orders);
        let mix = |mask: &u64| {
            let mut mixed = self.typical.clone();
            for (i, p) in players.iter().enumerate() {
                if mask >> i & 1 == 1 {
                    put(&mut mixed, &p.at, numbers.get(p.at.clone()));
                }
            }
            mixed
        };
        let mut values = Vec::with_capacity(masks.len());
        for a in self.answers(masks.iter().map(mix)).await? {
            values.push(self.value(&a, k)?);
        }
        let asked = Asked { masks, values };
        out.value = asked.of(all(n));
        out.typical = asked.of(0);
        let effects = if out.exact {
            exactly(n, &asked)
        } else {
            estimated(n, &orders, &asked)
        };
        let named = players.iter().zip(effects);
        out.effects = named.map(|(p, e)| (p.column.name.clone(), e)).collect();
        Ok(out)
    }
}

/// Puts a column's numbers in place.
pub(super) fn put(row: &mut [f32], at: &Range<usize>, numbers: Option<&[f32]>) {
    if let (Some(to), Some(from)) = (row.get_mut(at.clone()), numbers) {
        for (t, f) in to.iter_mut().zip(from) {
            *t = *f;
        }
    }
}

/// One row's explanation.
#[derive(Default)]
struct Explained {
    label: String,
    value: f64,
    typical: f64,
    /// By column, for those that differ.
    effects: HashMap<String, f64>,
    exact: bool,
}

/// The mix with every one of n columns from the row.
fn all(n: usize) -> u64 {
    (1u64 << n.min(63)) - 1
}

/// Which mixes were asked, from the least, and what each gave.
struct Asked {
    masks: Vec<u64>,
    values: Vec<f64>,
}

impl Asked {
    fn of(&self, mask: u64) -> f64 {
        let at = self.masks.binary_search(&mask).ok();
        at.and_then(|i| self.values.get(i)).copied().unwrap_or(0.0)
    }
}

/// The mixes to ask: all there are of n columns, or those the orders go
/// through.
fn masks(n: usize, orders: &[Vec<usize>]) -> Vec<u64> {
    if orders.is_empty() {
        return (0..=all(n)).collect();
    }
    let mut masks = vec![0, all(n)];
    for o in orders {
        masks.extend(o.iter().scan(0u64, |m, p| {
            *m |= 1 << p;
            Some(*m)
        }));
    }
    masks.sort_unstable();
    masks.dedup();
    masks
}

/// What the row's own cells make of a hash, so that the same row gets the
/// same explanation: Go's FNV-1a.
fn seed(players: &[&Part], cells: &Row) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325_u64;
    for p in players {
        let name = &p.column.name;
        let cell = cells.get(name).map_or("", String::as_str);
        for b in format!("{name}={cell}\0").bytes() {
            h = (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3);
        }
    }
    h
}

/// Orders to add n columns in, each with its reverse.
fn orders(seed: u64, n: usize, budget: usize) -> Vec<Vec<usize>> {
    let mut rng = Rand::new(Pcg::new(seed, u64::try_from(n).unwrap_or(0)));
    let most = (2 * (budget / (2 * n.max(1)))).max(2);
    let mut out = Vec::with_capacity(most);
    while out.len() < most {
        let o = rng.perm(n);
        let back = o.iter().rev().copied().collect();
        out.push(o);
        out.push(back);
    }
    out
}

/// The effect of each of n columns from every mix:
/// Σ over mixes S without j of |S|!(n-|S|-1)!/n! (f(S+j) - f(S)).
fn exactly(n: usize, asked: &Asked) -> Vec<f64> {
    let factorial = |k: usize| (1..=k).map(|v| v as f64).product::<f64>();
    let weights: Vec<f64> = (0..n)
        .map(|s| factorial(s) * factorial(n - s - 1) / factorial(n))
        .collect();
    let mut out = vec![0.0; n];
    for (m, v) in asked.masks.iter().zip(&asked.values) {
        let size = usize::try_from(m.count_ones()).unwrap_or(0);
        let Some(w) = weights.get(size) else { continue };
        for (j, effect) in out.iter_mut().enumerate() {
            if m >> j & 1 == 0 {
                *effect += w * (asked.of(m | 1 << j) - v);
            }
        }
    }
    out
}

/// The average change each of n columns makes over the orders.
fn estimated(n: usize, orders: &[Vec<usize>], asked: &Asked) -> Vec<f64> {
    let mut out = vec![0.0; n];
    for o in orders {
        let mut m = 0;
        for p in o {
            let next = m | 1 << p;
            if let Some(effect) = out.get_mut(*p) {
                *effect += asked.of(next) - asked.of(m);
            }
            m = next;
        }
    }
    let count = orders.len().max(1) as f64;
    out.into_iter().map(|v| v / count).collect()
}

/// The first rows of the examples kept at `path`.
fn first_rows(path: &std::path::Path) -> Vec<Row> {
    let Ok((header, mut rows)) = Rows::open(path) else {
        return Vec::new();
    };
    let header: Vec<String> = header.iter().map(|h| clean_header(h)).collect();
    let mut out = Vec::with_capacity(OVERVIEW_ROWS);
    let mut rec = Record::default();
    while out.len() < OVERVIEW_ROWS && rows.next(&mut rec).unwrap_or(false) {
        let cells = header.iter().cloned().zip(rec.fields().iter().cloned());
        out.push(cells.collect());
    }
    out
}

impl Asks {
    /// What explains the answers of the model with this id, for a caller
    /// who may ask it. Go's `newExplainer`.
    pub(super) async fn explainer(
        &self,
        db: &AsyncPgDb,
        p: &Principal,
        id: &str,
    ) -> Result<(Rc<crate::asking::Shelved>, Explainer)> {
        let s = self.model(db, p, id).await?;
        let e = Explainer::new(self.engine().clone(), ready(&s)?.clone())?;
        Ok((s, e))
    }

    /// Go's `Explain`.
    pub(super) async fn explain(
        self: &Rc<Self>,
        ctx: Ctx,
        req: pb::ExplainRequest,
    ) -> Result<pb::ExplainResponse> {
        let p = caller(&ctx)?;
        let db = self.db().await?;
        let (_, e) = self.explainer(&db, p, &req.model_id).await?;
        self.admit(&ctx, &db, p).await?;
        let budget = EXPLAIN_BUDGET;
        let x = e.explain(req.fields.clone(), &req.label, budget).await?;
        let moved = e.parts.iter().filter_map(|part| {
            let c = &part.column;
            Some(pb::Contribution {
                effect: *x.effects.get(&c.name)?,
                column: c.name.clone(),
                value: req.fields.get(&c.name).cloned().unwrap_or_default(),
                typical: shown(c, &part.typical),
            })
        });
        let mut contributions: Vec<pb::Contribution> = moved.collect();
        contributions.sort_by(|a, b| b.effect.abs().total_cmp(&a.effect.abs()));
        Ok(pb::ExplainResponse {
            number: e.number(),
            label: x.label,
            value: x.value,
            typical: x.typical,
            contributions,
            exact: x.exact,
        })
    }

    /// Go's `ExplainModel`.
    pub(super) async fn explain_model(
        self: &Rc<Self>,
        ctx: Ctx,
        req: pb::ExplainModelRequest,
    ) -> Result<pb::ExplainModelResponse> {
        let p = caller(&ctx)?;
        let db = self.db().await?;
        let (m, e) = self.explainer(&db, p, &req.model_id).await?;
        self.admit(&ctx, &db, p).await?;
        let (rows, source) = self.overview_rows(&db, &m.row).await?;
        if rows.is_empty() {
            return Err(precondition(&format!(
                "There are no rows to work it out from yet: ask {} a few questions first.",
                m.row.name
            )));
        }
        let count = rows.len();
        let mut total: HashMap<String, f64> = HashMap::new();
        for row in rows {
            for (column, effect) in e.explain(row, "", OVERVIEW_BUDGET).await?.effects {
                *total.entry(column).or_default() += effect.abs();
            }
        }
        let importance = |c: &Column| total.get(&c.name).map_or(0.0, |t| t / count as f64);
        let sum: f64 = e.parts.iter().map(|p| importance(&p.column)).sum();
        let each = e.parts.iter().map(|p| {
            let importance = importance(&p.column);
            pb::ColumnImportance {
                column: p.column.name.clone(),
                importance,
                share: if sum > 0.0 { importance / sum } else { 0.0 },
            }
        });
        let mut columns: Vec<pb::ColumnImportance> = each.collect();
        columns.sort_by(|a, b| b.importance.total_cmp(&a.importance));
        Ok(pb::ExplainModelResponse {
            columns,
            rows: i32::try_from(count).unwrap_or(i32::MAX),
            source: source.to_owned(),
            number: e.number(),
        })
    }

    /// The rows a model's overview averages: the questions it was asked
    /// lately, or before any, the first examples it learned from.
    async fn overview_rows(
        &self,
        db: &AsyncPgDb,
        m: &tables::MlModel,
    ) -> Result<(Vec<Row>, &'static str)> {
        let asked = tables::Answer::query()
            .filter(tables::Answer::MODEL_ID.eq(m.id.clone()))
            .filter(tables::Answer::SHADOW_OF.eq(String::new()))
            .order_by(tables::Answer::CREATE_TIME.desc())
            .limit(OVERVIEW_ANSWERS)
            .pluck_async(db, tables::Answer::FIELDS)
            .await
            .map_err(|e| internal("list answers", e))?;
        let rows = asked.iter().filter_map(quality::store::fields);
        let rows: Vec<Row> = rows.take(OVERVIEW_ROWS).collect();
        if !rows.is_empty() {
            return Ok((rows, "answers"));
        }
        if m.job_id.is_empty() {
            return Ok((Vec::new(), ""));
        }
        // Without its examples a model has no overview, whatever the
        // reason.
        let Ok(Some(j)) = store::job(db, &m.job_id).await else {
            return Ok((Vec::new(), ""));
        };
        let path = std::path::Path::new(self.engine().data())
            .join("datasets")
            .join(format!("{}.csv", j.dataset_id));
        let rows = files::aside(move || first_rows(&path)).await;
        Ok((rows, "examples"))
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    /// A model that adds up what columns do, two of them together.
    fn asked(n: usize, orders: &[Vec<usize>]) -> Asked {
        let masks = masks(n, orders);
        let value = |m: &u64| {
            let has = |i: usize| f64::from(u8::from(m >> i & 1 == 1));
            1.0 + 2.0 * has(0) - 3.0 * has(1) + 4.0 * has(0) * has(2)
        };
        let values = masks.iter().map(value).collect();
        Asked { masks, values }
    }

    #[test]
    fn effects_add_up_to_the_answer() {
        let near = |a: f64, b: f64| assert!((a - b).abs() < 1e-9, "{a} is not {b}");
        let every = asked(4, &[]);
        assert_eq!(every.masks.len(), 16);
        let effects = exactly(4, &every);
        for (got, want) in effects.iter().zip([4.0, -3.0, 2.0, 0.0]) {
            near(*got, want);
        }
        let orders = orders(7, 12, 96);
        assert_eq!(orders.len(), 8);
        assert!(orders[0].iter().rev().eq(orders[1].iter()));
        let some = asked(12, &orders);
        let effects = estimated(12, &orders, &some);
        near(effects.iter().sum(), some.of(all(12)) - some.of(0));
        near(effects[1], -3.0);
        // No column differs: there is one mix.
        assert_eq!(masks(0, &[]), [0]);
        assert!(exactly(0, &asked(0, &[])).is_empty());
    }

    #[test]
    fn numbers_are_written_as_their_column_reads_them() {
        let mut c = Column {
            kind: NUMBER.into(),
            fill: 1.25,
            ..Column::default()
        };
        assert_eq!(written(&c, 1234.5), "1234");
        assert_eq!(written(&c, 1.125), "1.125");
        assert_eq!(written(&c, 11_120.0), "1.112e+04");
        c.reads = "comma".into();
        assert_eq!(written(&c, 1.125), "1.1250");
        assert_eq!(typical_cell(&c), "1.25");
        assert_eq!(shown(&c, ""), "empty");
        c.kind = YES_NO.into();
        assert_eq!(
            (typical_cell(&c).as_str(), shown(&c, "").as_str()),
            ("", "no")
        );
    }
}
