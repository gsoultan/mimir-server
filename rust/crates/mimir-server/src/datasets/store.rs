// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Reading datasets and what reads them, through stormbreaker, as
//! internal/store's training.go and datasetuses.go read them.

use std::collections::{HashMap, HashSet};

use kakarot::Error;
use mimir_store as tables;
use stormbreaker::aio::{AsyncDatabase, AsyncTransaction};
use stormbreaker::driver::postgres::AsyncPgDb;
use stormbreaker::prelude::*;

use super::archs::{self, Trait};
use crate::auth::internal;

/// Go's `ForecastTaught`: how the description of a run an order forecast
/// started begins.
pub const FORECAST_TAUGHT: &str = "Taught by the visit forecast ";

// Where a dataset came from: Go's `store.Origin*`.
pub const ORIGIN_UPLOAD: &str = "upload";
pub const ORIGIN_QUERY: &str = "query";
pub const ORIGIN_STORAGE: &str = "storage";
pub const ORIGIN_MADE_UP: &str = "made_up";
pub const ORIGIN_BUILT_IN: &str = "built_in";
pub const ORIGIN_FORECAST: &str = "forecast";
pub const ORIGIN_MODEL_COPY: &str = "model_copy";
pub const ORIGIN_HISTORY: &str = "history";

// Go's `JobQueued` and `JobRunning`.
const JOB_QUEUED: i32 = 1;
const JOB_RUNNING: i32 = 2;

/// Something that reads a dataset. Go's `store.DatasetUse`.
#[derive(Clone, Debug, PartialEq)]
pub struct Use {
    pub dataset_id: String,
    pub kind: &'static str,
    pub id: String,
    pub name: String,
    pub busy: bool,
}

/// What reads a team's datasets, and the origins its uses decide. Go's
/// `store.DatasetUsage`.
#[derive(Default)]
pub struct Usage {
    pub uses: Vec<Use>,
    pub origin: HashMap<String, &'static str>,
}

fn db_err(what: &'static str) -> impl Fn(stormbreaker::Error) -> Error {
    move |e| internal(what, e)
}

/// Go's `Dataset.Origin`.
pub fn origin(d: &tables::Dataset, u: &Usage) -> &'static str {
    if !d.forecast_id.is_empty() {
        return ORIGIN_HISTORY;
    }
    if let Some(o) = u.origin.get(&d.id) {
        return o;
    }
    if !d.made_from.is_empty() {
        ORIGIN_MADE_UP
    } else if d.driver == "s3" {
        ORIGIN_STORAGE
    } else if !d.driver.is_empty() {
        ORIGIN_QUERY
    } else if d.kind == archs::MNIST {
        ORIGIN_BUILT_IN
    } else {
        ORIGIN_UPLOAD
    }
}

/// A team's datasets, newest first. Go's `ListDatasets`.
pub async fn list(db: &AsyncPgDb, team: &str) -> Result<Vec<tables::Dataset>, Error> {
    tables::Dataset::query()
        .filter(tables::Dataset::TEAM_ID.eq(Some(team.to_owned())))
        .order_by(tables::Dataset::CREATE_TIME.desc())
        .order_by(tables::Dataset::ID.desc())
        .limit(1000)
        .all_async(db)
        .await
        .map_err(db_err("list datasets"))
}

/// One dataset. Go's `GetDataset`.
pub async fn get(db: &AsyncPgDb, id: &str) -> Result<Option<tables::Dataset>, Error> {
    tables::Dataset::query()
        .filter(tables::Dataset::ID.eq(id.to_owned()))
        .first_async(db)
        .await
        .map_err(db_err("get dataset"))
}

/// The versions of a dataset, newest first. Go's `DatasetVersions`.
pub async fn versions(db: &AsyncPgDb, id: &str) -> Result<Vec<tables::Dataset>, Error> {
    tables::Dataset::query()
        .filter(tables::Dataset::VERSION_OF.eq(id.to_owned()))
        .order_by(tables::Dataset::CREATE_TIME.desc())
        .order_by(tables::Dataset::ID.desc())
        .limit(1000)
        .all_async(db)
        .await
        .map_err(db_err("dataset versions"))
}

/// The model types people described, sorted by name, without names a
/// built-in one has: Go's `LoadArchitectures` and `SetCustom`.
pub async fn customs(db: &AsyncPgDb) -> Result<Vec<Trait>, Error> {
    let rows = tables::Architecture::query()
        .order_by(tables::Architecture::NAME.asc())
        .limit(1000)
        .all_async(db)
        .await
        .map_err(db_err("list architectures"))?;
    let mut out: Vec<Trait> = rows
        .into_iter()
        .filter(|a| !archs::BUILT_IN.iter().any(|b| b.name == a.name))
        .map(|a| archs::custom(&a.name, &a.input, &a.output))
        .collect();
    out.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(out)
}

/// Go's `DatasetUses`: training runs and the models they made, solutions,
/// scorings, visit plans, order forecasts and benchmarks. A dataset id
/// narrows it to that dataset.
pub async fn uses(db: &AsyncPgDb, team: &str, dataset: Option<&str>) -> Result<Usage, Error> {
    let mut out = Usage::default();
    let add = |out: &mut Usage, u: Use| {
        if dataset.is_none_or(|d| u.dataset_id == d) {
            out.uses.push(u);
        }
    };
    let team_v = Some(team.to_owned());

    let mut q =
        tables::TrainingJob::query().filter(tables::TrainingJob::TEAM_ID.eq(team_v.clone()));
    if let Some(d) = dataset {
        q = q.filter(tables::TrainingJob::DATASET_ID.eq(d.to_owned()));
    }
    let runs = q
        .order_by(tables::TrainingJob::CREATE_TIME.desc())
        .order_by(tables::TrainingJob::ID.desc())
        .limit(10000)
        .all_async(db)
        .await
        .map_err(db_err("dataset uses: runs"))?;
    let forecasts = tables::VisitForecast::query()
        .filter(tables::VisitForecast::TEAM_ID.eq(team_v.clone()))
        .limit(1000)
        .all_async(db)
        .await
        .map_err(db_err("dataset uses: forecasts"))?;
    // The runs of each forecast's latest teaching.
    let mut latest: HashSet<String> = HashSet::new();
    let mut by_name: HashMap<String, tables::VisitForecast> = HashMap::new();
    for f in forecasts {
        latest.insert(f.chance_job_id.clone());
        latest.insert(f.amount_job_id.clone());
        by_name.insert(f.name.clone(), f);
    }
    let models = tables::MlModel::query()
        .filter(tables::MlModel::TEAM_ID.eq(team_v.clone()))
        .limit(10000)
        .all_async(db)
        .await
        .map_err(db_err("dataset uses: models"))?;
    let model_name: HashMap<String, String> = models.into_iter().map(|m| (m.id, m.name)).collect();

    // A dataset whose every run continues a model is that model's own
    // copy of examples another model or run shared.
    let mut first_run: HashSet<String> = HashSet::new();
    let mut has_run: Vec<String> = Vec::new();
    let mut seen_model: HashSet<(String, String)> = HashSet::new();
    let mut seen_forecast: HashSet<(String, String)> = HashSet::new();
    for r in &runs {
        let d = r.dataset_id.clone();
        if !has_run.contains(&d) {
            has_run.push(d.clone());
        }
        if r.base_model_id.is_empty() {
            first_run.insert(d.clone());
        }
        let busy = r.status == JOB_QUEUED || r.status == JOB_RUNNING || latest.contains(&r.id);
        // A study's runs go with the run they study, so only that one is
        // listed; a busy one still holds the dataset.
        if r.study_of.is_empty() {
            add(
                &mut out,
                Use {
                    dataset_id: d.clone(),
                    kind: "training_run",
                    id: r.id.clone(),
                    name: r.name.clone(),
                    busy,
                },
            );
        }
        if let Some(name) = model_name.get(&r.model_id) {
            if seen_model.insert((d.clone(), r.model_id.clone())) {
                add(
                    &mut out,
                    Use {
                        dataset_id: d.clone(),
                        kind: "model",
                        id: r.model_id.clone(),
                        name: name.clone(),
                        busy: false,
                    },
                );
            }
        }
        if let Some(rest) = r.description.strip_prefix(FORECAST_TAUGHT) {
            out.origin.insert(d.clone(), ORIGIN_FORECAST);
            let name = rest.strip_suffix('.').unwrap_or(rest);
            if let Some(f) = by_name.get(name) {
                if seen_forecast.insert((d.clone(), f.id.clone())) {
                    add(
                        &mut out,
                        Use {
                            dataset_id: d.clone(),
                            kind: "visit_forecast",
                            id: f.id.clone(),
                            name: f.name.clone(),
                            busy: latest.contains(&r.id),
                        },
                    );
                }
            }
        }
    }
    for d in has_run {
        if !first_run.contains(&d) && !out.origin.contains_key(&d) {
            out.origin.insert(d, ORIGIN_MODEL_COPY);
        }
    }

    macro_rules! other {
        ($t:ident, $kind:literal, $what:literal) => {{
            let mut q = tables::$t::query()
                .filter(tables::$t::TEAM_ID.eq(team_v.clone()))
                .filter(tables::$t::DATASET_ID.ne(String::new()));
            if let Some(d) = dataset {
                q = q.filter(tables::$t::DATASET_ID.eq(d.to_owned()));
            }
            for r in q.limit(1000).all_async(db).await.map_err(db_err($what))? {
                add(
                    &mut out,
                    Use {
                        dataset_id: r.dataset_id,
                        kind: $kind,
                        id: r.id,
                        name: r.name,
                        busy: false,
                    },
                );
            }
        }};
    }
    other!(Solution, "solution", "dataset uses: solutions");
    other!(Scoring, "scoring", "dataset uses: scorings");
    other!(VisitPlan, "visit_plan", "dataset uses: visit plans");
    other!(Benchmark, "benchmark", "dataset uses: benchmarks");
    Ok(out)
}

/// What deleting a dataset came to.
#[derive(Debug, PartialEq)]
pub enum Delete {
    /// Gone, with this many of its training runs (studies not counted).
    Done(usize),
    Missing,
    /// Training runs still read it (or, with its runs, one is waiting or
    /// running, or an order forecast's latest teaching started one).
    InUse,
}

fn is_foreign_key(e: &stormbreaker::Error) -> bool {
    matches!(
        e,
        stormbreaker::Error::Constraint(c) if matches!(c.kind, stormbreaker::ConstraintKind::ForeignKey)
    )
}

/// The files a dataset keeps under `data`: its CSV, its photo ZIP and its
/// rows as they came before fixes. Go's `DatasetPath`, `archivePath` and
/// `rawPath`.
fn files(data: &str, id: &str) -> [std::path::PathBuf; 3] {
    let dir = std::path::Path::new(data).join("datasets");
    [
        dir.join(format!("{id}.csv")),
        dir.join(format!("{id}.zip")),
        dir.join(format!("{id}.before-fixes.csv")),
    ]
}

fn remove_files(data: &str, id: &str) -> Result<(), Error> {
    for p in files(data, id) {
        match std::fs::remove_file(&p) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                return Err(internal("remove dataset file", e));
            }
            _ => {}
        }
    }
    Ok(())
}

/// Go's `DeleteDataset`: removes a dataset and its files, refusing while
/// training runs point at it.
pub async fn delete(db: &AsyncPgDb, data: &str, id: &str) -> Result<Delete, Error> {
    let used = tables::TrainingJob::query()
        .filter(tables::TrainingJob::DATASET_ID.eq(id.to_owned()))
        .exists_async(db)
        .await
        .map_err(db_err("delete dataset"))?;
    if used {
        return Ok(Delete::InUse);
    }
    let n = match tables::Dataset::query()
        .filter(tables::Dataset::ID.eq(id.to_owned()))
        .delete_async(db)
        .await
    {
        Ok(n) => n,
        Err(e) if is_foreign_key(&e) => return Ok(Delete::InUse), // a run arrived since
        Err(e) => return Err(internal("delete dataset", e)),
    };
    if n == 0 {
        return Ok(Delete::Missing);
    }
    remove_files(data, id)?;
    Ok(Delete::Done(0))
}

/// Go's `DeleteDatasetAndRuns`: deletes the training runs that learned
/// from a dataset, then the dataset, all at once or not at all; the
/// models they made stay. A run waiting or running, or one an order
/// forecast's latest teaching started, keeps them all.
pub async fn delete_with_runs(db: &AsyncPgDb, data: &str, id: &str) -> Result<Delete, Error> {
    let tx = db.begin().await.map_err(db_err("begin"))?;
    let (done, jobs) = match delete_in(&tx, id).await {
        Ok(v) => v,
        Err(e) => {
            let _ = tx.rollback().await;
            return Err(e);
        }
    };
    if !matches!(done, Delete::Done(_)) {
        tx.rollback().await.map_err(db_err("rollback"))?;
        return Ok(done);
    }
    tx.commit().await.map_err(db_err("commit"))?;
    for j in jobs {
        // Go's `JobDir`: beside the models directory.
        let _ = std::fs::remove_dir_all(std::path::Path::new(data).join("training").join(j));
    }
    remove_files(data, id)?;
    Ok(done)
}

async fn delete_in<E>(tx: &E, id: &str) -> Result<(Delete, Vec<String>), Error>
where
    E: stormbreaker::aio::AsyncExecutor
        + stormbreaker::shard::Reaches<stormbreaker::shard::Unsharded>
        + ?Sized,
{
    let rows = tables::TrainingJob::query()
        .filter(tables::TrainingJob::DATASET_ID.eq(id.to_owned()))
        .for_update()
        .limit(10000)
        .all_async(tx)
        .await
        .map_err(db_err("delete dataset and runs"))?;
    if rows
        .iter()
        .any(|r| r.status == JOB_QUEUED || r.status == JOB_RUNNING)
    {
        return Ok((Delete::InUse, Vec::new()));
    }
    let ids: Vec<String> = rows.iter().map(|r| r.id.clone()).collect();
    if !ids.is_empty() {
        for col in [
            tables::VisitForecast::CHANCE_JOB_ID,
            tables::VisitForecast::AMOUNT_JOB_ID,
        ] {
            let busy = tables::VisitForecast::query()
                .filter(col.is_in(ids.iter().cloned()))
                .exists_async(tx)
                .await
                .map_err(db_err("delete dataset and runs"))?;
            if busy {
                return Ok((Delete::InUse, Vec::new()));
            }
        }
    }
    let runs = rows.iter().filter(|r| r.study_of.is_empty()).count();
    for r in &rows {
        tables::TrainingJob::query()
            .filter(tables::TrainingJob::ID.eq(r.id.clone()))
            .delete_async(tx)
            .await
            .map_err(db_err("delete dataset and runs"))?;
    }
    let n = match tables::Dataset::query()
        .filter(tables::Dataset::ID.eq(id.to_owned()))
        .delete_async(tx)
        .await
    {
        Ok(n) => n,
        Err(e) if is_foreign_key(&e) => return Ok((Delete::InUse, Vec::new())),
        Err(e) => return Err(internal("delete dataset and runs", e)),
    };
    if n == 0 {
        return Ok((Delete::Missing, Vec::new()));
    }
    Ok((Delete::Done(runs), ids))
}
