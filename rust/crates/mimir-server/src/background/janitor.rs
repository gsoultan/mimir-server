// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Trims old history once an hour, by the retention settings: cmd's
//! `janitor` and the store's `Trim`.

use std::time::Duration;

use chrono::{DateTime, SecondsFormat, Utc};
use mimir_store as tables;
use stormbreaker::driver::postgres::AsyncPgDb;
use stormbreaker::prelude::*;

use super::{Every, Stop};
use crate::db::Database;
use crate::log;
use crate::settings::{store, Retention, DEFAULT_RETENTION, KEY_RETENTION};
use crate::webhooks::store::PENDING;

/// The setting the last run is noted in, for the Settings screen.
pub const KEY_TRIM: &str = "trim.last";

/// How long worker stats are kept for charts.
const WORKER_SAMPLES: chrono::Duration = chrono::Duration::days(7);

/// How long recorded answers are kept.
pub const ANSWERS: chrono::Duration = chrono::Duration::days(30);

/// How long a day's counts of answers are kept.
pub const ANSWER_COUNTS: chrono::Duration = chrono::Duration::days(400);

/// "Forever", as far as anyone cares, in days.
const FOREVER: i64 = 100 * 365;

/// Trims now and every hour until it is time to stop. `log` is where the
/// audit log is kept, the main database unless it has its own.
pub async fn run(db: Database, log: Database, stop: Stop) {
    let mut every = Every::new(Duration::from_secs(60 * 60));
    loop {
        match stop.or(tidy(&db, &log)).await {
            Some(Ok(rows)) => log::info("janitor: trimmed", &[("rows", rows.into())]),
            Some(Err(e)) => log::error("janitor: trim", &[("error", e.to_string().into())]),
            None => return,
        }
        if !every.beat(&stop).await {
            return;
        }
    }
}

/// Trims once by the settings and notes how many rows went. A long backlog
/// is one long statement, so this has its own connection until it is done.
pub async fn tidy(db: &Database, log: &Database) -> Result<u64, String> {
    let main = db.patient();
    let log = if log.is_same(db) {
        main.clone()
    } else {
        log.patient()
    };
    let main = main.get().await?;
    let log = log.get().await?;
    let keep = retention(&main).await?;
    let now = Utc::now();
    let rows = trim(&main, &log, keep, now)
        .await
        .map_err(|e| e.to_string())?;
    let note = format!(
        r#"{{"time":"{}","rows":{rows}}}"#,
        now.to_rfc3339_opts(SecondsFormat::AutoSi, true)
    );
    store::set(&main, None, KEY_TRIM, &note)
        .await
        .map_err(|e| e.to_string())?;
    Ok(rows)
}

/// The retention setting.
pub async fn retention(db: &AsyncPgDb) -> Result<Retention, String> {
    let raw = store::get(db, None, KEY_RETENTION)
        .await
        .map_err(|e| e.to_string())?;
    if raw.is_empty() {
        return Ok(DEFAULT_RETENTION);
    }
    let v = serde_json::from_str(&raw).map_err(|e| e.to_string())?;
    Retention::from_json(&v)
}

/// Deletes finished deliveries and audit events older than their
/// retention, sessions that ran out, and worker stats, answers and their
/// counts past their time. Says how many rows went.
pub async fn trim(
    db: &AsyncPgDb,
    log: &AsyncPgDb,
    keep: Retention,
    now: DateTime<Utc>,
) -> stormbreaker::Result<u64> {
    let days = |n: i64| now - chrono::Duration::days(n.clamp(0, FOREVER));
    let audit = if keep.audit_days == 0 {
        FOREVER
    } else {
        keep.audit_days
    };
    let mut rows = tables::AuditEvent::query()
        .filter(tables::AuditEvent::TIME.lt(days(audit)))
        .delete_async(log)
        .await?;
    rows += tables::Delivery::query()
        .filter(tables::Delivery::STATUS.ne(PENDING))
        .filter(tables::Delivery::CREATE_TIME.lt(days(keep.delivery_days)))
        .delete_async(db)
        .await?;
    rows += tables::Session::query()
        .filter(tables::Session::EXPIRE_TIME.le(now))
        .delete_async(db)
        .await?;
    rows += tables::WorkerSample::query()
        .filter(tables::WorkerSample::TIME.lt(now - WORKER_SAMPLES))
        .delete_async(db)
        .await?;
    rows += tables::Answer::query()
        .filter(tables::Answer::CREATE_TIME.lt(now - ANSWERS))
        .delete_async(db)
        .await?;
    rows += tables::AnswerDay::query()
        .filter(tables::AnswerDay::DAY.lt(now - ANSWER_COUNTS))
        .delete_async(db)
        .await?;
    Ok(rows)
}
