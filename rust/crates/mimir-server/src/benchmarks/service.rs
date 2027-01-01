// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! `BenchmarkService`: listing benchmarks, viewing one with its leaderboard,
//! freezing a new one from a table dataset or from uploaded rows, and deleting
//! one. Scoring models (`ScoreModels`) is in [`super::scoring`], for a server
//! that asks them itself.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use kakarot::grpcx::{self, Named};
use kakarot::{Code, Ctx, Error, Result};
use mimir_api::mimir::v1 as pb;
use mimir_arch::Architecture;
use mimir_store as tables;
use mimir_training::frozen::in_common;
use mimir_training::holdout::{freeze, MAX_BENCHMARK_ROWS};
use serde_json::Value;
use stormbreaker::driver::postgres::AsyncPgDb;

use super::learned::{self, Judge, LeftOut, Weights};
use super::report;
use super::store;
use crate::accounts::service::{actor, clean_name, timestamp, valid_id, Recorder};
use crate::auth::{internal, Guard};
use crate::csv;
use crate::datasets::archs::TABLE;
use crate::datasets::cleanup::fixes_of;
use crate::datasets::store as datasets;
use crate::db::Database;
use crate::files;
use crate::scorings::models::{self, caller, endpoint, invalid, job_status, JOB_SUCCEEDED, NUMBER};
use crate::text::go_quote;

kakarot::grpc_service!(pub BenchmarkService = "mimir.v1.BenchmarkService");

const DEFAULT_SHARE: f64 = 0.2;

const MAX_DESCRIPTION: usize = 500;

/// What the benchmark calls read from.
#[derive(Clone)]
pub struct Benchmarks {
    db: Database,
    /// The data folder: benchmarks/ and datasets/ are in it.
    data: String,
    record: Recorder,
    /// Which benchmarks' rows runs left out, as this core remembers it.
    left_out: LeftOut,
}

impl Benchmarks {
    pub fn new(db: Database, data: String, record: Recorder) -> Benchmarks {
        Benchmarks {
            db,
            data,
            record,
            left_out: LeftOut::default(),
        }
    }

    /// Tells which models learned from rows they are tested on.
    pub(super) fn judge<'a>(&'a self, db: &'a AsyncPgDb) -> Judge<'a> {
        Judge::new(db, &self.data, &self.left_out)
    }

    async fn db(&self) -> Result<AsyncPgDb> {
        self.db.get().await.map_err(|e| internal("database", e))
    }

    /// The service, behind `guard`.
    pub fn service(&self, guard: &Guard) -> grpcx::Service<BenchmarkService> {
        let s = Rc::new(self.clone());
        let svc = grpcx::Service::<BenchmarkService>::new(&[]);
        svc.intercept(guard.interceptor());
        svc.unary("ListBenchmarks", endpoint(&s, Benchmarks::list));
        svc.unary("GetBenchmark", endpoint(&s, Benchmarks::get));
        svc.unary("CreateBenchmark", endpoint(&s, Benchmarks::create));
        svc.unary("DeleteBenchmark", endpoint(&s, Benchmarks::delete));
        svc
    }

    async fn list(
        &self,
        ctx: Ctx,
        req: pb::ListBenchmarksRequest,
    ) -> Result<pb::ListBenchmarksResponse> {
        let p = caller(&ctx)?;
        let db = self.db().await?;
        let bs = store::list(&db, p.team()).await?;
        let names = dataset_names(&db, p.team()).await?;
        let mut judge = self.judge(&db);
        let mut res = pb::ListBenchmarksResponse::default();
        for b in &bs {
            if !req.dataset_id.is_empty() && b.dataset_id != req.dataset_id {
                continue;
            }
            let scores = store::scores(&db, &b.id).await?;
            let finished = scores.iter().filter(|s| s.status == JOB_SUCCEEDED);
            let learned = judge.learned(b, finished.map(learned::scored)).await?;
            let name = names.get(&b.dataset_id).map_or("", String::as_str);
            let mut bp = benchmark_proto(b, name, &scores, &learned);
            if let Some(top) = leader(b, &scores, &learned) {
                // As Go's store.Get, whichever team the model is in.
                if let Ok(Some(m)) = models::get(&db, &top.model_id).await {
                    bp.leader_name = m.name;
                }
            }
            res.benchmarks.push(bp);
        }
        Ok(res)
    }

    /// One of the caller's team's benchmarks, or "No such benchmark.".
    pub(super) async fn owned(
        &self,
        db: &AsyncPgDb,
        team: &str,
        id: &str,
    ) -> Result<tables::Benchmark> {
        let missing = || Error::new(Code::NOT_FOUND, "No such benchmark.");
        if !valid_id(id) {
            return Err(missing());
        }
        match store::get(db, id).await? {
            Some(b) if b.team_id.as_deref() == Some(team) => Ok(b),
            _ => Err(missing()),
        }
    }

    /// The benchmark, its leaderboard and the models that could still take it.
    async fn get(
        &self,
        ctx: Ctx,
        req: pb::GetBenchmarkRequest,
    ) -> Result<pb::GetBenchmarkResponse> {
        let p = caller(&ctx)?;
        let db = self.db().await?;
        let b = owned(&db, p.team(), &req.id).await?;
        let scores = store::scores(&db, &b.id).await?;
        let ms = models::list(&db, p.team()).await?;
        let reach: HashMap<&str, &tables::MlModel> = ms
            .iter()
            .filter(|m| p.access.allows(&m.id))
            .map(|m| (m.id.as_str(), m))
            .collect();
        let header = header(&self.data, &b.id).await?;
        let customs = datasets::customs(&db).await?;
        let scored: HashSet<&str> = scores.iter().map(|s| s.model_id.as_str()).collect();
        let could = |m: &&tables::MlModel| {
            let id = m.id.as_str();
            reach.contains_key(id) && !scored.contains(id) && fits(&b, &header, m, &customs).is_ok()
        };
        let candidates: Vec<&tables::MlModel> = ms.iter().filter(could).collect();
        let weights = scores.iter().map(learned::scored);
        let weights = weights.chain(candidates.iter().map(|m| learned::live(m)));
        let learned = self.judge(&db).learned(&b, weights).await?;
        let names = dataset_names(&db, p.team()).await?;
        let name = names.get(&b.dataset_id).map_or("", String::as_str);
        let mut bench = benchmark_proto(&b, name, &scores, &learned);
        let mut res = pb::GetBenchmarkResponse::default();
        let mut rank = 0;
        for sc in ranked(&b, &scores, &learned) {
            let Some(m) = reach.get(sc.model_id.as_str()) else {
                continue;
            };
            let mut sp = score_proto(sc, m, &learned);
            if sc.status == JOB_SUCCEEDED && !sp.learned {
                rank += 1;
                sp.rank = rank;
            }
            res.scores.push(sp);
        }
        if let Some(first) = res.scores.first() {
            if first.rank == 1 {
                bench.leader_name = first.model_name.clone();
            }
        }
        res.benchmark = Some(bench);
        for m in candidates {
            res.candidates.push(pb::Candidate {
                model_id: m.id.clone(),
                model_name: m.name.clone(),
                architecture: m.architecture.clone(),
                learned: learned.contains(&learned::live(m)),
            });
        }
        Ok(res)
    }

    /// A benchmark's column names.
    pub(super) async fn header(&self, id: &str) -> Result<Vec<String>> {
        let b = files::read(store::path(&self.data, id))
            .await
            .map_err(|e| internal("read benchmark", e))?;
        let mut r = csv::Reader::new(&b);
        r.trim_leading_space = true;
        match r.read() {
            csv::Read::Record(h) => Ok(h
                .into_iter()
                .map(|c| c.trim_start_matches('\u{feff}').trim().to_owned())
                .collect()),
            _ => Err(internal("read benchmark", "no header")),
        }
    }

    /// In rows taken from a dataset, bytes that aren't UTF-8 become the
    /// replacement sign, which is how every reader here reads them.
    async fn create(
        &self,
        ctx: Ctx,
        req: pb::CreateBenchmarkRequest,
    ) -> Result<pb::CreateBenchmarkResponse> {
        let p = caller(&ctx)?;
        let name = clean_name("benchmark", &req.name)?;
        let desc = req.description.trim();
        if desc.chars().count() > MAX_DESCRIPTION {
            return Err(invalid(format!(
                "Descriptions can be at most {MAX_DESCRIPTION} characters of text."
            )));
        }
        let db = self.db().await?;
        let missing = || Error::new(Code::NOT_FOUND, "No such dataset.");
        if !valid_id(&req.dataset_id) {
            return Err(missing());
        }
        let d = match datasets::get(&db, &req.dataset_id).await? {
            Some(d) if d.team_id.as_deref() == Some(p.team()) => d,
            _ => return Err(missing()),
        };
        if d.kind != TABLE {
            return Err(invalid(format!(
                "Benchmarks are made from a table dataset for now; {} isn't one.",
                d.name
            )));
        }
        let table = files::dataset(&self.data, &d.id)
            .await
            .map_err(|e| internal("read dataset", e))?;
        let (rows, n, own) = if !req.csv.is_empty() {
            let (up, d) = (req.csv, d.clone());
            let checked = files::work(up.len() + table.len(), move || {
                let (rows, n) = test_rows(plain_rows(&up, &d), &table, &d.target)?;
                let tests = [rows];
                let shared = in_common(&table, &tests, &fixes_of(&d.fixes));
                let [rows] = tests;
                Ok::<_, String>((rows, n, shared.is_ok_and(|n| n == 0)))
            });
            checked.await.map_err(invalid)?
        } else {
            let mut share = req.share;
            if share == 0.0 {
                share = DEFAULT_SHARE;
            }
            if share < 0.05 || share > 0.5 {
                return Err(invalid("Keep between 5% and 50% of the rows aside."));
            }
            let seed = fnv64a(&format!("{}{name}", d.id));
            let frozen = files::work(table.len(), move || {
                freeze(&table, share, seed, MAX_BENCHMARK_ROWS)
            });
            let (rows, n) = frozen.await.map_err(|e| match e {
                mimir_training::Error::Table(why) => invalid(why),
                e => invalid(e.to_string()),
            })?;
            (rows, n, false)
        };
        let kind = if d.number_target { NUMBER } else { "class" };
        let mut target = d.target.clone();
        if target.is_empty() {
            // A table without a named answer column answers with its last.
            if let csv::Read::Record(h) = csv::Reader::new(&rows).read() {
                if let Some(last) = h.last() {
                    target = last.trim_start_matches('\u{feff}').trim().to_owned();
                }
            }
        }
        let b = store::create(
            &db,
            &self.data,
            &store::New {
                name: &name,
                description: desc,
                dataset_id: &d.id,
                target: &target,
                kind,
                rows: i64::try_from(n).unwrap_or(i64::MAX),
                own,
                created_by: &actor(p),
                team_id: p.team(),
            },
            rows,
        )
        .await?;
        self.record
            .audit(
                p,
                "benchmark.created",
                &b.name,
                &format!("{n} rows from {}", d.name),
            )
            .await;
        Ok(pb::CreateBenchmarkResponse {
            benchmark: Some(benchmark_proto(&b, &d.name, &[], &HashSet::new())),
        })
    }

    async fn delete(
        &self,
        ctx: Ctx,
        req: pb::DeleteBenchmarkRequest,
    ) -> Result<pb::DeleteBenchmarkResponse> {
        let p = caller(&ctx)?;
        let db = self.db().await?;
        let b = owned(&db, p.team(), &req.id).await?;
        // Gone meanwhile reads as deleted.
        store::delete(&db, &self.data, &b.id).await?;
        self.record.audit(p, "benchmark.deleted", &b.name, "").await;
        Ok(pb::DeleteBenchmarkResponse::default())
    }
}

/// One of the caller's team's benchmarks, or "No such benchmark.".
pub(super) async fn owned(db: &AsyncPgDb, team: &str, id: &str) -> Result<tables::Benchmark> {
    let missing = || Error::new(Code::NOT_FOUND, "No such benchmark.");
    if !valid_id(id) {
        return Err(missing());
    }
    match store::get(db, id).await? {
        Some(b) if b.team_id.as_deref() == Some(team) => Ok(b),
        _ => Err(missing()),
    }
}

/// A benchmark's column names.
pub(super) async fn header(data: &str, id: &str) -> Result<Vec<String>> {
    let b = files::read(store::path(data, id))
        .await
        .map_err(|e| internal("read benchmark", e))?;
    let mut r = csv::Reader::new(&b);
    r.trim_leading_space = true;
    match r.read() {
        csv::Read::Record(h) => Ok(h
            .into_iter()
            .map(|c| c.trim_start_matches('\u{feff}').trim().to_owned())
            .collect()),
        _ => Err(internal("read benchmark", "no header")),
    }
}

/// The team's datasets by id.
pub async fn dataset_names(db: &AsyncPgDb, team: &str) -> Result<HashMap<String, String>> {
    datasets::names(db, team).await
}

/// Why model m can't take benchmark b, whose columns are header.
pub fn fits(
    b: &tables::Benchmark,
    header: &[String],
    m: &tables::MlModel,
    customs: &[Architecture],
) -> std::result::Result<(), String> {
    let Some(a) = models::lookup(&m.architecture, customs) else {
        return Err("its type isn't available on this server".to_owned());
    };
    if a.input != "table" || a.fixed() {
        return Err("it doesn't read table rows".to_owned());
    }
    let out = a.answers.as_str();
    if b.kind == NUMBER && out != NUMBER {
        return Err("it picks a label, and this test wants a number".to_owned());
    }
    if b.kind != NUMBER && out != models::CLASS && out != models::RANKED {
        return Err("it answers with a number, and this test wants a label".to_owned());
    }
    let cols = models::columns(m);
    if cols.is_empty() {
        return Err("it wasn't taught from a table".to_owned());
    }
    for c in &cols {
        if !header.contains(c) || *c == b.target {
            return Err(format!("the test has no {} column", go_quote(c)));
        }
    }
    Ok(())
}

/// Go's `hash/fnv` New64a over s.
pub(crate) fn fnv64a(s: &str) -> u64 {
    s.bytes().fold(0xcbf2_9ce4_8422_2325, |h: u64, b| {
        (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3)
    })
}

/// One answer is under a fifth of the examples.
#[allow(clippy::cast_precision_loss)]
fn rare(r: &Value) -> bool {
    let classes = r["classes"].as_array().map(Vec::as_slice).unwrap_or(&[]);
    let support = |c: &Value| c["support"].as_i64().unwrap_or(0);
    let total: i64 = classes.iter().map(support).sum();
    if total == 0 || classes.len() < 2 {
        return false;
    }
    classes
        .iter()
        .any(|c| (support(c) as f64) / (total as f64) < 0.2)
}

/// The headline of a test where one answer is rare.
const BALANCED: &str = "balanced score (macro F1)";

/// The headline score's name, and whether lower is better.
pub(super) fn metric(b: &tables::Benchmark, r: Option<&Value>) -> (&'static str, bool) {
    if b.kind == NUMBER {
        return ("average miss (MAE)", true);
    }
    if r.is_some_and(rare) {
        return (BALANCED, false);
    }
    ("right answers", false)
}

/// The number of a report the leaderboard goes by.
pub(super) fn headline(b: &tables::Benchmark, r: &Value) -> f64 {
    let of = match metric(b, Some(r)).0 {
        _ if b.kind == NUMBER => "mae",
        BALANCED => "macro_f1",
        _ => "accuracy",
    };
    r[of].as_f64().unwrap_or(0.0)
}

/// A stored report, when there is one.
fn report_of(v: &Value) -> Option<&Value> {
    v["kind"]
        .as_str()
        .is_some_and(|k| !k.is_empty())
        .then_some(v)
}

/// Where a score stands on the leaderboard: with the finished ones of models
/// to which the rows were new, with those of models that learned from some of
/// them, or with the unfinished.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Part {
    Ranked,
    Learned,
    Unfinished,
}

fn part(s: &tables::BenchmarkScore, learned: &HashSet<Weights>) -> Part {
    match s.status == JOB_SUCCEEDED {
        true if learned.contains(&learned::scored(s)) => Part::Learned,
        true => Part::Ranked,
        false => Part::Unfinished,
    }
}

/// The scores part by part, best first, the unfinished in the order asked for.
fn ranked<'a>(
    b: &tables::Benchmark,
    scores: &'a [tables::BenchmarkScore],
    learned: &HashSet<Weights>,
) -> Vec<&'a tables::BenchmarkScore> {
    let mut out: Vec<(Part, &tables::BenchmarkScore)> =
        scores.iter().map(|s| (part(s, learned), s)).collect();
    let lower = b.kind == NUMBER;
    out.sort_by(|(px, x), (py, y)| {
        let best = x.headline.total_cmp(&y.headline);
        let best = match (px, lower) {
            (Part::Unfinished, _) => Ordering::Equal,
            (_, true) => best,
            (_, false) => best.reverse(),
        };
        px.cmp(py).then(best).then_with(|| x.id.cmp(&y.id))
    });
    out.into_iter().map(|(_, s)| s).collect()
}

/// The best finished score of a model to which the rows were new.
fn leader<'a>(
    b: &tables::Benchmark,
    scores: &'a [tables::BenchmarkScore],
    learned: &HashSet<Weights>,
) -> Option<&'a tables::BenchmarkScore> {
    let first = ranked(b, scores, learned).into_iter().next();
    first.filter(|s| part(s, learned) == Part::Ranked)
}

fn benchmark_proto(
    b: &tables::Benchmark,
    dataset_name: &str,
    scores: &[tables::BenchmarkScore],
    learned: &HashSet<Weights>,
) -> pb::Benchmark {
    let mut sample: Option<&Value> = None;
    let mut scored = 0;
    for sc in scores {
        if sc.status == JOB_SUCCEEDED {
            scored += 1;
            if sample.is_none() {
                sample = report_of(&sc.report);
            }
        }
    }
    let (metric, lower) = metric(b, sample);
    pb::Benchmark {
        id: b.id.clone(),
        name: b.name.clone(),
        description: b.description.clone(),
        dataset_id: b.dataset_id.clone(),
        dataset_name: dataset_name.to_owned(),
        target: b.target.clone(),
        kind: b.kind.clone(),
        rows: b.rows,
        created_by: b.created_by.clone(),
        create_time: Some(timestamp(b.create_time)),
        metric: metric.to_owned(),
        lower_is_better: lower,
        scored,
        leader_headline: leader(b, scores, learned).map_or(0.0, |s| s.headline),
        ..pb::Benchmark::default()
    }
}

/// A score, without its rank. `learned` are the weights that learned from some
/// of the benchmark's rows.
pub(super) fn score_proto(
    sc: &tables::BenchmarkScore,
    m: &tables::MlModel,
    learned: &HashSet<Weights>,
) -> pb::BenchmarkScore {
    pb::BenchmarkScore {
        model_id: m.id.clone(),
        model_name: m.name.clone(),
        architecture: m.architecture.clone(),
        status: job_status(sc.status),
        error: sc.error.clone(),
        report: report::proto(&sc.report),
        headline: sc.headline,
        stale: sc.status == JOB_SUCCEEDED && sc.weights_sha != m.sha256,
        scored_time: sc.scored_at.map(timestamp),
        rank: 0,
        learned: learned.contains(&learned::scored(sc)),
    }
}

/// The paths of the methods served, for the front.
pub fn paths(svc: &grpcx::Service<BenchmarkService>) -> Vec<String> {
    svc.methods()
        .into_iter()
        .map(|m| format!("/{}/{m}", BenchmarkService::NAME))
        .collect()
}

/// Uploaded test rows with commas between their cells, put in plain form as
/// the dataset's columns are written (`training.Tidy`).
fn plain_rows(up: &[u8], d: &tables::Dataset) -> Vec<u8> {
    use crate::datasets::{schema::Column, tidy};
    let b = tidy::commas(up);
    let cols: Vec<Column> = d
        .columns
        .as_array()
        .map(|a| a.iter().map(Column::from_json).collect())
        .unwrap_or_default();
    if !cols.iter().any(|c| !c.reads.is_empty()) {
        return b;
    }
    let query = !d.driver.is_empty() && d.driver != "s3";
    tidy::read(&b, query, &cols).csv
}

/// Uploaded test rows checked against the table they test (the same columns,
/// with the answer column, and at most the row limit), and how many rows they
/// hold.
fn test_rows(
    up: Vec<u8>,
    table: &[u8],
    target: &str,
) -> std::result::Result<(Vec<u8>, usize), String> {
    fn reader(b: &[u8]) -> csv::Reader<'_> {
        let mut r = csv::Reader::new(b);
        r.trim_leading_space = true;
        r
    }
    fn header(r: &mut csv::Reader<'_>) -> Option<Vec<String>> {
        let csv::Read::Record(h) = r.read() else {
            return None;
        };
        Some(
            h.into_iter()
                .map(|c| c.strip_prefix('\u{feff}').unwrap_or(&c).trim().to_owned())
                .collect(),
        )
    }
    let want = header(&mut reader(table)).ok_or_else(|| "the dataset can't be read".to_owned())?;
    let mut r = reader(&up);
    let got =
        header(&mut r).ok_or_else(|| "the test rows aren't a CSV with a header".to_owned())?;
    let mut target = target.to_owned();
    if target.is_empty() {
        if let Some(last) = want.last() {
            target = last.clone();
        }
    }
    if !got.contains(&target) {
        return Err(format!(
            "the test rows need the answer column {}",
            go_quote(&target)
        ));
    }
    if let Some(c) = want.iter().find(|c| !got.contains(c)) {
        return Err(format!(
            "the test rows need the dataset's {} column",
            go_quote(c)
        ));
    }
    let mut n = 0;
    loop {
        match r.read() {
            csv::Read::Record(_) => n += 1,
            csv::Read::End => break,
            csv::Read::Broken(e) => return Err(format!("the test rows can't be read: {e}")),
        }
    }
    if n == 0 {
        return Err("the test has no rows".to_owned());
    }
    if n > MAX_BENCHMARK_ROWS {
        return Err(format!(
            "a test holds at most {} rows; this has {n}",
            MAX_BENCHMARK_ROWS
        ));
    }
    Ok((up, n))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;

    fn bench(kind: &str) -> tables::Benchmark {
        tables::Benchmark {
            id: "b".into(),
            create_time: chrono::Utc::now(),
            name: "n".into(),
            team_id: None,
            description: String::new(),
            dataset_id: String::new(),
            target: "y".into(),
            kind: kind.into(),
            rows: 1,
            created_by: String::new(),
        }
    }

    fn score(id: &str, status: i32, headline: f64) -> tables::BenchmarkScore {
        tables::BenchmarkScore {
            id: id.into(),
            create_time: chrono::Utc::now(),
            benchmark_id: "b".into(),
            model_id: format!("m{id}"),
            weights_sha: String::new(),
            status,
            error: String::new(),
            report: serde_json::json!({}),
            headline,
            scored_at: None,
        }
    }

    #[test]
    fn ranks() {
        let scores = vec![
            score("1", 1, 0.0),
            score("2", JOB_SUCCEEDED, 0.5),
            score("3", JOB_SUCCEEDED, 0.9),
            score("0", 4, 0.0),
        ];
        let ids =
            |v: Vec<&tables::BenchmarkScore>| v.iter().map(|s| s.id.clone()).collect::<Vec<_>>();
        let (class, number, none) = (bench("class"), bench("number"), HashSet::new());
        assert_eq!(ids(ranked(&class, &scores, &none)), ["3", "2", "0", "1"]);
        assert_eq!(ids(ranked(&number, &scores, &none)), ["2", "3", "0", "1"]);
        assert_eq!(leader(&class, &scores, &none).unwrap().id, "3");
        assert!(leader(&class, &scores[..1], &none).is_none());
    }

    #[test]
    fn models_that_learned_the_rows_come_after_the_others() {
        let mut scores = vec![
            score("1", 1, 0.0),
            score("2", JOB_SUCCEEDED, 0.5),
            score("3", JOB_SUCCEEDED, 0.9),
            score("4", JOB_SUCCEEDED, 0.7),
            score("5", JOB_SUCCEEDED, 1.0),
        ];
        let learned: HashSet<Weights> = scores[2..].iter().map(learned::scored).collect();
        let class = bench("class");
        let ids = |scores: &[tables::BenchmarkScore]| {
            let ranked = ranked(&class, scores, &learned);
            ranked.iter().map(|s| s.id.clone()).collect::<String>()
        };
        assert_eq!(ids(&scores), "25341");
        let shown = benchmark_proto(&class, "", &scores, &learned);
        assert_eq!((shown.scored, shown.leader_headline), (4, 0.5));
        // None of them is the best, even with nobody else there.
        let first = scores.remove(1);
        assert_eq!(ids(&scores), "5341");
        assert!(leader(&class, &scores, &learned).is_none());
        let shown = benchmark_proto(&class, "", &scores, &learned);
        assert_eq!((shown.scored, shown.leader_headline), (3, 0.0));
        // Taught again, a model has other weights.
        scores[1].weights_sha = "newer".into();
        assert_eq!(leader(&class, &scores, &learned).unwrap().id, "3");
        assert!(leader(&class, &[first], &learned).is_some());
    }

    #[test]
    fn names_the_metric() {
        let r = serde_json::json!({"kind":"class","classes":[{"support":1},{"support":9}]});
        assert_eq!(
            metric(&bench("class"), Some(&r)).0,
            "balanced score (macro F1)"
        );
        let even = serde_json::json!({"kind":"class","classes":[{"support":5},{"support":5}]});
        assert_eq!(metric(&bench("class"), Some(&even)).0, "right answers");
        assert_eq!(metric(&bench("number"), None), ("average miss (MAE)", true));
    }
}
