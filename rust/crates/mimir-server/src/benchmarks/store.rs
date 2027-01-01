// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Benchmarks and their scores, through stormbreaker: a row each, and the
//! frozen rows in `<data>/benchmarks/<id>.csv`.

use std::path::{Path, PathBuf};

use chrono::{DateTime, DurationRound, Utc};
use kakarot::Result;
use mimir_store as tables;
use serde_json::Value;
use stormbreaker::aio::AsyncCrud;
use stormbreaker::driver::postgres::AsyncPgDb;
use stormbreaker::prelude::*;

use super::family;
use crate::accounts::store::new_id;
use crate::auth::internal;
use crate::datasets::archs::TABLE;
use crate::files;
use crate::scorings::models::{JOB_FAILED, JOB_QUEUED, JOB_RUNNING, JOB_SUCCEEDED};
use crate::settings::store as settings;

const DEFAULT_TEAM: &str = "01900000-0000-7000-8000-000000000001";

/// To the millisecond.
pub fn now() -> DateTime<Utc> {
    let t = Utc::now();
    t.duration_trunc(chrono::Duration::milliseconds(1))
        .unwrap_or(t)
}

pub fn dir(data: &str) -> PathBuf {
    Path::new(data).join("benchmarks")
}

pub fn path(data: &str, id: &str) -> PathBuf {
    dir(data).join(format!("{id}.csv"))
}

/// A temporary file beside path, then a rename.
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
    mimir_os::files::private_folder(p)
}

/// One benchmark.
pub async fn get(db: &AsyncPgDb, id: &str) -> Result<Option<tables::Benchmark>> {
    tables::Benchmark::query()
        .filter(tables::Benchmark::ID.eq(id.to_owned()))
        .first_async(db)
        .await
        .map_err(|e| internal("get benchmark", e))
}

/// A team's benchmarks, newest first.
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

/// The benchmarks whose rows a dataset may hold, oldest first: those frozen
/// from it, and those frozen from a table it was copied from, or that was
/// copied from it.
pub async fn of_dataset(db: &AsyncPgDb, id: &str) -> Result<Vec<tables::Benchmark>> {
    use tables::Benchmark as Row;
    let mut of = Row::DATASET_ID.eq(id.to_owned());
    if let Some(team) = team_with_others(db, id).await? {
        let family = family::of(db, &team, id).await?;
        let named = family::left_out(db, &family).await?;
        of = Row::DATASET_ID.is_in(family).or(Row::ID.is_in(named));
    }
    Row::query()
        .filter(of)
        .order_by(Row::CREATE_TIME.asc())
        .order_by(Row::ID.asc())
        .limit(1000)
        .all_async(db)
        .await
        .map_err(|e| internal("dataset benchmarks", e))
}

/// The team of a table, when it has benchmarks that were frozen from other
/// ones. Most have none, and need no search.
async fn team_with_others(db: &AsyncPgDb, id: &str) -> Result<Option<String>> {
    type D = tables::Dataset;
    type B = tables::Benchmark;
    let failed = |e| internal("dataset benchmarks", e);
    let teams = D::query()
        .filter(D::ID.eq(id.to_owned()))
        .filter(D::KIND.eq(TABLE))
        .pluck_async(db, D::TEAM_ID)
        .await
        .map_err(failed)?;
    let Some(team) = teams.into_iter().flatten().next() else {
        return Ok(None);
    };
    let others = B::query()
        .filter(B::TEAM_ID.eq(Some(team.clone())))
        .filter(B::DATASET_ID.ne(id.to_owned()))
        .exists_async(db)
        .await
        .map_err(failed)?;
    Ok(others.then_some(team))
}

/// Every score on a benchmark, in no set order.
pub async fn scores(db: &AsyncPgDb, id: &str) -> Result<Vec<tables::BenchmarkScore>> {
    tables::BenchmarkScore::query()
        .filter(tables::BenchmarkScore::BENCHMARK_ID.eq(id.to_owned()))
        .limit(1000)
        .all_async(db)
        .await
        .map_err(|e| internal("list scores", e))
}

/// Marks a model as waiting to be scored on a benchmark, with the weights it
/// has now. A model scored before keeps its row, started over.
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

/// Marks a score as being worked out; whether it is still there.
pub async fn set_running(db: &AsyncPgDb, id: &str) -> Result<bool> {
    let set = vec![tables::BenchmarkScore::STATUS.set(JOB_RUNNING)];
    update(db, id, set).await
}

/// Stores how a score came out: its headline and report, or why it failed. One
/// deleted meanwhile is let go.
pub async fn finish(
    db: &AsyncPgDb,
    id: &str,
    done: &std::result::Result<(f64, Value), String>,
) -> Result<()> {
    use tables::BenchmarkScore as Row;
    let mut set = match done {
        Err(why) => vec![Row::STATUS.set(JOB_FAILED), Row::ERROR.set(why.clone())],
        Ok((headline, report)) => vec![
            Row::STATUS.set(JOB_SUCCEEDED),
            Row::REPORT.set(report.clone()),
            Row::HEADLINE.set(*headline),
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

/// Marks scores begun before `then` and left waiting or running by a stopped
/// server as failed, so none waits for ever.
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

/// The setting that says whose a benchmark's rows are: [`OWN`] or [`TAKEN`].
fn rows_setting(id: &str) -> String {
    format!("benchmark_rows:{id}")
}

/// None of them was in its table.
const OWN: &str = "own";

/// Some of them were.
const TAKEN: &str = "taken";

/// Whether a benchmark tests on rows of its own, which its table didn't have;
/// None when it is from before this was written down.
pub async fn own_rows(db: &AsyncPgDb, id: &str) -> Result<Option<bool>> {
    let whose = settings::get(db, None, &rows_setting(id)).await?;
    Ok((!whose.is_empty()).then_some(whose == OWN))
}

/// Writes down whether a benchmark tests on rows of its own.
pub async fn keep_own_rows(db: &AsyncPgDb, id: &str, own: bool) -> Result<()> {
    let whose = if own { OWN } else { TAKEN };
    settings::set(db, None, &rows_setting(id), whose).await
}

async fn forget_own_rows(db: &AsyncPgDb, id: &str) -> Result<()> {
    tables::Setting::query()
        .filter(tables::Setting::KEY.eq(rows_setting(id)))
        .delete_async(db)
        .await
        .map_err(|e| internal("delete setting", e))?;
    Ok(())
}

/// What a new benchmark is.
pub struct New<'a> {
    pub name: &'a str,
    pub description: &'a str,
    pub dataset_id: &'a str,
    pub target: &'a str,
    pub kind: &'a str,
    pub rows: i64,
    /// Whether none of the rows is in the dataset.
    pub own: bool,
    pub created_by: &'a str,
    pub team_id: &'a str,
}

/// The rows, and what is known of them, are written first, so a benchmark is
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
    let (db, dir, path) = (db.clone(), dir(data), path(data, &row.id));
    let own = b.own;
    files::to_its_end(rows.len(), async move {
        let to = path.clone();
        files::aside(move || {
            make_dir(&dir)?;
            write_atomic(&to, &rows)
        })
        .await
        .map_err(|e| internal("write benchmark", e))?;
        let mut kept = keep_own_rows(&db, &row.id, own).await;
        if kept.is_ok() {
            // Only now is it there to be left out: a run that begins later finds it.
            row.create_time = now();
            let inserted = row.insert_async(&db).await;
            kept = inserted
                .map_err(|e| internal("insert benchmark", e))
                .map(drop);
        }
        if let Err(e) = kept {
            let _ = files::remove([path]).await;
            let _ = forget_own_rows(&db, &row.id).await;
            return Err(e);
        }
        Ok(row)
    })
    .await
}

/// The row (its scores go with it), then its rows and what is known of them;
/// whether it was there.
pub async fn delete(db: &AsyncPgDb, data: &str, id: &str) -> Result<bool> {
    let (db, path, id) = (db.clone(), path(data, id), id.to_owned());
    files::to_its_end(0, async move {
        let n = tables::Benchmark::query()
            .filter(tables::Benchmark::ID.eq(id.clone()))
            .delete_async(&db)
            .await
            .map_err(|e| internal("delete benchmark", e))?;
        if n == 0 {
            return Ok(false);
        }
        let forgotten = forget_own_rows(&db, &id).await;
        match files::remove([path]).await {
            Ok(()) => forgotten.map(|()| true),
            Err(e) => Err(internal("delete benchmark rows", e)),
        }
    })
    .await
}
