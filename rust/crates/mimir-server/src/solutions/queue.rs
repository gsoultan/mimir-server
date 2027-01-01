// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Solutions kept and changed, and the queue of their runs: a run's status
//! says whether it waits, runs or ended.

use crate::log;
use chrono::{DateTime, Utc};
use kakarot::Result;
use mimir_store as tables;
use serde_json::{json, Value};
use stormbreaker::aio::{AsyncCrud as _, AsyncDatabase as _, AsyncExecutor, AsyncTransaction as _};
use stormbreaker::driver::postgres::AsyncPgDb;
use stormbreaker::prelude::*;
use stormbreaker::shard::{Reaches, Unsharded};

use super::store;
use crate::accounts::store::new_id;
use crate::auth::internal;
use crate::benchmarks::store::now;
use crate::datasets::fixes::write_file_atomic;
use crate::files;
use crate::scorings::models::{JOB_CANCELLED, JOB_FAILED, JOB_QUEUED, JOB_RUNNING, JOB_SUCCEEDED};

use tables::Solution as Kept;
use tables::SolutionRun as Row;

/// Where a run's rows come from.
pub const SAVED: &str = "saved";
pub const UPLOAD: &str = "upload";

/// How many runs a solution keeps; older ones go with their files.
const RUNS_KEPT: u64 = 20;
/// How many runs of one solution may wait at once.
const MOST_WAITING: i64 = 10;
/// How many solutions are looked at together for a schedule.
const SCHEDULED_PAGE: u64 = 500;

/// Why a solution can't be changed or run now.
#[derive(Debug)]
pub enum Refused {
    /// One of its runs runs, or a run of its saved rows waits.
    Running,
    TooMany,
    Missing,
    Failed(kakarot::Error),
}

impl From<kakarot::Error> for Refused {
    fn from(e: kakarot::Error) -> Refused {
        Refused::Failed(e)
    }
}

fn broke(what: &'static str) -> impl Fn(stormbreaker::Error) -> kakarot::Error + Copy {
    move |e| internal(what, e)
}

/// Files a solution keeps, by where they go.
pub type Files = Vec<(std::path::PathBuf, Vec<u8>)>;

/// Writes a solution's files, in its folder.
pub async fn write(data: &str, id: &str, all: Files) -> Result<()> {
    let dir = store::dir(data, id);
    files::aside(move || {
        std::fs::create_dir_all(dir)?;
        all.iter().try_for_each(|(at, b)| write_file_atomic(at, b))
    })
    .await
    .map_err(|e| internal("write solution rows", e))
}

/// A waiting run of solution `id`.
fn waiting(id: &str, solution: &str, source: &str, by: &str) -> Row {
    Row {
        id: id.to_owned(),
        create_time: now(),
        solution_id: solution.to_owned(),
        source: source.to_owned(),
        status: JOB_QUEUED,
        error: String::new(),
        rows: 0,
        done: 0,
        failed: 0,
        columns: Vec::new(),
        results: 0,
        keys: 0,
        result_bytes: 0,
        notes: json!({}),
        created_by: by.to_owned(),
        start_time: None,
        end_time: None,
    }
}

/// Keeps a new solution, whose files are written, and queues its first run.
pub async fn create(db: &AsyncPgDb, mut sol: Kept, by: &str) -> Result<(Kept, Row)> {
    let failed = broke("insert solution");
    let tx = db.begin().await.map_err(failed)?;
    sol.insert_async(&tx).await.map_err(failed)?;
    let mut run = waiting(&new_id(), &sol.id, SAVED, by);
    run.insert_async(&tx).await.map_err(failed)?;
    tx.commit().await.map_err(failed)?;
    Ok((sol, run))
}

async fn locked<E>(tx: &E, id: &str) -> std::result::Result<(), Refused>
where
    E: AsyncExecutor + Reaches<Unsharded> + ?Sized,
{
    let row = Kept::query()
        .filter(Kept::ID.eq(id.to_owned()))
        .for_update()
        .first_async(tx)
        .await
        .map_err(broke("get solution"))?;
    row.map(|_| ()).ok_or(Refused::Missing)
}

/// How many of a solution's runs have this status; only those of its
/// saved rows when `saved`.
async fn count<E>(tx: &E, id: &str, status: i32, saved: bool) -> Result<i64>
where
    E: AsyncExecutor + Reaches<Unsharded> + ?Sized,
{
    let mut runs = Row::query()
        .filter(Row::SOLUTION_ID.eq(id.to_owned()))
        .filter(Row::STATUS.eq(status));
    if saved {
        runs = runs.filter(Row::SOURCE.eq(SAVED.to_owned()));
    }
    runs.count_async(tx)
        .await
        .map_err(broke("count solution runs"))
}

/// Changes a solution's name, what each row is and its steps, with the `lists`
/// sent for them, and, with `new_rows`, where its rows come from; an upload's
/// rows are in `upload`. It queues a run with them. While one runs it can't
/// change, nor can the files that run reads.
pub async fn update(
    db: &AsyncPgDb,
    data: &str,
    sol: &Kept,
    lists: Files,
    new_rows: bool,
    upload: Option<Vec<u8>>,
    by: &str,
) -> std::result::Result<Row, Refused> {
    let failed = broke("update solution");
    let tx = db.begin().await.map_err(failed)?;
    let rows = store::rows_path(data, &sol.id);
    let gone = new_rows && upload.is_none();
    let done = async {
        locked(&tx, &sol.id).await?;
        if count(&tx, &sol.id, JOB_RUNNING, false).await? > 0 {
            return Err(Refused::Running);
        }
        let mut files = lists;
        files.extend(upload.filter(|_| new_rows).map(|b| (rows.clone(), b)));
        if !files.is_empty() {
            write(data, &sol.id, files).await?;
        }
        let mut set = vec![
            Kept::NAME.set(sol.name.clone()),
            Kept::ABOUT.set(sol.about.clone()),
            Kept::STEPS.set(sol.steps.clone()),
        ];
        if new_rows {
            set.extend([
                Kept::DATASET_ID.set(sol.dataset_id.clone()),
                Kept::DRIVER.set(sol.driver.clone()),
                Kept::DSN.set(sol.dsn.clone()),
                Kept::CONNECTION_ID.set(sol.connection_id.clone()),
                Kept::SOURCE_QUERY.set(sol.source_query.clone()),
            ]);
        }
        Kept::query()
            .filter(Kept::ID.eq(sol.id.clone()))
            .update_async(&tx, set)
            .await
            .map_err(failed)?;
        // What is still waiting runs as changed: one run is enough.
        Row::query()
            .filter(Row::SOLUTION_ID.eq(sol.id.clone()))
            .filter(Row::STATUS.eq(JOB_QUEUED))
            .filter(Row::SOURCE.eq(SAVED.to_owned()))
            .delete_async(&tx)
            .await
            .map_err(failed)?;
        let mut run = waiting(&new_id(), &sol.id, SAVED, by);
        run.insert_async(&tx).await.map_err(failed)?;
        Ok(run)
    }
    .await;
    match done {
        Ok(run) => {
            tx.commit().await.map_err(failed)?;
            if gone {
                // Its rows are read from somewhere else now.
                crate::background::runs::remove(&rows).await;
            }
            Ok(run)
        }
        Err(e) => {
            let _ = tx.rollback().await;
            Err(e)
        }
    }
}

/// Queues a run of a solution: over its saved rows, or over `upload` alone.
pub async fn start(
    db: &AsyncPgDb,
    data: &str,
    solution: &str,
    upload: Option<Vec<u8>>,
    by: &str,
) -> std::result::Result<Row, Refused> {
    let failed = broke("insert solution run");
    let source = if upload.is_some() { UPLOAD } else { SAVED };
    let mut run = waiting(&new_id(), solution, source, by);
    let input = upload.is_some().then(|| store::input_path(data, &run));
    let tx = db.begin().await.map_err(failed)?;
    let done = async {
        locked(&tx, solution).await?;
        if count(&tx, solution, JOB_QUEUED, false).await? >= MOST_WAITING {
            return Err(Refused::TooMany);
        }
        // One run of the saved rows waiting is enough.
        if source == SAVED && count(&tx, solution, JOB_QUEUED, true).await? > 0 {
            return Err(Refused::Running);
        }
        if let (Some(b), Some(at)) = (upload, &input) {
            write(data, solution, vec![(at.clone(), b)]).await?;
        }
        run.insert_async(&tx).await.map_err(failed)?;
        Ok(())
    }
    .await;
    let done = match done {
        Ok(()) => tx.commit().await.map_err(|e| Refused::Failed(failed(e))),
        Err(e) => {
            let _ = tx.rollback().await;
            Err(e)
        }
    };
    if let (Err(_), Some(at)) = (&done, &input) {
        crate::background::runs::remove(at).await;
    }
    done.map(|()| run)
}

/// Takes the oldest waiting run and marks it running, from no rows done; none
/// when nothing waits. Two servers take two different ones, and neither waits
/// for the other.
pub async fn claim(db: &AsyncPgDb) -> Result<Option<Row>> {
    let failed = broke("claim solution run");
    let tx = db.begin().await.map_err(failed)?;
    let row = Row::query()
        .filter(Row::STATUS.eq(JOB_QUEUED))
        .order_by(Row::CREATE_TIME.asc())
        .order_by(Row::ID.asc())
        .for_update()
        .skip_locked()
        .first_async(&tx)
        .await
        .map_err(failed)?;
    let Some(mut row) = row else {
        tx.rollback().await.map_err(failed)?;
        return Ok(None);
    };
    let at = now();
    Row::query()
        .filter(Row::ID.eq(row.id.clone()))
        .update_async(
            &tx,
            vec![
                Row::STATUS.set(JOB_RUNNING),
                Row::START_TIME.set(Some(at)),
                Row::END_TIME.set(None),
                Row::ERROR.set(String::new()),
                Row::ROWS.set(0),
                Row::DONE.set(0),
                Row::FAILED.set(0),
            ],
        )
        .await
        .map_err(failed)?;
    tx.commit().await.map_err(failed)?;
    row.status = JOB_RUNNING;
    (row.start_time, row.end_time) = (Some(at), None);
    row.error.clear();
    (row.rows, row.done, row.failed) = (0, 0, 0);
    Ok(Some(row))
}

/// Records how far a running run is. One that is gone is left.
pub async fn progress(db: &AsyncPgDb, id: &str, rows: i64, done: i64, failed: i64) -> Result<()> {
    Row::query()
        .filter(Row::ID.eq(id.to_owned()))
        .update_async(
            db,
            vec![
                Row::ROWS.set(rows),
                Row::DONE.set(done),
                Row::FAILED.set(failed),
            ],
        )
        .await
        .map(|_| ())
        .map_err(broke("solution run progress"))
}

/// Whether a run is still to go on: not cancelled, here or through
/// another server, nor deleted.
pub async fn still_running(db: &AsyncPgDb, id: &str) -> Result<bool> {
    Row::query()
        .filter(Row::ID.eq(id.to_owned()))
        .filter(Row::STATUS.eq(JOB_RUNNING))
        .exists_async(db)
        .await
        .map_err(broke("solution run status"))
}

/// What a finished run made.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Results {
    pub rows: i64,
    pub done: i64,
    pub failed: i64,
    pub columns: Vec<String>,
    pub results: i64,
    pub keys: i64,
    pub bytes: i64,
    pub notes: Option<Value>,
}

/// Ends a running run, with its results or why it failed. False when it was
/// cancelled meanwhile, and stays so. One that has ended this way already
/// has: an earlier try was stored and its answer lost. Runs past the newest
/// 20 go, with their files.
pub async fn finish(
    db: &AsyncPgDb,
    data: &str,
    run: &Row,
    ended: &std::result::Result<Results, String>,
) -> Result<bool> {
    let failed = broke("finish solution run");
    let over = match ended {
        Ok(_) => JOB_SUCCEEDED,
        Err(_) => JOB_FAILED,
    };
    let mut set = vec![Row::END_TIME.set(Some(now())), Row::STATUS.set(over)];
    match ended {
        Err(why) => set.push(Row::ERROR.set(why.clone())),
        Ok(r) => set.extend([
            Row::ERROR.set(String::new()),
            Row::ROWS.set(r.rows),
            Row::DONE.set(r.done),
            Row::FAILED.set(r.failed),
            Row::COLUMNS.set(r.columns.clone()),
            Row::RESULTS.set(r.results),
            Row::KEYS.set(r.keys),
            Row::RESULT_BYTES.set(r.bytes),
            Row::NOTES.set(r.notes.clone().unwrap_or_else(|| json!({}))),
        ]),
    }
    // One statement: a cancel comes wholly before it or after it.
    let ended = Row::query()
        .filter(Row::ID.eq(run.id.clone()))
        .filter(Row::STATUS.eq(JOB_RUNNING))
        .update_async(db, set)
        .await
        .map_err(failed)?;
    if ended == 0 {
        return Row::query()
            .filter(Row::ID.eq(run.id.clone()))
            .filter(Row::STATUS.eq(over))
            .exists_async(db)
            .await
            .map_err(failed);
    }
    if let Err(e) = prune(db, data, &run.solution_id).await {
        // They are left a while.
        log::warn(
            "solution: old runs",
            &[
                ("solution_id", (&run.solution_id).into()),
                ("error", (&e.message).into()),
            ],
        );
    }
    Ok(true)
}

/// Removes a solution's ended runs past the newest [`RUNS_KEPT`], with their
/// files.
async fn prune(db: &AsyncPgDb, data: &str, solution: &str) -> Result<()> {
    let failed = broke("prune solution runs");
    let old = Row::query()
        .filter(Row::SOLUTION_ID.eq(solution.to_owned()))
        .filter(Row::STATUS.ge(JOB_SUCCEEDED))
        .order_by(Row::CREATE_TIME.desc())
        .order_by(Row::ID.desc())
        .offset(RUNS_KEPT)
        .limit(100)
        .all_async(db)
        .await
        .map_err(failed)?;
    if old.is_empty() {
        return Ok(());
    }
    Row::query()
        .filter(Row::ID.is_in(old.iter().map(|r| r.id.clone())))
        .delete_async(db)
        .await
        .map_err(failed)?;
    let all: Vec<_> = old.iter().flat_map(|r| store::run_files(data, r)).collect();
    files::aside(move || {
        for at in all {
            let _ = std::fs::remove_file(at);
        }
    })
    .await;
    Ok(())
}

/// Stops a solution's waiting and running runs and says which it stopped. One
/// that ends at the same moment is not among them, and keeps its result.
pub async fn cancel(db: &AsyncPgDb, solution: &str) -> Result<Vec<String>> {
    let failed = broke("cancel solution runs");
    let tx = db.begin().await.map_err(failed)?;
    let rows = Row::query()
        .filter(Row::SOLUTION_ID.eq(solution.to_owned()))
        .filter(Row::STATUS.is_in([JOB_QUEUED, JOB_RUNNING]))
        .order_by(Row::ID.asc())
        .for_update()
        .all_async(&tx)
        .await
        .map_err(failed)?;
    if rows.is_empty() {
        tx.rollback().await.map_err(failed)?;
        return Ok(Vec::new());
    }
    let ids: Vec<String> = rows.into_iter().map(|r| r.id).collect();
    Row::query()
        .filter(Row::ID.is_in(ids.iter().cloned()))
        .update_async(
            &tx,
            vec![
                Row::STATUS.set(JOB_CANCELLED),
                Row::END_TIME.set(Some(now())),
            ],
        )
        .await
        .map_err(failed)?;
    tx.commit().await.map_err(failed)?;
    Ok(ids)
}

/// Queues again the runs marked running; they start over. For when none runs:
/// a server that stopped left them, or the answer to a claim was lost on its
/// way here.
pub async fn reset(db: &AsyncPgDb) -> Result<u64> {
    Row::query()
        .filter(Row::STATUS.eq(JOB_RUNNING))
        .update_async(db, vec![Row::STATUS.set(JOB_QUEUED)])
        .await
        .map_err(broke("reset running solution runs"))
}

/// A solution that runs again on its own.
#[derive(Debug, PartialEq)]
pub struct Scheduled {
    pub id: String,
    pub created: DateTime<Utc>,
    /// Its steps' `schedule`.
    pub schedule: Value,
}

/// The solutions of any team whose steps say to run again on their own, or,
/// with `team`, that team's.
pub async fn scheduled(db: &AsyncPgDb, team: Option<&str>) -> Result<Vec<Scheduled>> {
    let mut out = Vec::new();
    let mut last = String::new();
    loop {
        let mut page = Kept::query().filter(Kept::ID.gt(last.clone()));
        if let Some(team) = team {
            page = page.filter(Kept::TEAM_ID.eq(Some(team.to_owned())));
        }
        let rows = page
            .order_by(Kept::ID.asc())
            .limit(SCHEDULED_PAGE)
            .all_async(db)
            .await
            .map_err(broke("scheduled solutions"))?;
        let Some(end) = rows.last() else {
            return Ok(out);
        };
        last.clone_from(&end.id);
        // The query builder can't look inside their steps, so that is
        // done here.
        out.extend(rows.into_iter().filter_map(|mut r| {
            let schedule = r.steps["schedule"].take();
            schedule.is_object().then_some(Scheduled {
                id: r.id,
                created: r.create_time,
                schedule,
            })
        }));
    }
}
