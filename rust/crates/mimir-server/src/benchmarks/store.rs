// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Benchmarks and their scores, through stormbreaker, as internal/store's
//! benchmarks.go keeps them: a row each, and the frozen rows in
//! `<data>/benchmarks/<id>.csv`.

use std::path::{Path, PathBuf};

use chrono::{DateTime, DurationRound, Utc};
use kakarot::Result;
use mimir_store as tables;
use serde_json::Value;
use stormbreaker::aio::AsyncCrud;
use stormbreaker::driver::postgres::AsyncPgDb;
use stormbreaker::prelude::*;

use crate::accounts::store::new_id;
use crate::auth::internal;
use crate::scorings::models::{JOB_FAILED, JOB_QUEUED, JOB_RUNNING, JOB_SUCCEEDED};

/// Go's `DefaultTeam`.
const DEFAULT_TEAM: &str = "01900000-0000-7000-8000-000000000001";

/// Go's `store.now()`: to the millisecond.
pub fn now() -> DateTime<Utc> {
    let t = Utc::now();
    t.duration_trunc(chrono::Duration::milliseconds(1))
        .unwrap_or(t)
}

/// Go's `BenchmarkDir`.
pub fn dir(data: &str) -> PathBuf {
    Path::new(data).join("benchmarks")
}

/// Go's `BenchmarkPath`.
pub fn path(data: &str, id: &str) -> PathBuf {
    dir(data).join(format!("{id}.csv"))
}

/// Go's `writeFileAtomic`: a temporary file beside path, then a rename.
pub fn write_atomic(path: &Path, b: &[u8]) -> std::io::Result<()> {
    use std::io::Write as _;
    let parent = path.parent().unwrap_or(Path::new("."));
    let tmp = parent.join(format!(".upload-{}", new_id()));
    let done = (|| {
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)?;
        f.write_all(b)?;
        f.sync_all()?;
        drop(f);
        std::fs::rename(&tmp, path)
    })();
    if done.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    done
}

/// Creates a directory and its parents with Go's 0700.
pub fn make_dir(p: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::DirBuilderExt as _;
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(p)
}

/// One benchmark. Go's `GetBenchmark`.
pub async fn get(db: &AsyncPgDb, id: &str) -> Result<Option<tables::Benchmark>> {
    tables::Benchmark::query()
        .filter(tables::Benchmark::ID.eq(id.to_owned()))
        .first_async(db)
        .await
        .map_err(|e| internal("get benchmark", e))
}

/// A team's benchmarks, newest first. Go's `ListBenchmarks`.
pub async fn list(db: &AsyncPgDb, team: &str) -> Result<Vec<tables::Benchmark>> {
    tables::Benchmark::query()
        .filter(tables::Benchmark::TEAM_ID.eq(Some(team.to_owned())))
        .order_by(tables::Benchmark::CREATE_TIME.desc())
        .order_by(tables::Benchmark::ID.desc())
        .limit(1000)
        .all_async(db)
        .await
        .map_err(|e| internal("list benchmarks", e))
}

/// The benchmarks frozen from a dataset, oldest first. Go's
/// `DatasetBenchmarks`.
pub async fn of_dataset(db: &AsyncPgDb, id: &str) -> Result<Vec<tables::Benchmark>> {
    tables::Benchmark::query()
        .filter(tables::Benchmark::DATASET_ID.eq(id.to_owned()))
        .order_by(tables::Benchmark::CREATE_TIME.asc())
        .order_by(tables::Benchmark::ID.asc())
        .limit(1000)
        .all_async(db)
        .await
        .map_err(|e| internal("dataset benchmarks", e))
}

/// Every score on a benchmark, in no set order. Go's `BenchmarkScores`.
pub async fn scores(db: &AsyncPgDb, id: &str) -> Result<Vec<tables::BenchmarkScore>> {
    tables::BenchmarkScore::query()
        .filter(tables::BenchmarkScore::BENCHMARK_ID.eq(id.to_owned()))
        .limit(1000)
        .all_async(db)
        .await
        .map_err(|e| internal("list scores", e))
}

/// Marks a model as waiting to be scored on a benchmark, with the weights
/// it has now. A model scored before keeps its row, started over. Go's
/// `QueueScore`.
pub async fn queue(
    db: &AsyncPgDb,
    benchmark: &str,
    model: &str,
    weights: &str,
) -> Result<tables::BenchmarkScore> {
    use tables::BenchmarkScore as Row;
    let mut row = Row {
        id: new_id(),
        create_time: now(),
        benchmark_id: benchmark.to_owned(),
        model_id: model.to_owned(),
        weights_sha: weights.to_owned(),
        status: JOB_QUEUED,
        error: String::new(),
        report: Value::Object(serde_json::Map::new()),
        headline: 0.0,
        scored_at: None,
    };
    let again = OnConflict::columns([Row::BENCHMARK_ID.any(), Row::MODEL_ID.any()]).update([
        Row::WEIGHTS_SHA.any(),
        Row::STATUS.any(),
        Row::ERROR.any(),
        Row::REPORT.any(),
        Row::HEADLINE.any(),
        Row::SCORED_AT.any(),
    ]);
    row.upsert_async(db, again)
        .await
        .map_err(|e| internal("queue score", e))?;
    let kept = Row::query()
        .filter(Row::BENCHMARK_ID.eq(row.benchmark_id.clone()))
        .filter(Row::MODEL_ID.eq(row.model_id.clone()))
        .first_async(db)
        .await
        .map_err(|e| internal("queue score", e))?;
    Ok(kept.unwrap_or(row))
}

/// Marks a score as being worked out; whether it is still there. Go's
/// `SetScoreRunning`.
pub async fn set_running(db: &AsyncPgDb, id: &str) -> Result<bool> {
    let set = vec![tables::BenchmarkScore::STATUS.set(JOB_RUNNING)];
    update(db, id, set).await
}

/// Stores how a score came out: its headline and report, or why it failed.
/// One deleted meanwhile is let go. Go's `FinishScore`.
pub async fn finish(
    db: &AsyncPgDb,
    id: &str,
    done: std::result::Result<(f64, Value), String>,
) -> Result<()> {
    use tables::BenchmarkScore as Row;
    let mut set = match done {
        Err(why) => vec![Row::STATUS.set(JOB_FAILED), Row::ERROR.set(why)],
        Ok((headline, report)) => vec![
            Row::STATUS.set(JOB_SUCCEEDED),
            Row::REPORT.set(report),
            Row::HEADLINE.set(headline),
            Row::ERROR.set(String::new()),
        ],
    };
    set.push(Row::SCORED_AT.set(Some(now())));
    update(db, id, set).await.map(drop)
}

async fn update(
    db: &AsyncPgDb,
    id: &str,
    set: Vec<stormbreaker::Assign<tables::BenchmarkScore>>,
) -> Result<bool> {
    let n = tables::BenchmarkScore::query()
        .filter(tables::BenchmarkScore::ID.eq(id.to_owned()))
        .update_async(db, set)
        .await
        .map_err(|e| internal("update score", e))?;
    Ok(n > 0)
}

/// Marks scores begun before `then` and left waiting or running by a
/// stopped server as failed, so none waits for ever. Go's
/// `FailUnfinishedScores`.
pub async fn fail_unfinished(db: &AsyncPgDb, then: DateTime<Utc>) -> Result<u64> {
    const WHY: &str = "The server stopped before this score was finished. Score it again.";
    tables::BenchmarkScore::query()
        .filter(tables::BenchmarkScore::STATUS.is_in([JOB_QUEUED, JOB_RUNNING]))
        .filter(tables::BenchmarkScore::CREATE_TIME.lt(then))
        .update_async(
            db,
            vec![
                tables::BenchmarkScore::STATUS.set(JOB_FAILED),
                tables::BenchmarkScore::ERROR.set(WHY.to_owned()),
                tables::BenchmarkScore::SCORED_AT.set(Some(now())),
            ],
        )
        .await
        .map_err(|e| internal("unfinished scores", e))
}

/// What a new benchmark is.
pub struct New<'a> {
    pub name: &'a str,
    pub description: &'a str,
    pub dataset_id: &'a str,
    pub target: &'a str,
    pub kind: &'a str,
    pub rows: i64,
    pub created_by: &'a str,
    pub team_id: &'a str,
}

/// Go's `CreateBenchmark`: the rows are written first, so a benchmark is
/// never without them.
pub async fn create(
    db: &AsyncPgDb,
    data: &str,
    b: &New<'_>,
    rows: Vec<u8>,
) -> Result<tables::Benchmark> {
    let mut row = tables::Benchmark {
        id: new_id(),
        create_time: now(),
        name: b.name.to_owned(),
        team_id: Some(if b.team_id.is_empty() {
            DEFAULT_TEAM.to_owned()
        } else {
            b.team_id.to_owned()
        }),
        description: b.description.to_owned(),
        dataset_id: b.dataset_id.to_owned(),
        target: b.target.to_owned(),
        kind: b.kind.to_owned(),
        rows: b.rows,
        created_by: b.created_by.to_owned(),
    };
    make_dir(&dir(data)).map_err(|e| internal("benchmark folder", e))?;
    let p = path(data, &row.id);
    let to = p.clone();
    crate::files::aside(move || write_atomic(&to, &rows))
        .await
        .map_err(|e| internal("write benchmark", e))?;
    if let Err(e) = row.insert_async(db).await {
        let _ = std::fs::remove_file(&p);
        return Err(internal("insert benchmark", e));
    }
    Ok(row)
}

/// Go's `DeleteBenchmark`: the row (its scores go with it), then its
/// rows; whether it was there.
pub async fn delete(db: &AsyncPgDb, data: &str, id: &str) -> Result<bool> {
    let n = tables::Benchmark::query()
        .filter(tables::Benchmark::ID.eq(id.to_owned()))
        .delete_async(db)
        .await
        .map_err(|e| internal("delete benchmark", e))?;
    if n == 0 {
        return Ok(false);
    }
    match std::fs::remove_file(path(data, id)) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            Err(internal("delete benchmark rows", e))
        }
        _ => Ok(true),
    }
}
