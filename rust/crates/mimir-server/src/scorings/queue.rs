// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The queue of scorings: a row's status says whether it waits, runs or ended.

use chrono::{DateTime, Utc};
use kakarot::Result;
use mimir_store as tables;
use stormbreaker::aio::{AsyncDatabase as _, AsyncTransaction as _};
use stormbreaker::driver::postgres::AsyncPgDb;
use stormbreaker::prelude::*;

use super::models::{JOB_CANCELLED, JOB_FAILED, JOB_QUEUED, JOB_RUNNING, JOB_SUCCEEDED};
use crate::auth::internal;
use crate::benchmarks::store::now;

use tables::Scoring as Row;

/// What a finished run of a scoring made.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Results {
    pub rows: i64,
    pub done: i64,
    pub failed: i64,
    pub columns: Vec<String>,
    pub bytes: i64,
    pub version_id: String,
}

/// Queues the repeating scorings whose next run is due at `at`; one still
/// waiting or running is left to finish.
pub async fn queue_due(db: &AsyncPgDb, at: DateTime<Utc>) -> Result<u64> {
    Row::query()
        .filter(Row::REPEAT_SECONDS.gt(0))
        .filter(Row::NEXT_RUN.is_not_null())
        .filter(Row::NEXT_RUN.le(Some(at)))
        .filter(Row::STATUS.ge(JOB_SUCCEEDED))
        .update_async(
            db,
            vec![
                Row::STATUS.set(JOB_QUEUED),
                Row::ERROR.set(String::new()),
                Row::END_TIME.set(None),
                Row::NEXT_RUN.set(None),
            ],
        )
        .await
        .map_err(|e| internal("queue due scorings", e))
}

/// Takes the oldest waiting scoring not in `skip` and marks it running, from
/// no rows done; none when nothing waits. Two servers take two different ones,
/// and neither waits for the other.
pub async fn claim(db: &AsyncPgDb, skip: Vec<String>) -> Result<Option<Row>> {
    let failed = |e| internal("claim scoring", e);
    let tx = db.begin().await.map_err(failed)?;
    let mut waiting = Row::query().filter(Row::STATUS.eq(JOB_QUEUED));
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
    row.start_time = Some(at);
    row.end_time = None;
    row.error.clear();
    (row.rows, row.done, row.failed) = (0, 0, 0);
    Ok(Some(row))
}

/// Records how far a running scoring is. One a person just deleted is left.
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
        .map_err(|e| internal("update scoring", e))
}

/// Whether a scoring is still to go on: not cancelled, here or through
/// another server, nor deleted.
pub async fn still_running(db: &AsyncPgDb, id: &str) -> Result<bool> {
    Row::query()
        .filter(Row::ID.eq(id.to_owned()))
        .filter(Row::STATUS.eq(JOB_RUNNING))
        .exists_async(db)
        .await
        .map_err(|e| internal("scoring status", e))
}

/// Ends a running scoring, with its results or why it failed, and plans its
/// next run when it repeats. False when it was cancelled meanwhile, and stays
/// so. One that has ended this way already has: an earlier try was stored and
/// its answer lost.
pub async fn finish(
    db: &AsyncPgDb,
    id: &str,
    ended: &std::result::Result<Results, String>,
) -> Result<bool> {
    let failed = |e| internal("finish scoring", e);
    let over = match ended {
        Ok(_) => JOB_SUCCEEDED,
        Err(_) => JOB_FAILED,
    };
    let tx = db.begin().await.map_err(failed)?;
    let row = Row::query()
        .filter(Row::ID.eq(id.to_owned()))
        .filter(Row::STATUS.is_in([JOB_RUNNING, over]))
        .for_update()
        .first_async(&tx)
        .await
        .map_err(failed)?;
    let row = match row {
        Some(row) if row.status == JOB_RUNNING => row,
        already => {
            tx.rollback().await.map_err(failed)?;
            return Ok(already.is_some());
        }
    };
    let at = now();
    let mut set = vec![Row::END_TIME.set(Some(at))];
    match ended {
        Err(why) => {
            set.push(Row::STATUS.set(JOB_FAILED));
            set.push(Row::ERROR.set(why.clone()));
        }
        Ok(r) => set.extend([
            Row::STATUS.set(JOB_SUCCEEDED),
            Row::ERROR.set(String::new()),
            Row::ROWS.set(r.rows),
            Row::DONE.set(r.done),
            Row::FAILED.set(r.failed),
            Row::COLUMNS.set(r.columns.clone()),
            Row::RESULT_BYTES.set(r.bytes),
            Row::VERSION_ID.set(r.version_id.clone()),
            Row::RUNS.set(row.runs.saturating_add(1)),
        ]),
    }
    if row.repeat_seconds > 0 {
        let next = chrono::Duration::try_seconds(row.repeat_seconds)
            .and_then(|d| at.checked_add_signed(d));
        set.push(Row::NEXT_RUN.set(next));
    }
    Row::query()
        .filter(Row::ID.eq(id.to_owned()))
        .update_async(&tx, set)
        .await
        .map_err(failed)?;
    tx.commit().await.map_err(failed)?;
    Ok(true)
}

/// Stops a waiting or running scoring and says whether it did. Only this run:
/// one that repeats is due again an interval from now, because queueing it
/// took its next run away, and without one it would never run again. A next
/// run still to come stays, as when a person ran it in between.
pub async fn cancel(db: &AsyncPgDb, id: &str) -> Result<bool> {
    let failed = |e| internal("cancel scoring", e);
    let tx = db.begin().await.map_err(failed)?;
    let row = Row::query()
        .filter(Row::ID.eq(id.to_owned()))
        .filter(Row::STATUS.is_in([JOB_QUEUED, JOB_RUNNING]))
        .for_update()
        .first_async(&tx)
        .await
        .map_err(failed)?;
    let Some(row) = row else {
        tx.rollback().await.map_err(failed)?;
        return Ok(false);
    };
    let at = now();
    let mut set = vec![Row::STATUS.set(JOB_CANCELLED), Row::END_TIME.set(Some(at))];
    if row.repeat_seconds > 0 && row.next_run.is_none_or(|t| t <= at) {
        let next = chrono::Duration::try_seconds(row.repeat_seconds)
            .and_then(|d| at.checked_add_signed(d));
        set.push(Row::NEXT_RUN.set(next));
    }
    Row::query()
        .filter(Row::ID.eq(id.to_owned()))
        .update_async(&tx, set)
        .await
        .map_err(failed)?;
    tx.commit().await.map_err(failed)?;
    Ok(true)
}

/// Queues a scoring that isn't waiting or running, and says whether it did.
pub async fn requeue(db: &AsyncPgDb, id: &str) -> Result<bool> {
    Row::query()
        .filter(Row::ID.eq(id.to_owned()))
        .filter(Row::STATUS.ge(JOB_SUCCEEDED))
        .update_async(
            db,
            vec![
                Row::STATUS.set(JOB_QUEUED),
                Row::ERROR.set(String::new()),
                Row::END_TIME.set(None),
            ],
        )
        .await
        .map(|n| n > 0)
        .map_err(|e| internal("requeue scoring", e))
}

/// Queues again the scorings marked running that don't run, which are all but
/// `but`: a server that stopped left them, or the answer to a claim was lost
/// on its way here. They start over.
pub async fn reset(db: &AsyncPgDb, but: Vec<String>) -> Result<u64> {
    let mut left = Row::query().filter(Row::STATUS.eq(JOB_RUNNING));
    if !but.is_empty() {
        left = left.filter(Row::ID.not_in(but));
    }
    left.update_async(db, vec![Row::STATUS.set(JOB_QUEUED)])
        .await
        .map_err(|e| internal("reset running scorings", e))
}
