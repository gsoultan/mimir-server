// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Tells a team's webhooks when a newer file of a model's examples is late:
//! the `RunFileReminders` and `RemindFiles` of internal/api/renew.go. The
//! model's page says so too, from ListExampleFiles.

use std::time::Duration;

use chrono::{DateTime, SecondsFormat, Utc};
use kakarot::Error;
use mimir_store as tables;
use stormbreaker::driver::postgres::AsyncPgDb;

use super::event::{emit_in, Json};
use super::proto::renew_due;
use super::store;
use crate::auth::internal;
use crate::background::{Every, Stop};
use crate::db::Database;
use crate::log;

/// How often the models are looked at.
pub const EVERY: Duration = Duration::from_secs(15 * 60);

/// Looks now and then every `every` until it is time to stop.
pub async fn run(db: Database, stop: Stop, every: Duration) {
    let mut every = Every::new(every);
    loop {
        match stop.or(look(&db)).await {
            Some(Ok(())) => {}
            Some(Err(e)) => log::error("file reminders", &[("error", e.message.as_str().into())]),
            None => return,
        }
        if !every.beat(&stop).await {
            return;
        }
    }
}

async fn look(db: &Database) -> Result<(), Error> {
    let db = db.get().await.map_err(|e| internal("database", e))?;
    remind(&db, Utc::now()).await
}

/// Reports the files late at `now`, each once, whichever server sees it
/// first. One model that can't be read doesn't hold up the others.
pub async fn remind(db: &AsyncPgDb, now: DateTime<Utc>) -> Result<(), Error> {
    for m in store::renewing(db).await? {
        if let Err(e) = remind_of(db, &m, now).await {
            log::error(
                "file reminders: claim",
                &[
                    ("model_id", (&m.id).into()),
                    ("error", e.message.as_str().into()),
                ],
            );
        }
    }
    Ok(())
}

async fn remind_of(db: &AsyncPgDb, m: &tables::MlModel, now: DateTime<Utc>) -> Result<(), Error> {
    if m.job_id.is_empty() {
        return Ok(());
    }
    let Some(last) = last_file(db, m).await? else {
        return Ok(());
    };
    let Some((due, true)) = renew_due(m.renew_every_seconds, Some(last), now) else {
        return Ok(());
    };
    if !store::claim_renew_warning(db, &m.id, due).await? {
        return Ok(());
    }
    let event = vec![
        ("model_id", Json::str(&m.id)),
        ("name", Json::str(&m.name)),
        (
            "due",
            Json::Str(due.to_rfc3339_opts(SecondsFormat::Secs, true)),
        ),
        ("every_seconds", Json::Int(m.renew_every_seconds)),
    ];
    let team = m.team_id.as_deref().unwrap_or("");
    emit_in(db, team, "model.file_due", event).await;
    Ok(())
}

/// When a model last got a file: the newest one sent, else its first run's
/// examples. None when that run is gone.
async fn last_file(db: &AsyncPgDb, m: &tables::MlModel) -> Result<Option<DateTime<Utc>>, Error> {
    let Some(made) = store::job(db, &m.job_id).await? else {
        return Ok(None);
    };
    if let Some(f) = store::example_files(db, &m.id, 1).await?.first() {
        return Ok(Some(f.create_time));
    }
    let first = match made.parent_id.as_str() {
        "" => None,
        parent => store::job(db, parent).await?,
    };
    Ok(Some(first.unwrap_or(made).create_time))
}
