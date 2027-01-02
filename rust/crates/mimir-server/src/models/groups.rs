// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Checking a model across groups (`CheckGroups`): the rows its run kept aside,
//! which it never learned from, are asked again, and how often it is right is
//! counted for each value of a column, or each band of a number column. When it
//! learned from every row in the end, or it can't be told anymore which it did,
//! nobody is asked and the answer says so.
//!
//! The table is read whole to split it as the run did, by one caller at a
//! time; at most [`MAX_ROWS`] of its rows are kept to be asked.

use std::collections::{HashMap, HashSet};
use std::io::ErrorKind;
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

use kakarot::grpcx;
use kakarot::{Code, Ctx, Endpoint, Error, Result};
use mimir_api::mimir::v1 as pb;
use mimir_arch::ask::{encode, Files};
use mimir_arch::registry::{input, output};
use mimir_arch::Architecture;
use mimir_data::schema::parse_number;
use mimir_runtime::{Answer, Cancel};
use mimir_store as tables;
use mimir_training::frozen::without_tests;
use mimir_training::holdout::{held_out_rows, uses_every_row, without};
use mimir_training::score::wilson;
use mimir_training::{Report, Settings};
use regex::Regex;
use stormbreaker::driver::postgres::AsyncPgDb;

use super::service::{caller, invalid, precondition, ModelService, Models};
use super::store;
use crate::asking::{self, Engine, Fault, Ready};
use crate::benchmarks::store as benchmarks;
use crate::csv;
use crate::datasets::archs::TABLE;
use crate::datasets::store as datasets;
use crate::files::aside;
use crate::predict::places::Places;
use crate::quality::answers::matches_truth;
use crate::rows::clean_header;
use crate::text::go_quote;
use crate::training::datasets::{dataset_of, source};
use crate::training::rows::{job_of, read};
use crate::usage::Meter;

/// The most held-out rows scored.
const MAX_ROWS: usize = 2000;
/// The fewest rows in a group to say how it does.
const MIN_ROWS: usize = 20;
/// How much lower, as a share, a group's score must be than the other
/// rows' to be called much worse.
const GAP: f64 = 0.10;
/// The most values of a column shown as groups of their own; the rest are
/// gathered as "other".
const MAX_VALUES: usize = 12;
/// How many bands a number column is split into.
const BANDS: usize = 4;
/// How long scoring the rows may take.
const LIMIT: Duration = Duration::from_secs(5 * 60);
const TOO_LONG: &str = "Scoring took longer than 5m0s and was stopped.";
/// How many rows are read for the model at a time.
const PAGE: usize = 256;

/// What a model's examples that are gone or broken say.
const UNREAD: &str = "The examples this model learned from can't be read.";
/// What one says that none of its examples are new to: it was asked to learn
/// from every row in the end, or its kind does so by itself.
const KNOWS_ALL: &str = "This model learned from every row in the end, so none are left to check it on fairly. Teach it again with \"Learn from every row at the end\" switched off.";
const USES_ALL: &str =
    "This kind of model uses every row to learn, so none are left to check it on fairly.";

/// Names of columns people often check a model across.
static WORDS: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new("(?i)region|area|city|province|kota|wilayah|branch|cabang|store|outlet|segment|gender|sex|age|usia|umur|channel|country|state|group|band|tier|type").ok()
});

/// Lets one table be read at a time.
pub struct Reading(Places);

impl Default for Reading {
    fn default() -> Reading {
        Reading(Places::new(1))
    }
}

/// What the call works with.
#[derive(Clone)]
pub struct Groups {
    pub models: Models,
    pub engine: Engine,
    pub meter: Arc<Meter>,
    pub reading: Arc<Reading>,
}

/// One scored row: its cell in the column split by, and whether the model
/// got it right.
struct Scored {
    cell: String,
    right: bool,
}

impl Groups {
    /// Adds `CheckGroups` to `svc`.
    pub fn add_calls(&self, svc: &grpcx::Service<ModelService>) {
        let s = self.clone();
        let call = async move |ctx: Ctx, req: pb::CheckGroupsRequest| s.check(ctx, req).await;
        svc.unary("CheckGroups", Endpoint::new(call));
    }

    async fn check(
        &self,
        ctx: Ctx,
        req: pb::CheckGroupsRequest,
    ) -> Result<pb::CheckGroupsResponse> {
        let p = caller(&ctx)?;
        let db = self.models.db().await?;
        let m = self.models.get(&db, p, &req.model_id).await?;
        let kind = splittable(asking::kind(&db, &m.architecture).await?, &m)?;
        let admitted = self.meter.admit(&db, p).await;
        admitted.map_err(|e| e.answer(&ctx))?;
        let (examples, run) = learned_from(&db, &m).await?;
        let target = examples.target.clone();
        let ready = Ready::live(self.engine.data(), &m, &kind).await;
        let (held, by) = self.held_out(examples, run, &ready).await?;
        let mut res = pb::CheckGroupsResponse {
            number: kind.answers == output::NUMBER,
            held_out_by: by,
            columns: held.header.clone(),
            ..Default::default()
        };
        res.columns.retain(|c| *c != target);
        res.column = if req.column.is_empty() {
            likely(&res.columns, &held)
        } else if res.columns.contains(&req.column) {
            req.column
        } else {
            return Err(invalid(&format!(
                "The examples have no {} column to split by.",
                go_quote(&req.column)
            )));
        };
        if res.column.is_empty() {
            return Ok(res);
        }
        let exam = Exam {
            held,
            target,
            column: res.column.clone(),
            number: res.number,
            ready,
        };
        let scored = self.score(exam).await?;
        if scored.is_empty() {
            return Err(precondition("None of the rows kept aside could be scored."));
        }
        Ok(split(res, &scored))
    }

    /// The rows the run that taught this model kept aside, and the date column
    /// they are the latest by, if any.
    async fn held_out(
        &self,
        d: tables::Dataset,
        run: Run,
        model: &Ready,
    ) -> Result<(Held, String)> {
        let turn = self.reading.0.take().await;
        let data = self.models.data.clone();
        let (kind, columns) = (model.kind.clone(), model.columns.clone());
        let read = move || {
            // To the end, also when the caller has left.
            let _turn = turn;
            let Run {
                settings,
                report,
                benchmarks,
                renewed,
            } = run;
            let d = dataset_of(d);
            let mut src = source(&data, &d).map_err(|_| UNREAD.to_owned())?;
            let tests = frozen(&data, &benchmarks).map_err(|_| UNREAD.to_owned())?;
            let left = match names_benchmarks(&report) {
                true => without_tests(&src.file, &tests, &d.fixes),
                false => without(&src.file, &tests),
            };
            let found = left.and_then(|left| {
                if let Some((file, _)) = left {
                    src.file = file.into();
                }
                held_out_rows(&src, &kind, &settings, &report, &columns, renewed)
            });
            let (rows, by) = found
                .map_err(|e| {
                    format!("The examples this model learned from can't be split again: {e}")
                })?
                .filter(|(rows, _)| !rows.is_empty())
                .ok_or("Its run kept no rows aside to score it on, so there's nothing to split. Teach it again with some rows kept aside.")?;
            let held = Held::read(&src.file, &src.target, &rows, MAX_ROWS);
            Ok((held.ok_or(UNREAD)?, by))
        };
        aside(read).await.map_err(|why: String| precondition(&why))
    }

    /// Asks the model about each row and says which it gets right. A row it
    /// can't be asked about is passed over.
    async fn score(&self, exam: Exam) -> Result<Vec<Scored>> {
        let until = Instant::now() + LIMIT;
        let stop = Cancel::until(until);
        let mut scored = Vec::with_capacity(exam.held.rows.len());
        let exam = Arc::new(exam);
        for from in (0..exam.held.rows.len()).step_by(PAGE) {
            let e = exam.clone();
            let (asked, inputs) = aside(move || e.page(from)).await;
            let answers = self.engine.answer_all(&exam.ready, inputs, &stop).await;
            let e = exam.clone();
            let marked = aside(move || e.mark(&asked, answers)).await;
            scored.extend(marked.map_err(|e| {
                if Instant::now() >= until {
                    Error::new(Code::TIMEOUT, TOO_LONG)
                } else {
                    Error::new(Code::UNAVAILABLE, format!("The model couldn't answer: {e}"))
                }
            })?);
        }
        Ok(scored)
    }
}

/// The kind of a model whose held-out rows can be split, or why it can't.
fn splittable(kind: Option<Architecture>, m: &tables::MlModel) -> Result<Architecture> {
    let Some(kind) = kind else {
        return Err(precondition(&format!(
            "This model's type ({}) isn't available on this server anymore.",
            m.architecture
        )));
    };
    let plain = kind.input == input::TABLE && !kind.fixed();
    if !plain || ![output::CLASS, output::NUMBER].contains(&kind.answers.as_str()) {
        return Err(invalid(&format!("{} doesn't read rows of a table and answer with a label or a number, so its answers can't be split by a column.", m.name)));
    }
    if m.job_id.is_empty() {
        return Err(precondition(&format!(
            "{} was uploaded as a file, not taught here, so the rows it was scored on are unknown.",
            m.name
        )));
    }
    if uses_every_row(&kind) {
        return Err(precondition(USES_ALL));
    }
    Ok(kind)
}

/// What the run that taught a model did with its examples.
struct Run {
    settings: Settings,
    report: Report,
    /// The benchmarks whose rows it left out.
    benchmarks: Vec<String>,
    /// The examples were read again from where they came since then.
    renewed: bool,
}

/// The examples a model learned from, and its run; or why there are none of
/// them it can be checked on.
async fn learned_from(db: &AsyncPgDb, m: &tables::MlModel) -> Result<(tables::Dataset, Run)> {
    let Some(mut j) = store::job(db, &m.job_id).await? else {
        return Err(precondition(
            "The run that taught this model was deleted, so the rows it was scored on are unknown.",
        ));
    };
    let Some(d) = datasets::get(db, &j.dataset_id).await? else {
        return Err(precondition("The examples this model learned from were deleted, so the rows it was scored on are gone."));
    };
    if d.kind != TABLE {
        return Err(invalid(&format!(
            "{} learned from photos with a table, which can't be split by a column here yet.",
            m.name
        )));
    }
    let (began, report) = (j.start_time, read::<Report>(j.report.take()));
    let settings = job_of(j).settings;
    if report.knows_all(&settings) {
        return Err(precondition(KNOWS_ALL));
    }
    let benchmarks = if names_benchmarks(&report) {
        report.benchmarks.clone()
    } else {
        // Such a run went by the benchmarks there were of these very examples.
        let all = benchmarks::of_dataset(db, &d.id).await?;
        let there = |b: &tables::Benchmark| began.is_none_or(|began| b.create_time < began);
        let there = all.into_iter().filter(|b| b.dataset_id == d.id && there(b));
        there.map(|b| b.id).collect()
    };
    let run = Run {
        settings,
        report,
        benchmarks,
        renewed: began.is_some_and(|began| d.refresh_time.is_some_and(|read| read > began)),
    };
    Ok((d, run))
}

/// Whether a run's report names the benchmarks whose rows it left out, if there
/// were any. Those of the runs up to version 0.7.1 only say how many rows that
/// was.
fn names_benchmarks(made: &Report) -> bool {
    made.last_ticket > 0 || !made.kept_by.is_empty() || !made.benchmarks.is_empty()
}

/// The rows these benchmarks test on, of which no model learns. One whose file
/// is gone has none left.
fn frozen(data: &str, ids: &[String]) -> std::io::Result<Vec<Vec<u8>>> {
    let rows = |id: &String| match std::fs::read(benchmarks::path(data, id)) {
        Err(e) if e.kind() == ErrorKind::NotFound => None,
        rows => Some(rows),
    };
    ids.iter().filter_map(rows).collect()
}

/// Rows of a table, their cells trimmed.
struct Held {
    header: Vec<String>,
    rows: Vec<Vec<String>>,
}

impl Held {
    /// The rows of a CSV that have an answer in `target` and whose place among
    /// those is in `held` (sorted), up to `most` of them evenly spread. None
    /// when they can't be read.
    fn read(file: &[u8], target: &str, held: &[usize], most: usize) -> Option<Held> {
        let mut r = csv::Reader::new(file);
        (r.fields_per_record, r.trim_leading_space) = (-1, true);
        let csv::Read::Record(header) = r.read() else {
            return None;
        };
        let header: Vec<String> = header.iter().map(|h| clean_header(h)).collect();
        let at = header.iter().position(|h| h == target)?;
        let want = spread(held, most);
        let (mut rows, mut n) = (Vec::with_capacity(want.len()), 0);
        loop {
            let row = match r.read() {
                csv::Read::Record(row) => row,
                csv::Read::Broken(_) => return None,
                csv::Read::End => break,
            };
            if row.get(at).is_none_or(|v| v.trim().is_empty()) {
                continue;
            }
            if want.contains(&n) {
                rows.push(row.iter().map(|v| v.trim().to_owned()).collect());
            }
            n += 1;
        }
        Some(Held { header, rows })
    }

    /// What a row holds in a column, "" where it is too short. Of columns
    /// with the same name, the last counts.
    fn cell<'a>(&self, row: &'a [String], column: &str) -> &'a str {
        let mut named = self.header.iter().zip(row).rev();
        named.find(|(h, _)| *h == column).map_or("", |(_, v)| v)
    }

    /// Every row's cell in a column.
    fn cells<'a>(&'a self, column: &'a str) -> impl Iterator<Item = &'a str> + Clone {
        self.rows.iter().map(move |r| self.cell(r, column))
    }
}

/// Up to `most` of the places in `held`, evenly spread.
#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)]
fn spread(held: &[usize], most: usize) -> HashSet<usize> {
    let step = (held.len() as f64 / most as f64).max(1.0);
    let places = std::iter::successors(Some(0.0), |i| Some(i + step));
    places
        .map_while(|i: f64| held.get(i as usize).copied())
        .collect()
}

/// What a model is asked again, and how its answers are marked.
struct Exam {
    held: Held,
    target: String,
    column: String,
    /// Whether the answers are numbers.
    number: bool,
    ready: Ready,
}

impl Exam {
    /// The [`PAGE`] rows after the first `from` the model can be asked
    /// about: their places, and how it reads them.
    fn page(&self, from: usize) -> (Vec<usize>, Vec<Vec<f32>>) {
        let m = &self.ready;
        let read = |h: &String| *h != self.target && m.reads(h);
        let page = self.held.rows.iter().enumerate().skip(from).take(PAGE);
        page.filter_map(|(i, row)| {
            let cells = self.held.header.iter().zip(row);
            let fields: HashMap<String, String> = cells
                .filter(|(h, _)| read(h))
                .map(|(h, v)| (h.clone(), v.clone()))
                .collect();
            let x = encode(&m.kind, &m.columns, &m.features, &fields, Files::default());
            Some((i, x.ok()?))
        })
        .unzip()
    }

    /// Which of the rows asked about were answered right.
    fn mark(
        &self,
        asked: &[usize],
        answers: Vec<std::result::Result<Answer, Fault>>,
    ) -> std::result::Result<Vec<Scored>, Fault> {
        let rows = asked.iter().filter_map(|&i| self.held.rows.get(i));
        let mut scored = Vec::with_capacity(asked.len());
        for (row, answer) in rows.zip(answers) {
            let real = self.held.cell(row, &self.target);
            if let Some(right) = self.right(&answer?, real) {
                let cell = self.held.cell(row, &self.column).to_owned();
                scored.push(Scored { cell, right });
            }
        }
        Ok(scored)
    }

    /// Whether an answer is the real one; None when that can't be told.
    fn right(&self, a: &Answer, real: &str) -> Option<bool> {
        if self.number {
            let (real, guess) = (parse_number(real)?, f64::from(*a.output.first()?));
            return Some(matches_truth(true, ("", guess), ("", real)));
        }
        let top = a.top_with(&self.ready.spec.labels, 1, &self.ready.cutoff);
        Some(top.first().is_some_and(|g| g.label == real))
    }
}

/// The column to split by first: one with a few values that repeat, whose name
/// says it groups rows (region, branch), else any with a few values, else a
/// number column named like one (age).
fn likely(columns: &[String], held: &Held) -> String {
    let named = |c: &str| WORDS.as_ref().is_some_and(|w| w.is_match(c));
    let few = |c: &str| {
        let mut seen = HashSet::new();
        for v in held.cells(c) {
            seen.insert(v);
            if seen.len() > MAX_VALUES {
                return false;
            }
        }
        seen.len() >= 2
    };
    let first = |pick: &dyn Fn(&str) -> bool| columns.iter().find(|c| pick(c));
    first(&|c| named(c) && few(c))
        .or_else(|| first(&few))
        .or_else(|| first(&|c| named(c) && numbers(held.cells(c))))
        .or(columns.first())
        .cloned()
        .unwrap_or_default()
}

/// Whether most filled cells of a column are numbers and they take more values
/// than make sense as groups of their own.
fn numbers<'a>(cells: impl Iterator<Item = &'a str>) -> bool {
    let (mut filled, mut nums, mut seen) = (0_usize, 0_usize, HashSet::new());
    for v in cells.filter(|v| !v.is_empty()) {
        filled += 1;
        nums += usize::from(parse_number(v).is_some());
        seen.insert(v);
    }
    filled > 0 && nums * 10 >= filled * 9 && seen.len() > MAX_VALUES
}

/// How many rows there are, and how many of them were answered right.
#[derive(Clone, Copy, Default)]
struct Count {
    rows: usize,
    right: usize,
}

#[allow(clippy::cast_precision_loss)]
impl Count {
    fn add(&mut self, s: &Scored) {
        self.rows += 1;
        self.right += usize::from(s.right);
    }

    fn share(self) -> f64 {
        self.right as f64 / self.rows as f64
    }

    fn range(self) -> (f64, f64) {
        wilson(self.right as f64, self.rows as f64)
    }

    fn few(self) -> bool {
        self.rows < MIN_ROWS
    }

    fn shown(self) -> i32 {
        i32::try_from(self.rows).unwrap_or(i32::MAX)
    }

    /// Whether these do much worse than the other rows of `all`: at least
    /// [`GAP`] lower, and lower than chance with so few rows explains.
    fn worse(self, all: Count) -> bool {
        let others = all.rows.saturating_sub(self.rows);
        if self.few() || others < MIN_ROWS {
            return false;
        }
        let right = all.share() * all.rows as f64 - self.share() * self.rows as f64;
        let rest = right / others as f64;
        self.share() + GAP <= rest + 1e-9 && self.range().1 < rest
    }
}

/// Splits scored rows, of which there is at least one, into groups and scores
/// each.
fn split(mut res: pb::CheckGroupsResponse, scored: &[Scored]) -> pb::CheckGroupsResponse {
    let mut all = Count::default();
    scored.iter().for_each(|s| all.add(s));
    (res.rows, res.right) = (all.shown(), all.share());
    (res.right_low, res.right_high) = all.range();
    res.banded = numbers(scored.iter().map(|s| s.cell.as_str()));
    let groups = if res.banded {
        bands(scored)
    } else {
        values(scored)
    };
    let filled = groups.into_iter().filter(|(_, n)| n.rows > 0);
    res.groups = filled
        .map(|(g, n)| {
            let (right_low, right_high) = n.range();
            pb::GroupScore {
                rows: n.shown(),
                right: n.share(),
                right_low,
                right_high,
                few: n.few(),
                worse: n.worse(all),
                ..g
            }
        })
        .collect();
    res
}

type Group = (pb::GroupScore, Count);

/// The groups of a number column: bands of about as many rows each, and
/// after them the rows without a number.
fn bands(scored: &[Scored]) -> Vec<Group> {
    let number = |s: &Scored| parse_number(&s.cell);
    let mut all: Vec<f64> = scored.iter().filter_map(number).collect();
    all.sort_by(f64::total_cmp);
    let mut cuts: Vec<f64> = Vec::with_capacity(BANDS);
    for cut in (1..BANDS).filter_map(|b| all.get(all.len() * b / BANDS)) {
        if cuts.last().is_none_or(|last| cut > last) {
            cuts.push(*cut);
        }
    }
    let ends = |i: usize| (i.checked_sub(1).and_then(|i| cuts.get(i)), cuts.get(i));
    let mut groups: Vec<Group> = (0..=cuts.len())
        .map(|i| {
            let (low, high) = ends(i);
            let band = pb::GroupScore {
                low: low.copied().unwrap_or_default(),
                high: high.copied().unwrap_or_default(),
                low_open: low.is_none(),
                high_open: high.is_none(),
                ..Default::default()
            };
            (band, Count::default())
        })
        .collect();
    let mut without = Count::default();
    for s in scored {
        let band = number(s).map(|v| cuts.partition_point(|c| *c <= v));
        match band.and_then(|i| groups.get_mut(i)) {
            Some((_, n)) => n.add(s),
            None => without.add(s),
        }
    }
    groups.push((pb::GroupScore::default(), without));
    groups
}

/// The groups of any other column: its values, most rows first, and after
/// them the less common ones together.
fn values(scored: &[Scored]) -> Vec<Group> {
    let mut of: HashMap<&str, Count> = HashMap::new();
    for s in scored {
        of.entry(&s.cell).or_default().add(s);
    }
    let mut of: Vec<(&str, Count)> = of.into_iter().collect();
    of.sort_unstable_by(|(a, x), (b, y)| y.rows.cmp(&x.rows).then(a.cmp(b)));
    // One value too many is shown rather than hidden as "other".
    let own = if of.len() == MAX_VALUES + 1 {
        of.len()
    } else {
        MAX_VALUES.min(of.len())
    };
    let (own, rest) = of.split_at_checked(own).unwrap_or_default();
    let named = |(name, n): &(&str, Count)| {
        let group = pb::GroupScore {
            name: (*name).to_owned(),
            ..Default::default()
        };
        (group, *n)
    };
    let mut groups: Vec<Group> = own.iter().map(named).collect();
    let other = rest.iter().fold(Count::default(), |sum, (_, n)| Count {
        rows: sum.rows + n.rows,
        right: sum.right + n.right,
    });
    let group = pb::GroupScore {
        other: true,
        ..Default::default()
    };
    groups.push((group, other));
    groups
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]
mod tests {
    use serde_json::{json, Value};

    use super::*;

    /// What Go's heldOutCells, likelyGroupColumn and fillGroups answer.
    fn go() -> Value {
        serde_json::from_str(include_str!("../../testdata/groups.json")).unwrap()
    }

    fn list(v: &Value) -> &[Value] {
        v.as_array().map_or(&[], Vec::as_slice)
    }

    fn texts(v: &Value) -> Vec<String> {
        let text = |v: &Value| v.as_str().unwrap().to_owned();
        list(v).iter().map(text).collect()
    }

    #[test]
    fn rows_are_found_again() {
        for (i, c) in list(&go()["cells"]).iter().enumerate() {
            let (file, target) = (c["file"].as_str().unwrap(), c["target"].as_str().unwrap());
            let number = |v: &Value| usize::try_from(v.as_u64().unwrap()).unwrap();
            let held: Vec<usize> = list(&c["held"]).iter().map(number).collect();
            let got = Held::read(file.as_bytes(), target, &held, number(&c["max"]));
            assert_eq!(got.is_none(), c["bad"] == true, "case {i}");
            let Some(got) = got else { continue };
            assert_eq!(got.header, texts(&c["header"]), "case {i}");
            let cells = |r: &Vec<String>| {
                let cell = |h: &String| got.cell(r, h).to_owned();
                got.header.iter().map(cell).collect::<Vec<_>>()
            };
            let rows: Vec<Vec<String>> = got.rows.iter().map(cells).collect();
            let want: Vec<Vec<String>> = list(&c["rows"]).iter().map(texts).collect();
            assert_eq!(rows, want, "case {i}");
            let mut columns = got.header.clone();
            columns.retain(|h| h != target);
            assert_eq!(likely(&columns, &got), c["likely"], "case {i}");
        }
    }

    #[test]
    fn rows_are_split() {
        for (i, c) in list(&go()["splits"]).iter().enumerate() {
            let right = list(&c["right"]).iter().map(|v| v == &json!(true));
            let cells = texts(&c["cells"]).into_iter().zip(right);
            let scored: Vec<Scored> = cells.map(|(cell, right)| Scored { cell, right }).collect();
            let got = split(pb::CheckGroupsResponse::default(), &scored);
            let group = |g: &pb::GroupScore| {
                json!({"name": g.name, "low": g.low, "high": g.high,
                    "low_open": g.low_open, "high_open": g.high_open, "other": g.other,
                    "rows": g.rows, "right": g.right, "right_low": g.right_low,
                    "right_high": g.right_high, "few": g.few, "worse": g.worse})
            };
            let groups: Vec<Value> = got.groups.iter().map(group).collect();
            let got = json!({"rows": got.rows, "right": got.right, "right_low": got.right_low,
                "right_high": got.right_high, "banded": got.banded, "groups": groups});
            assert!(same(&got, &c["want"]), "case {i}\n{got}\n{}", c["want"]);
        }
    }

    /// Whether two answers are the same; Go writes 1.0 as 1.
    fn same(a: &Value, b: &Value) -> bool {
        match (a, b) {
            (Value::Number(a), Value::Number(b)) => a.as_f64() == b.as_f64(),
            (Value::Array(a), Value::Array(b)) => {
                a.len() == b.len() && a.iter().zip(b).all(|(a, b)| same(a, b))
            }
            (Value::Object(a), Value::Object(b)) => {
                a.len() == b.len() && a.iter().all(|(k, a)| b.get(k).is_some_and(|b| same(a, b)))
            }
            _ => a == b,
        }
    }
}
