// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The queue of runs in the database. The calls about runs read them through
//! [`crate::models::store`].

use std::time::{Duration, SystemTime};

use chrono::{DateTime, Utc};
use mimir_store::TrainingJob as Row;
use mimir_training::jobs::{Job, JobStatus};
use mimir_training::{json, Error, Result, Settings};
use serde::Serialize;
use serde_json::Value;
use stormbreaker::aio::{AsyncCrud, AsyncDatabase, AsyncTransaction};
use stormbreaker::driver::postgres::AsyncPgDb;
use stormbreaker::prelude::*;
use stormbreaker::Assign;

use crate::accounts::store::new_id;
use crate::models::store::now;
use crate::webhooks::store::DEFAULT_TEAM;

/// A failure of the store, which a run's page quotes.
pub fn failed(what: &'static str) -> impl Fn(stormbreaker::Error) -> Error {
    move |e| Error::other(format!("store: {what}: {e}"))
}

/// V as `encoding/json` writes it into a column.
pub fn doc<T: Serialize>(v: &T) -> Value {
    serde_json::from_str(&json::write(v)).unwrap_or(Value::Null)
}

/// What a JSON column holds; nothing for one that can't be read.
pub fn read<T: Default + serde::de::DeserializeOwned>(v: Value) -> T {
    serde_json::from_value(v).unwrap_or_default()
}

fn count(n: usize) -> i64 {
    i64::try_from(n).unwrap_or(i64::MAX)
}

fn size(n: i64) -> usize {
    usize::try_from(n).unwrap_or(0)
}

/// The state a row's number stands for.
pub fn status_of(n: i32) -> JobStatus {
    match n {
        2 => JobStatus::Running,
        3 => JobStatus::Succeeded,
        4 => JobStatus::Failed,
        5 => JobStatus::Cancelled,
        _ => JobStatus::Queued,
    }
}

/// Whether a run in this state is over.
pub fn is_over(status: JobStatus) -> bool {
    !matches!(status, JobStatus::Queued | JobStatus::Running)
}

/// A row as the queue sees it.
pub fn job_of(r: Row) -> Job {
    Job {
        settings: Settings {
            budget: 0,
            epochs: size(r.epochs),
            batch_size: size(r.batch_size),
            learning_rate: r.learning_rate,
            hold_out: r.hold_out,
            layers: r.layers,
            balance: r.balance,
            learn_all: r.learn_all,
            look_closely: size(r.look_closely),
            keep_together: r.keep_together,
            rules: r.rules,
            also: r.also,
            groups: size(r.groups),
            workers: size(r.workers),
            days_off: read(r.days_off),
            study: !r.study_of.is_empty(),
            by_count: false,
        },
        status: status_of(r.status),
        history: read(r.history),
        id: r.id,
        name: r.name,
        description: r.description,
        architecture: r.architecture,
        dataset_id: r.dataset_id,
        error: r.error,
        model_id: r.model_id,
        repeat_seconds: r.repeat_seconds,
        parent_id: r.parent_id,
        base_model_id: r.base_model_id,
        start_from: r.start_from,
        fresh: r.fresh,
        study_of: r.study_of,
        note: r.note,
        created_by: r.created_by,
        team_id: r.team_id.unwrap_or_default(),
        run_on: r.run_on,
        min_new_rows: r.min_new_rows,
        trained_rows: r.trained_rows,
    }
}

/// When a run that keeps learning runs next, `seconds` after `from`; none
/// for one that doesn't.
fn next_run(from: DateTime<Utc>, seconds: i64) -> Option<DateTime<Utc>> {
    let every = chrono::Duration::try_seconds(seconds).filter(|_| seconds > 0)?;
    from.checked_add_signed(every)
}

/// A new run as it is stored: waiting, with an id and a time of its own.
/// `forecast_id` is the visit forecast it teaches, "" for any other.
pub fn row_of(j: Job, forecast_id: &str) -> Row {
    let created = now();
    let s = j.settings;
    Row {
        id: new_id(),
        name: j.name,
        description: j.description,
        architecture: j.architecture,
        dataset_id: j.dataset_id,
        epochs: count(s.epochs),
        batch_size: count(s.batch_size),
        learning_rate: s.learning_rate,
        hold_out: s.hold_out,
        status: JobStatus::Queued as i32,
        error: String::new(),
        epoch: 0,
        step: 0,
        steps_per_epoch: 0,
        history: Value::Array(Vec::new()),
        model_id: String::new(),
        worker: String::new(),
        created_by: j.created_by,
        create_time: created,
        start_time: None,
        end_time: None,
        repeat_seconds: j.repeat_seconds,
        next_run: next_run(created, j.repeat_seconds),
        parent_id: j.parent_id,
        base_model_id: j.base_model_id,
        note: j.note,
        team_id: Some(match j.team_id.is_empty() {
            true => DEFAULT_TEAM.to_owned(),
            false => j.team_id,
        }),
        run_on: j.run_on,
        layers: s.layers,
        min_new_rows: j.min_new_rows,
        trained_rows: j.trained_rows,
        check_time: None,
        check_note: String::new(),
        report: Value::Object(serde_json::Map::new()),
        start_from: j.start_from,
        balance: s.balance,
        rules: s.rules,
        groups: count(s.groups),
        study_of: j.study_of,
        also: s.also,
        days_off: doc(&s.days_off),
        workers: count(s.workers),
        fresh: j.fresh,
        forecast_id: forecast_id.to_owned(),
        learn_all: s.learn_all,
        look_closely: count(s.look_closely),
        keep_together: s.keep_together,
        accuracy: None,
    }
}

/// Puts a run in the queue. See [`row_of`].
pub async fn create(db: &AsyncPgDb, j: Job, forecast_id: &str) -> Result<Row> {
    let mut row = row_of(j, forecast_id);
    row.insert_async(db).await.map_err(failed("insert job"))?;
    Ok(row)
}

/// One run, by its id.
pub async fn job(db: &AsyncPgDb, id: &str) -> Result<Row> {
    let row = Row::query()
        .filter(Row::ID.eq(id.to_owned()))
        .first_async(db)
        .await
        .map_err(failed("get job"))?;
    row.ok_or(Error::NotFound)
}

/// Changes a run. One that is gone is no error: the queue writes about runs a
/// person may have just deleted.
async fn change(
    db: &AsyncPgDb,
    what: &'static str,
    id: &str,
    sets: Vec<Assign<Row>>,
) -> Result<()> {
    let changed = Row::query()
        .filter(Row::ID.eq(id.to_owned()))
        .update_async(db, sets)
        .await;
    changed.map(|_| ()).map_err(failed(what))
}

/// Takes the run that has waited longest, but none of `skip`, and marks it
/// running. Two servers take two different ones, and neither waits for the
/// other.
pub async fn claim(db: &AsyncPgDb, skip: Vec<String>) -> Result<Option<Job>> {
    let failed = failed("claim job");
    let tx = db.begin().await.map_err(&failed)?;
    let mut waiting = Row::query().filter(Row::STATUS.eq(JobStatus::Queued as i32));
    if !skip.is_empty() {
        waiting = waiting.filter(Row::ID.not_in(skip));
    }
    let row = waiting
        .order_by(Row::CREATE_TIME.asc())
        .order_by(Row::ID.asc())
        .for_update()
        .skip_locked()
        .first_async(&tx)
        .await
        .map_err(&failed)?;
    let Some(mut row) = row else {
        tx.rollback().await.map_err(&failed)?;
        return Ok(None);
    };
    Row::query()
        .filter(Row::ID.eq(row.id.clone()))
        .update_async(
            &tx,
            vec![
                Row::STATUS.set(JobStatus::Running as i32),
                Row::START_TIME.set(Some(now())),
                Row::END_TIME.set(None),
                Row::ERROR.set(String::new()),
            ],
        )
        .await
        .map_err(&failed)?;
    tx.commit().await.map_err(&failed)?;
    row.status = JobStatus::Running as i32;
    row.error.clear();
    Ok(Some(job_of(row)))
}

/// Takes up to `most` finished runs whose next pass is due at `at`, and has
/// each due again after `lease`, so nobody else takes it meanwhile.
pub async fn claim_due(
    db: &AsyncPgDb,
    at: SystemTime,
    lease: Duration,
    most: usize,
) -> Result<Vec<Job>> {
    let failed = failed("claim due jobs");
    let tx = db.begin().await.map_err(&failed)?;
    let due = Row::query()
        .filter(Row::REPEAT_SECONDS.gt(0))
        .filter(Row::NEXT_RUN.is_not_null())
        .filter(Row::NEXT_RUN.le(Some(at.into())))
        .filter(Row::STATUS.ge(JobStatus::Succeeded as i32))
        .order_by(Row::NEXT_RUN.asc())
        .order_by(Row::ID.asc())
        .limit(u64::try_from(most).unwrap_or(u64::MAX))
        .for_update()
        .skip_locked()
        .all_async(&tx)
        .await
        .map_err(&failed)?;
    if due.is_empty() {
        tx.rollback().await.map_err(&failed)?;
        return Ok(Vec::new());
    }
    let ids: Vec<String> = due.iter().map(|r| r.id.clone()).collect();
    let until = at.checked_add(lease).unwrap_or(at);
    Row::query()
        .filter(Row::ID.is_in(ids))
        .update_async(&tx, vec![Row::NEXT_RUN.set(Some(until.into()))])
        .await
        .map_err(&failed)?;
    tx.commit().await.map_err(&failed)?;
    Ok(due.into_iter().map(job_of).collect())
}

/// Moves a run on.
pub async fn set_status(
    db: &AsyncPgDb,
    id: &str,
    status: JobStatus,
    error: String,
    model_id: String,
) -> Result<()> {
    let mut sets = vec![
        Row::STATUS.set(status as i32),
        Row::ERROR.set(error),
        Row::END_TIME.set(is_over(status).then(now)),
    ];
    if !model_id.is_empty() {
        sets.push(Row::MODEL_ID.set(model_id));
    }
    change(db, "set job status", id, sets).await
}

pub async fn set_worker(db: &AsyncPgDb, id: &str, worker: String) -> Result<()> {
    change(db, "set job worker", id, vec![Row::WORKER.set(worker)]).await
}

pub async fn set_note(db: &AsyncPgDb, id: &str, note: String) -> Result<()> {
    change(db, "set job note", id, vec![Row::NOTE.set(note)]).await
}

/// Keeps what a run's report says, and the share its model got right where the
/// passes don't say it.
pub async fn set_report(db: &AsyncPgDb, id: &str, report: Value, right: Option<f64>) -> Result<()> {
    let sets = vec![Row::REPORT.set(report), Row::ACCURACY.set(right)];
    change(db, "set job report", id, sets).await
}

/// Notes how far a run is: its pass over the examples, the step in it, of how
/// many.
pub async fn progress(
    db: &AsyncPgDb,
    id: &str,
    (epoch, step, steps): (usize, usize, usize),
    history: Value,
) -> Result<()> {
    let sets = vec![
        Row::EPOCH.set(count(epoch)),
        Row::STEP.set(count(step)),
        Row::STEPS_PER_EPOCH.set(count(steps)),
        Row::HISTORY.set(history),
    ];
    change(db, "job progress", id, sets).await
}

/// Notes that a run that keeps learning looked for new rows and didn't start.
pub async fn set_check(db: &AsyncPgDb, id: &str, note: String, next: SystemTime) -> Result<()> {
    let sets = vec![
        Row::CHECK_TIME.set(Some(now())),
        Row::CHECK_NOTE.set(note),
        Row::NEXT_RUN.set(Some(next.into())),
    ];
    change(db, "set job check", id, sets).await
}

/// Queues `next`, the next pass of the run with id `from`, which stops
/// repeating: both or neither, and once, however often this is asked for.
/// `None` when that run is gone or doesn't keep learning any more.
pub async fn hand_over(db: &AsyncPgDb, from: &str, mut next: Row) -> Result<Option<Row>> {
    let failed = failed("hand over job");
    let tx = db.begin().await.map_err(&failed)?;
    let handed = async {
        let stopped = Row::query()
            .filter(Row::ID.eq(from.to_owned()))
            .filter(Row::REPEAT_SECONDS.gt(0))
            .update_async(
                &tx,
                vec![Row::REPEAT_SECONDS.set(0), Row::NEXT_RUN.set(None)],
            )
            .await?;
        if stopped > 0 {
            next.insert_async(&tx).await?;
        }
        Ok(stopped > 0)
    };
    match handed.await {
        Ok(true) => {
            tx.commit().await.map_err(&failed)?;
            Ok(Some(next))
        }
        Ok(false) => {
            tx.rollback().await.map_err(&failed)?;
            // One asked for before is there, though the answer was lost.
            match job(db, &next.id).await {
                Err(Error::NotFound) => Ok(None),
                there => there.map(Some),
            }
        }
        Err(e) => {
            let _ = tx.rollback().await;
            Err(failed(e))
        }
    }
}

/// Moves a run from one of these states to another, with nothing to say, and
/// tells whether it was in one of them: since it was read, the queue or a
/// person may have moved it on.
pub async fn move_on(db: &AsyncPgDb, id: &str, from: &[JobStatus], to: JobStatus) -> Result<bool> {
    let from: Vec<i32> = from.iter().map(|&status| status as i32).collect();
    let n = Row::query()
        .filter(Row::ID.eq(id.to_owned()))
        .filter(Row::STATUS.is_in(from))
        .update_async(
            db,
            vec![
                Row::STATUS.set(to as i32),
                Row::ERROR.set(String::new()),
                Row::END_TIME.set(is_over(to).then(now)),
            ],
        )
        .await
        .map_err(failed("set job status"))?;
    Ok(n > 0)
}

/// Puts a stopped or failed run back in the queue; false for any other.
pub async fn requeue(db: &AsyncPgDb, id: &str) -> Result<bool> {
    let over = [JobStatus::Failed, JobStatus::Cancelled];
    move_on(db, id, &over, JobStatus::Queued).await
}

/// Puts the runs marked running back in the queue, but not `but`, which do
/// run.
pub async fn reset_running(db: &AsyncPgDb, but: Vec<String>) -> Result<()> {
    let mut left = Row::query().filter(Row::STATUS.eq(JobStatus::Running as i32));
    if !but.is_empty() {
        left = left.filter(Row::ID.not_in(but));
    }
    let queued = vec![Row::STATUS.set(JobStatus::Queued as i32)];
    let reset = left.update_async(db, queued).await;
    reset.map(|_| ()).map_err(failed("reset running jobs"))
}
