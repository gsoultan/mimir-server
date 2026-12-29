// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Forecasts, and models from a history, as they are made and taught: the
//! part of internal/store's visitforecasts.go that writes them.

use std::os::unix::fs::DirBuilderExt;
use std::path::Path;

use chrono::{DateTime, Duration, Utc};
use kakarot::Error;
use mimir_store as tables;
use serde_json::{json, Value};
use stormbreaker::aio::AsyncCrud;
use stormbreaker::driver::postgres::AsyncPgDb;
use stormbreaker::prelude::*;
use tables::VisitForecast as Forecast;

use super::service::from_history;
use super::store::{db_err, forecast_file, forecast_files, forecast_update, now, remove};
use crate::auth::internal;
use crate::datasets::fixes::write_file_atomic;
use crate::documents::store::document_dir;
use crate::files;
use crate::models::store as models;
use crate::scorings::store as scorings;

/// Makes the folder a file goes in, for this server alone to read.
pub(super) fn folder(file: &Path) -> std::io::Result<()> {
    let Some(dir) = file.parent() else {
        return Ok(());
    };
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
}

/// A forecast with nothing in it yet.
pub fn blank() -> Forecast {
    Forecast {
        id: String::new(),
        create_time: now(),
        name: String::new(),
        team_id: None,
        driver: String::new(),
        dsn: String::new(),
        orders_query: String::new(),
        visits_query: String::new(),
        findings: json!({}),
        chance_job_id: String::new(),
        amount_job_id: String::new(),
        chance_model_id: String::new(),
        amount_model_id: String::new(),
        error: String::new(),
        created_by: String::new(),
        taught_at: None,
        teaches: 0,
        repeat_seconds: 0,
        next_run: None,
        history_months: 0,
        proof: json!({}),
        connection_id: String::new(),
        promos_query: String::new(),
        days_off_query: String::new(),
        question: String::new(),
        recent_days: 0,
        longer_days: 0,
        average_days: 0,
        ahead_days: 0,
        spec: json!({}),
    }
}

/// A forecast's upload: which one it is (see [`forecast_file`]) and its
/// bytes.
pub type Upload = (String, Vec<u8>);

/// Keeps uploads as files, each in place of the one before.
pub async fn keep(data: &str, id: &str, uploads: Vec<Upload>) -> Result<(), Error> {
    let files: Vec<_> = uploads
        .into_iter()
        .map(|(what, b)| (forecast_file(data, id, &what), b))
        .collect();
    files::aside(move || {
        for (path, b) in &files {
            folder(path)?;
            write_file_atomic(path, b)?;
        }
        Ok(())
    })
    .await
    .map_err(|e: std::io::Error| internal("write visit forecast rows", e))
}

/// Go's `CreateVisitForecast`: the forecast with its uploads. `fc.id` is
/// set, and `fc.dsn` sealed for it, by the caller.
pub async fn create(
    db: &AsyncPgDb,
    data: &str,
    mut fc: Forecast,
    uploads: Vec<Upload>,
) -> Result<Forecast, Error> {
    fc.create_time = now();
    fc.next_run =
        (fc.repeat_seconds > 0).then(|| fc.create_time + Duration::seconds(fc.repeat_seconds));
    let kept = keep(data, &fc.id, uploads).await;
    let made = match kept {
        Ok(()) => fc
            .insert_async(db)
            .await
            .map(|_| ())
            .map_err(db_err("insert visit forecast")),
        Err(e) => Err(e),
    };
    if let Err(e) = made {
        let _ = remove(&forecast_files(data, &fc.id), "remove visit forecast files");
        return Err(e);
    }
    Ok(fc)
}

/// Every team's models from a history, the oldest first. Go's
/// `HistoryModels`.
pub async fn history_models(db: &AsyncPgDb) -> Result<Vec<Forecast>, Error> {
    let all = Forecast::query()
        .order_by(Forecast::CREATE_TIME.asc())
        .order_by(Forecast::ID.asc())
        .limit(10000)
        .all_async(db)
        .await
        .map_err(db_err("history models"))?;
    Ok(all.into_iter().filter(from_history).collect())
}

/// The runs a teaching started.
#[derive(Clone, Debug, Default)]
pub struct Started {
    pub chance: String,
    pub amount: String,
}

/// Writes down a teaching that started its runs, or why it couldn't
/// start; and when the forecast is taught next. Go's
/// `TaughtVisitForecast`.
pub async fn taught(
    db: &AsyncPgDb,
    fc: &Forecast,
    findings: Option<Value>,
    runs: Result<Started, &str>,
) -> Result<(), Error> {
    let mut set = Vec::new();
    if let Some(f) = findings {
        set.push(Forecast::FINDINGS.set(f));
    }
    match runs {
        Err(why) => set.push(Forecast::ERROR.set(why.to_owned())),
        Ok(s) => set.extend([
            Forecast::ERROR.set(String::new()),
            Forecast::CHANCE_JOB_ID.set(s.chance),
            Forecast::AMOUNT_JOB_ID.set(s.amount),
            Forecast::TAUGHT_AT.set(Some(now())),
            Forecast::TEACHES.set(fc.teaches + 1),
        ]),
    }
    if fc.repeat_seconds > 0 {
        let next = now() + Duration::seconds(fc.repeat_seconds);
        set.push(Forecast::NEXT_RUN.set(Some(next)));
    }
    found(forecast_update(db, &fc.id, set).await?)
}

/// Go's `ErrNotFound` of an update: the forecast was deleted meanwhile.
fn found(there: bool) -> Result<(), Error> {
    if there {
        Ok(())
    } else {
        Err(internal("update visit forecast", "store: not found"))
    }
}

/// Writes down what a forecast's rows showed. Go's
/// `SetVisitForecastFindings`.
pub async fn set_findings(db: &AsyncPgDb, id: &str, findings: Value) -> Result<(), Error> {
    found(forecast_update(db, id, vec![Forecast::FINDINGS.set(findings)]).await?)
}

/// Sets how many months back a forecast learns from, with what its rows
/// showed over them. Go's `SetVisitForecastHistory`.
pub async fn set_history(
    db: &AsyncPgDb,
    id: &str,
    months: i64,
    findings: Value,
) -> Result<(), Error> {
    let set = vec![
        Forecast::HISTORY_MONTHS.set(months),
        Forecast::FINDINGS.set(findings),
    ];
    found(forecast_update(db, id, set).await?)
}

/// Keeps a forecast's queries, its spec's included, with what the rows
/// they gave showed. Go's `SetVisitForecastQueries`.
pub async fn set_queries(db: &AsyncPgDb, fc: &Forecast, findings: Value) -> Result<(), Error> {
    let mut set = vec![
        Forecast::ORDERS_QUERY.set(fc.orders_query.clone()),
        Forecast::VISITS_QUERY.set(fc.visits_query.clone()),
        Forecast::PROMOS_QUERY.set(fc.promos_query.clone()),
        Forecast::DAYS_OFF_QUERY.set(fc.days_off_query.clone()),
        Forecast::FINDINGS.set(findings),
    ];
    if from_history(fc) {
        set.push(Forecast::SPEC.set(fc.spec.clone()));
    }
    found(forecast_update(db, &fc.id, set).await?)
}

/// The forecasts due to be taught again at `at`, each with its next time
/// moved on by its interval so another server doesn't take it too; one
/// another server moved first is left out. Go's `DueVisitForecasts`.
pub async fn due(db: &AsyncPgDb, at: DateTime<Utc>) -> Result<Vec<Forecast>, Error> {
    let rows = Forecast::query()
        .filter(Forecast::REPEAT_SECONDS.gt(0))
        .filter(Forecast::NEXT_RUN.is_not_null())
        .filter(Forecast::NEXT_RUN.le(Some(at)))
        .order_by(Forecast::NEXT_RUN.asc())
        .order_by(Forecast::ID.asc())
        .limit(20)
        .all_async(db)
        .await
        .map_err(db_err("due visit forecasts"))?;
    let mut out = Vec::with_capacity(rows.len());
    for fc in rows {
        let next = at + Duration::seconds(fc.repeat_seconds);
        let n = Forecast::query()
            .filter(Forecast::ID.eq(fc.id.clone()))
            .filter(Forecast::NEXT_RUN.eq(fc.next_run))
            .update_async(db, vec![Forecast::NEXT_RUN.set(Some(next))])
            .await
            .map_err(db_err("due visit forecasts"))?;
        if n > 0 {
            out.push(fc);
        }
    }
    Ok(out)
}

/// Deletes a model with everything it alone keeps: its versions, scorings,
/// document collections and files. False when it was gone. Go's `Delete`
/// on a model.
pub async fn delete_model(db: &AsyncPgDb, data: &str, id: &str) -> Result<bool, Error> {
    let scorings = tables::Scoring::query()
        .filter(tables::Scoring::MODEL_ID.eq(id.to_owned()))
        .limit(100_000)
        .all_async(db)
        .await
        .map_err(db_err("model scorings"))?;
    let collections = tables::Collection::query()
        .filter(tables::Collection::EMBEDDING_MODEL_ID.eq(id.to_owned()))
        .limit(100_000)
        .all_async(db)
        .await
        .map_err(db_err("model collections"))?;
    let versions = models::versions(db, id).await?;
    // What hangs off the model goes with it, by the foreign keys.
    let n = tables::MlModel::query()
        .filter(tables::MlModel::ID.eq(id.to_owned()))
        .delete_async(db)
        .await
        .map_err(db_err("delete model"))?;
    if n == 0 {
        return Ok(false);
    }
    let mut files = vec![models::weights_path(data, id)];
    files.extend(versions.iter().map(|v| models::version_path(data, &v.id)));
    for s in &scorings {
        files.extend([
            scorings::input_path(data, &s.id),
            scorings::result_path(data, &s.id),
            scorings::temp_path(data, &s.id),
        ]);
    }
    let folders: Vec<_> = collections
        .iter()
        .map(|c| document_dir(data, &c.id))
        .collect();
    files::aside(move || {
        for folder in folders {
            let _ = std::fs::remove_dir_all(folder);
        }
        remove(&files, "remove model files")
    })
    .await?;
    Ok(true)
}
