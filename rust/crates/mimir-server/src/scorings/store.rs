// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Scorings through stormbreaker: a row each, with the rows kept from an
//! upload and the latest results in `<data>/scorings/`.

use std::path::{Path, PathBuf};

use kakarot::Result;
use mimir_store as tables;
use stormbreaker::driver::postgres::AsyncPgDb;
use stormbreaker::prelude::*;

use super::models::JOB_RUNNING;
use crate::auth::internal;
use crate::benchmarks::store::now;
use crate::files;
use crate::secret::SecretBox;

/// A scoring: the row, its DSN opened.
pub struct Scoring {
    pub row: tables::Scoring,
    pub dsn: String,
}

pub fn dir(data: &str) -> PathBuf {
    Path::new(data).join("scorings")
}

pub fn input_path(data: &str, id: &str) -> PathBuf {
    dir(data).join(format!("{id}.in.csv"))
}

pub fn result_path(data: &str, id: &str) -> PathBuf {
    dir(data).join(format!("{id}.csv"))
}

pub fn temp_path(data: &str, id: &str) -> PathBuf {
    dir(data).join(format!("{id}.part"))
}

/// Where it is counted how often the server went down with it.
pub fn tries_path(data: &str, id: &str) -> PathBuf {
    dir(data).join(format!("{id}.tries"))
}

/// The DSN is opened, and a scoring whose DSN can't be is an error.
pub(super) fn open(secrets: Option<&SecretBox>, row: tables::Scoring) -> Result<Scoring> {
    let context = format!("scorings.dsn:{}", row.id);
    let dsn = match secrets {
        Some(b) => b
            .open(&row.dsn, &context)
            .map_err(|e| internal("open scoring dsn", e))?,
        None if row.dsn.starts_with("enc:") => {
            return Err(internal("open scoring dsn", "no secret key"));
        }
        None => row.dsn.clone(),
    };
    Ok(Scoring { row, dsn })
}

/// One scoring.
pub async fn get(db: &AsyncPgDb, secrets: Option<&SecretBox>, id: &str) -> Result<Option<Scoring>> {
    tables::Scoring::query()
        .filter(tables::Scoring::ID.eq(id.to_owned()))
        .first_async(db)
        .await
        .map_err(|e| internal("get scoring", e))?
        .map(|r| open(secrets, r))
        .transpose()
}

/// A team's scorings, newest first, of one model when it is set.
pub async fn list(
    db: &AsyncPgDb,
    secrets: Option<&SecretBox>,
    team: &str,
    model: &str,
) -> Result<Vec<Scoring>> {
    let mut q = tables::Scoring::query().filter(tables::Scoring::TEAM_ID.eq(Some(team.to_owned())));
    if !model.is_empty() {
        q = q.filter(tables::Scoring::MODEL_ID.eq(model.to_owned()));
    }
    q.order_by(tables::Scoring::CREATE_TIME.desc())
        .order_by(tables::Scoring::ID.desc())
        .limit(1000)
        .all_async(db)
        .await
        .map_err(|e| internal("list scorings", e))?
        .into_iter()
        .map(|r| open(secrets, r))
        .collect()
}

/// How often it runs again, the next run one interval from now; 0 stops it.
/// Whether the scoring was there.
pub async fn set_repeat(db: &AsyncPgDb, id: &str, seconds: i64) -> Result<bool> {
    let next = (seconds > 0).then(|| now() + chrono::Duration::seconds(seconds));
    let n = tables::Scoring::query()
        .filter(tables::Scoring::ID.eq(id.to_owned()))
        .update_async(
            db,
            vec![
                tables::Scoring::REPEAT_SECONDS.set(seconds),
                tables::Scoring::NEXT_RUN.set(next),
            ],
        )
        .await
        .map_err(|e| internal("set scoring repeat", e))?;
    Ok(n > 0)
}

/// The row and its files; a running one can't go. Whether it went.
pub async fn delete(db: &AsyncPgDb, data: &str, id: &str) -> Result<bool> {
    let all = [
        input_path(data, id),
        result_path(data, id),
        temp_path(data, id),
        tries_path(data, id),
    ];
    let (db, id) = (db.clone(), id.to_owned());
    files::to_its_end(0, async move {
        let n = tables::Scoring::query()
            .filter(tables::Scoring::ID.eq(id))
            .filter(tables::Scoring::STATUS.ne(JOB_RUNNING))
            .delete_async(&db)
            .await
            .map_err(|e| internal("delete scoring", e))?;
        if n == 0 {
            return Ok(false);
        }
        match files::remove(all).await {
            Ok(()) => Ok(true),
            Err(e) => Err(internal("remove scoring file", e)),
        }
    })
    .await
}
