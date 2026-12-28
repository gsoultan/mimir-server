// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! `BenchmarkService`, answered as internal/api's benchmarks.go answers
//! it: listing benchmarks, viewing one with its leaderboard, freezing a new
//! one from a table dataset or from uploaded rows (put in plain form as
//! the dataset's columns are written, internal/tidy), and deleting one.
//! Scoring models (`ScoreModels`) runs them in the Go server's engine and
//! stays there. A table or upload with bytes that aren't UTF-8 is made by
//! the Go server, which keeps such bytes as they are.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;

use kakarot::grpcx::{self, Named};
use kakarot::{Code, Ctx, Error, Result};
use mimir_api::mimir::v1 as pb;
use mimir_store as tables;
use serde_json::Value;
use stormbreaker::driver::postgres::AsyncPgDb;

use super::freeze::{self, Refused};
use super::report;
use super::store;
use crate::accounts::service::{actor, clean_name, timestamp, valid_id, Recorder};
use crate::auth::{internal, Guard};
use crate::csv;
use crate::datasets::archs::{Trait, TABLE};
use crate::datasets::store as datasets;
use crate::db::Database;
use crate::front::pass_to_go;
use crate::scorings::models::{self, caller, endpoint, invalid, job_status, JOB_SUCCEEDED, NUMBER};
use crate::text::go_quote;
use crate::tidy;

kakarot::grpc_service!(pub BenchmarkService = "mimir.v1.BenchmarkService");

/// Go's `defaultShare`.
const DEFAULT_SHARE: f64 = 0.2;

/// Go's `MaxDescription`.
const MAX_DESCRIPTION: usize = 500;

/// What the benchmark calls read from.
#[derive(Clone)]
pub struct Benchmarks {
    db: Database,
    /// The Go server's data directory: benchmarks/ and datasets/ are in it.
    data: String,
    record: Recorder,
}

impl Benchmarks {
    pub fn new(db: Database, data: String, record: Recorder) -> Benchmarks {
        Benchmarks { db, data, record }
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

    /// Go's `ListBenchmarks`.
    async fn list(
        &self,
        ctx: Ctx,
        req: pb::ListBenchmarksRequest,
    ) -> Result<pb::ListBenchmarksResponse> {
        let p = caller(&ctx)?;
        let db = self.db().await?;
        let bs = store::list(&db, p.team()).await?;
        let names = dataset_names(&db, p.team()).await?;
        let mut res = pb::ListBenchmarksResponse::default();
        for b in &bs {
            if !req.dataset_id.is_empty() && b.dataset_id != req.dataset_id {
                continue;
            }
            let scores = store::scores(&db, &b.id).await?;
            let name = names.get(&b.dataset_id).map_or("", String::as_str);
            let mut bp = benchmark_proto(b, name, &scores);
            if let Some(top) = leader(b, &scores) {
                // As Go's store.Get, whichever team the model is in.
                if let Ok(Some(m)) = models::get(&db, &top.model_id).await {
                    bp.leader_name = m.name;
                }
            }
            res.benchmarks.push(bp);
        }
        Ok(res)
    }

    /// One of the caller's team's benchmarks, or "No such benchmark.". Go's
    /// `getBenchmark`.
    async fn owned(&self, db: &AsyncPgDb, team: &str, id: &str) -> Result<tables::Benchmark> {
        let missing = || Error::new(Code::NOT_FOUND, "No such benchmark.");
        if !valid_id(id) {
            return Err(missing());
        }
        match store::get(db, id).await? {
            Some(b) if b.team_id.as_deref() == Some(team) => Ok(b),
            _ => Err(missing()),
        }
    }

    /// Go's `GetBenchmark`: the benchmark, its leaderboard and the models
    /// that could still take it.
    async fn get(
        &self,
        ctx: Ctx,
        req: pb::GetBenchmarkRequest,
    ) -> Result<pb::GetBenchmarkResponse> {
        let p = caller(&ctx)?;
        let db = self.db().await?;
        let b = self.owned(&db, p.team(), &req.id).await?;
        let scores = store::scores(&db, &b.id).await?;
        let ms = models::list(&db, p.team()).await?;
        let reach: HashMap<&str, &tables::MlModel> = ms
            .iter()
            .filter(|m| p.access.allows(&m.id))
            .map(|m| (m.id.as_str(), m))
            .collect();
        let names = dataset_names(&db, p.team()).await?;
        let name = names.get(&b.dataset_id).map_or("", String::as_str);
        let mut bench = benchmark_proto(&b, name, &scores);
        let mut res = pb::GetBenchmarkResponse::default();
        let mut scored: HashSet<String> = HashSet::new();
        let mut rank = 0;
        for sc in ranked(&b, &scores) {
            scored.insert(sc.model_id.clone());
            let Some(m) = reach.get(sc.model_id.as_str()) else {
                continue;
            };
            let mut sp = score_proto(sc, m);
            if sc.status == JOB_SUCCEEDED {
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
        let header = self.header(&b.id)?;
        let customs = datasets::customs(&db).await?;
        for m in &ms {
            if reach.contains_key(m.id.as_str())
                && !scored.contains(&m.id)
                && fits(&b, &header, m, &customs).is_ok()
            {
                res.candidates.push(pb::Candidate {
                    model_id: m.id.clone(),
                    model_name: m.name.clone(),
                    architecture: m.architecture.clone(),
                });
            }
        }
        Ok(res)
    }

    /// Go's `benchmarkHeader`: a benchmark's column names.
    fn header(&self, id: &str) -> Result<Vec<String>> {
        let b = std::fs::read(store::path(&self.data, id))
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

    /// Go's `CreateBenchmark`. Uploaded rows go to the Go server.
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
        let table = self.read_dataset(&d.id)?;
        let unread = || pass_to_go(&ctx, "This table is read by the Go server.");
        let (rows, n) = if !req.csv.is_empty() {
            if std::str::from_utf8(&req.csv).is_err() || std::str::from_utf8(&table).is_err() {
                return Err(unread());
            }
            test_rows(plain_rows(&req.csv, &d), &table, &d.target).map_err(invalid)?
        } else {
            let mut share = req.share;
            if share == 0.0 {
                share = DEFAULT_SHARE;
            }
            if share < 0.05 || share > 0.5 {
                return Err(invalid("Keep between 5% and 50% of the rows aside."));
            }
            let seed = freeze::fnv64a(&format!("{}{name}", d.id));
            match freeze::freeze(&table, share, seed, freeze::MAX_ROWS) {
                Ok(v) => v,
                Err(Refused::Bad(why)) => return Err(invalid(why)),
                Err(Refused::Unread) => return Err(unread()),
            }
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
                created_by: &actor(p),
                team_id: p.team(),
            },
            &rows,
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
            benchmark: Some(benchmark_proto(&b, &d.name, &[])),
        })
    }

    /// Go's `ReadDataset`: a table's CSV, else a photo ZIP.
    fn read_dataset(&self, id: &str) -> Result<Vec<u8>> {
        let dir = PathBuf::from(&self.data).join("datasets");
        std::fs::read(dir.join(format!("{id}.csv")))
            .or_else(|_| std::fs::read(dir.join(format!("{id}.zip"))))
            .map_err(|e| internal("read dataset", e))
    }

    /// Go's `DeleteBenchmark`.
    async fn delete(
        &self,
        ctx: Ctx,
        req: pb::DeleteBenchmarkRequest,
    ) -> Result<pb::DeleteBenchmarkResponse> {
        let p = caller(&ctx)?;
        let db = self.db().await?;
        let b = self.owned(&db, p.team(), &req.id).await?;
        // Gone meanwhile reads as deleted.
        store::delete(&db, &self.data, &b.id).await?;
        self.record.audit(p, "benchmark.deleted", &b.name, "").await;
        Ok(pb::DeleteBenchmarkResponse::default())
    }
}

/// Go's `datasetNames`: the team's datasets by id.
pub async fn dataset_names(db: &AsyncPgDb, team: &str) -> Result<HashMap<String, String>> {
    Ok(datasets::list(db, team)
        .await?
        .into_iter()
        .map(|d| (d.id, d.name))
        .collect())
}

/// Go's `fits`: why model m can't take benchmark b, whose columns are
/// header.
pub fn fits(
    b: &tables::Benchmark,
    header: &[String],
    m: &tables::MlModel,
    customs: &[Trait],
) -> std::result::Result<(), String> {
    let Some(a) = models::lookup(&m.architecture, customs) else {
        return Err("its type isn't available on this server".to_owned());
    };
    if a.input != "table" || models::fixed(a) {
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

/// Go's `rare`: one answer is under a fifth of the examples.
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

/// Go's `metric`: the headline score's name, and whether lower is better.
fn metric(b: &tables::Benchmark, r: Option<&Value>) -> (&'static str, bool) {
    if b.kind == NUMBER {
        return ("average miss (MAE)", true);
    }
    if r.is_some_and(rare) {
        return ("balanced score (macro F1)", false);
    }
    ("right answers", false)
}

/// Go's `reportOf`: a stored report, when there is one.
fn report_of(v: &Value) -> Option<&Value> {
    v["kind"]
        .as_str()
        .is_some_and(|k| !k.is_empty())
        .then_some(v)
}

/// Go's `ranked`: best first, then the unfinished in the order asked for.
fn ranked<'a>(
    b: &tables::Benchmark,
    scores: &'a [tables::BenchmarkScore],
) -> Vec<&'a tables::BenchmarkScore> {
    let mut out: Vec<&tables::BenchmarkScore> = scores.iter().collect();
    let lower = b.kind == NUMBER;
    out.sort_by(|x, y| {
        let (dx, dy) = (x.status == JOB_SUCCEEDED, y.status == JOB_SUCCEEDED);
        use std::cmp::Ordering;
        match (dx, dy) {
            (true, false) => return Ordering::Less,
            (false, true) => return Ordering::Greater,
            (true, true) if x.headline != y.headline => {
                let o = x
                    .headline
                    .partial_cmp(&y.headline)
                    .unwrap_or(Ordering::Equal);
                return if lower { o } else { o.reverse() };
            }
            _ => {}
        }
        x.id.cmp(&y.id)
    });
    out
}

/// Go's `leader`: the best finished score.
fn leader<'a>(
    b: &tables::Benchmark,
    scores: &'a [tables::BenchmarkScore],
) -> Option<&'a tables::BenchmarkScore> {
    ranked(b, scores)
        .into_iter()
        .next()
        .filter(|s| s.status == JOB_SUCCEEDED)
}

/// Go's `benchmarkProto`.
pub fn benchmark_proto(
    b: &tables::Benchmark,
    dataset_name: &str,
    scores: &[tables::BenchmarkScore],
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
        leader_headline: leader(b, scores).map_or(0.0, |s| s.headline),
        ..pb::Benchmark::default()
    }
}

/// Go's `scoreProto`.
fn score_proto(sc: &tables::BenchmarkScore, m: &tables::MlModel) -> pb::BenchmarkScore {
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
    }
}

/// The paths of the methods served, for the front.
pub fn paths(svc: &grpcx::Service<BenchmarkService>) -> Vec<String> {
    svc.methods()
        .into_iter()
        .map(|m| format!("/{}/{m}", BenchmarkService::NAME))
        .collect()
}

/// The methods served here for some requests only (see
/// [`crate::front::Front::partly`]).
/// Go's `plainRows`: uploaded test rows with commas between their cells,
/// put in plain form as the dataset's columns are written
/// (`training.Tidy`).
fn plain_rows(up: &[u8], d: &tables::Dataset) -> Vec<u8> {
    let b = tidy::commas(up);
    let cols = d.columns.as_array().map(Vec::as_slice).unwrap_or(&[]);
    let reads = |c: &Value| c["reads"].as_str().unwrap_or("").to_owned();
    if !cols.iter().any(|c| !reads(c).is_empty()) {
        return b;
    }
    let o = tidy::Options {
        query: !d.driver.is_empty() && d.driver != "s3",
        known: cols
            .iter()
            .map(|c| {
                let name = c["name"].as_str().unwrap_or("").to_owned();
                (name, tidy::style_of(&reads(c)))
            })
            .collect(),
    };
    tidy::read_with(&b, &o)
}

/// Go's `testRows`: uploaded test rows checked against the table they
/// test (the same columns, with the answer column, and at most the row
/// limit), and how many rows they hold.
fn test_rows(
    up: Vec<u8>,
    table: &[u8],
    target: &str,
) -> std::result::Result<(Vec<u8>, usize), String> {
    fn header(r: &mut tidy::Reader<'_>) -> Option<Vec<String>> {
        let h = r.read().ok().flatten()?;
        Some(
            h.into_iter()
                .map(|c| c.trim_start_matches('\u{feff}').trim().to_owned())
                .collect(),
        )
    }
    let want = header(&mut tidy::Reader::new(table, ',', true))
        .ok_or_else(|| "the dataset can't be read".to_owned())?;
    let mut r = tidy::Reader::new(&up, ',', true);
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
            Ok(Some(_)) => n += 1,
            Ok(None) => break,
            Err(e) => return Err(format!("the test rows can't be read: {e}")),
        }
    }
    if n == 0 {
        return Err("the test has no rows".to_owned());
    }
    if n > freeze::MAX_ROWS {
        return Err(format!(
            "a test holds at most {} rows; this has {n}",
            freeze::MAX_ROWS
        ));
    }
    Ok((up, n))
}

pub fn partly() -> Vec<String> {
    vec![format!("/{}/CreateBenchmark", BenchmarkService::NAME)]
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
    fn ranks_as_go_ranks() {
        let scores = vec![
            score("1", 1, 0.0),
            score("2", JOB_SUCCEEDED, 0.5),
            score("3", JOB_SUCCEEDED, 0.9),
            score("0", 4, 0.0),
        ];
        let ids =
            |v: Vec<&tables::BenchmarkScore>| v.iter().map(|s| s.id.clone()).collect::<Vec<_>>();
        assert_eq!(ids(ranked(&bench("class"), &scores)), ["3", "2", "0", "1"]);
        assert_eq!(ids(ranked(&bench("number"), &scores)), ["2", "3", "0", "1"]);
        assert_eq!(leader(&bench("class"), &scores).unwrap().id, "3");
        assert!(leader(&bench("class"), &scores[..1]).is_none());
    }

    #[test]
    fn names_the_metric_as_go_does() {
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
