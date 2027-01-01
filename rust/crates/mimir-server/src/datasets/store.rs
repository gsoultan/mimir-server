// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Reading datasets and what reads them, through stormbreaker.

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Utc};
use kakarot::Error;
use mimir_arch::Architecture;
use mimir_store as tables;
use stormbreaker::aio::{AsyncDatabase, AsyncTransaction};
use stormbreaker::driver::postgres::AsyncPgDb;
use stormbreaker::prelude::*;
use stormbreaker::Select;

use super::archs;
use crate::auth::internal;

/// How the description of a run an order forecast started begins.
pub const FORECAST_TAUGHT: &str = "Taught by the visit forecast ";

// Where a dataset came from.
pub const ORIGIN_UPLOAD: &str = "upload";
pub const ORIGIN_QUERY: &str = "query";
pub const ORIGIN_STORAGE: &str = "storage";
pub const ORIGIN_MADE_UP: &str = "made_up";
pub const ORIGIN_BUILT_IN: &str = "built_in";
pub const ORIGIN_FORECAST: &str = "forecast";
pub const ORIGIN_MODEL_COPY: &str = "model_copy";
pub const ORIGIN_HISTORY: &str = "history";

const JOB_QUEUED: i32 = 1;
const JOB_RUNNING: i32 = 2;

/// Something that reads a dataset.
#[derive(Clone, Debug, PartialEq)]
pub struct Use {
    pub dataset_id: String,
    pub kind: &'static str,
    pub id: String,
    pub name: String,
    pub busy: bool,
}

/// What reads a team's datasets, and the origins its uses decide.
#[derive(Default)]
pub struct Usage {
    pub uses: Vec<Use>,
    pub origin: HashMap<String, &'static str>,
}

fn db_err(what: &'static str) -> impl Fn(stormbreaker::Error) -> Error {
    move |e| internal(what, e)
}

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

/// A team's datasets, newest first.
fn of_team(team: &str) -> Select<tables::Dataset> {
    tables::Dataset::query()
        .filter(tables::Dataset::TEAM_ID.eq(Some(team.to_owned())))
        .order_by(tables::Dataset::CREATE_TIME.desc())
        .order_by(tables::Dataset::ID.desc())
        .limit(1000)
}

/// A team's datasets, newest first.
pub async fn list(db: &AsyncPgDb, team: &str) -> Result<Vec<tables::Dataset>, Error> {
    of_team(team)
        .all_async(db)
        .await
        .map_err(db_err("list datasets"))
}

/// The names of those datasets by id, for what reads them.
pub async fn names(db: &AsyncPgDb, team: &str) -> Result<HashMap<String, String>, Error> {
    let found = of_team(team)
        .project_async(db, (tables::Dataset::ID, tables::Dataset::NAME))
        .await
        .map_err(db_err("dataset names"))?;
    Ok(found.into_iter().collect())
}

/// How many rows each of them has, by id.
pub async fn row_counts(db: &AsyncPgDb, team: &str) -> Result<HashMap<String, i64>, Error> {
    let found = of_team(team)
        .project_async(db, (tables::Dataset::ID, tables::Dataset::ROWS))
        .await
        .map_err(db_err("dataset rows"))?;
    Ok(found.into_iter().collect())
}

/// What one dataset is called, for what shows no more of it.
pub async fn name(db: &AsyncPgDb, id: &str) -> Result<Option<String>, Error> {
    let found = tables::Dataset::query()
        .filter(tables::Dataset::ID.eq(id.to_owned()))
        .pluck_async(db, tables::Dataset::NAME)
        .await
        .map_err(db_err("dataset name"))?;
    Ok(found.into_iter().next())
}

/// One dataset.
pub async fn get(db: &AsyncPgDb, id: &str) -> Result<Option<tables::Dataset>, Error> {
    tables::Dataset::query()
        .filter(tables::Dataset::ID.eq(id.to_owned()))
        .first_async(db)
        .await
        .map_err(db_err("get dataset"))
}

/// The versions of a dataset, newest first.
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

/// The model types people described, sorted by name, without names a built-in
/// one has.
pub async fn customs(db: &AsyncPgDb) -> Result<Vec<Architecture>, Error> {
    Ok(crate::models::store::registry(db).await?.customs)
}

/// What [`uses`] reads of a training run.
#[derive(Model, Debug, Clone)]
#[storm(table = "training_jobs")]
struct Run {
    #[storm(primary_key)]
    id: String,
    name: String,
    description: String,
    dataset_id: String,
    status: i32,
    model_id: String,
    base_model_id: String,
    study_of: String,
    team_id: Option<String>,
    create_time: DateTime<Utc>,
}

/// What reads a team's datasets, or only those named in `of`: training runs
/// and the models they made, solutions, scorings, visit plans, order
/// forecasts and benchmarks. It reads only the columns it needs: a page asks
/// for this often, and a run's report or a plan's routes are large.
pub async fn uses(db: &AsyncPgDb, team: &str, of: Option<&[&str]>) -> Result<Usage, Error> {
    let mut out = Usage::default();
    let team_v = Some(team.to_owned());

    let mut q = Run::query().filter(Run::TEAM_ID.eq(team_v.clone()));
    if let Some(ids) = of {
        q = q.filter(Run::DATASET_ID.is_in(ids.iter().copied()));
    }
    let runs = q
        .order_by(Run::CREATE_TIME.desc())
        .order_by(Run::ID.desc())
        .limit(10000)
        .all_async(db)
        .await
        .map_err(db_err("dataset uses: runs"))?;
    type F = tables::VisitForecast;
    let forecasts = F::query()
        .filter(F::TEAM_ID.eq(team_v.clone()))
        .limit(1000)
        .project_async(db, (F::ID, F::NAME, F::CHANCE_JOB_ID, F::AMOUNT_JOB_ID))
        .await
        .map_err(db_err("dataset uses: forecasts"))?;
    // The runs of each forecast's latest teaching.
    let mut latest: HashSet<String> = HashSet::new();
    let mut by_name: HashMap<String, String> = HashMap::new();
    for (id, name, chance, amount) in forecasts {
        latest.extend([chance, amount]);
        by_name.insert(name, id);
    }
    let model_name: HashMap<String, String> = tables::MlModel::query()
        .filter(tables::MlModel::TEAM_ID.eq(team_v.clone()))
        .limit(10000)
        .project_async(db, (tables::MlModel::ID, tables::MlModel::NAME))
        .await
        .map_err(db_err("dataset uses: models"))?
        .into_iter()
        .collect();

    // A dataset whose every run continues a model is that model's own
    // copy of examples another model or run shared.
    let mut first_run: HashSet<&str> = HashSet::new();
    let mut has_run: HashSet<&str> = HashSet::new();
    let mut seen_model: HashSet<(&str, &str)> = HashSet::new();
    let mut seen_forecast: HashSet<(&str, &str)> = HashSet::new();
    for r in &runs {
        let d = r.dataset_id.as_str();
        has_run.insert(d);
        if r.base_model_id.is_empty() {
            first_run.insert(d);
        }
        let busy = r.status == JOB_QUEUED || r.status == JOB_RUNNING || latest.contains(&r.id);
        // A study's runs go with the run they study, so only that one is
        // listed; a busy one still holds the dataset.
        if r.study_of.is_empty() {
            out.uses.push(Use {
                dataset_id: d.to_owned(),
                kind: "training_run",
                id: r.id.clone(),
                name: r.name.clone(),
                busy,
            });
        }
        if let Some(name) = model_name.get(&r.model_id) {
            if seen_model.insert((d, &r.model_id)) {
                out.uses.push(Use {
                    dataset_id: d.to_owned(),
                    kind: "model",
                    id: r.model_id.clone(),
                    name: name.clone(),
                    busy: false,
                });
            }
        }
        if let Some(rest) = r.description.strip_prefix(FORECAST_TAUGHT) {
            out.origin.insert(d.to_owned(), ORIGIN_FORECAST);
            let name = rest.strip_suffix('.').unwrap_or(rest);
            if let Some(id) = by_name.get(name) {
                if seen_forecast.insert((d, id)) {
                    out.uses.push(Use {
                        dataset_id: d.to_owned(),
                        kind: "visit_forecast",
                        id: id.clone(),
                        name: name.to_owned(),
                        busy: latest.contains(&r.id),
                    });
                }
            }
        }
    }
    for d in has_run.difference(&first_run) {
        out.origin
            .entry((*d).to_owned())
            .or_insert(ORIGIN_MODEL_COPY);
    }

    macro_rules! other {
        ($t:ident, $kind:literal, $what:literal) => {{
            type T = tables::$t;
            let mut q = T::query()
                .filter(T::TEAM_ID.eq(team_v.clone()))
                .filter(T::DATASET_ID.ne(String::new()));
            if let Some(ids) = of {
                q = q.filter(T::DATASET_ID.is_in(ids.iter().copied()));
            }
            let found = q
                .limit(1000)
                .project_async(db, (T::DATASET_ID, T::ID, T::NAME))
                .await
                .map_err(db_err($what))?;
            out.uses
                .extend(found.into_iter().map(|(dataset_id, id, name)| Use {
                    dataset_id,
                    kind: $kind,
                    id,
                    name,
                    busy: false,
                }));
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

/// The files a dataset keeps under `data`: its CSV, its photo ZIP and its rows
/// as they came before fixes.
fn files(data: &str, id: &str) -> [std::path::PathBuf; 3] {
    let dir = std::path::Path::new(data).join("datasets");
    [
        dir.join(format!("{id}.csv")),
        dir.join(format!("{id}.zip")),
        dir.join(format!("{id}.before-fixes.csv")),
    ]
}

async fn remove_files(data: &str, id: &str) -> Result<(), Error> {
    let gone = crate::files::remove(files(data, id)).await;
    gone.map_err(|e| internal("remove dataset file", e))
}

/// Removes a dataset and its files, refusing while training runs point at it.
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
    remove_files(data, id).await?;
    Ok(Delete::Done(0))
}

/// Deletes the training runs that learned from a dataset, then the dataset,
/// all at once or not at all; the models they made stay. A run waiting or
/// running, or one an order forecast's latest teaching started, keeps them
/// all.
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
    // Beside the models directory.
    let runs = std::path::Path::new(data).join("training");
    let runs = crate::files::remove(jobs.iter().map(|j| runs.join(j)));
    // Both are handed over at once, so that a caller who leaves now leaves
    // nothing of it behind.
    let (_, gone) = kinetio::future::join(runs, remove_files(data, id)).await;
    gone?;
    Ok(done)
}

async fn delete_in<E>(tx: &E, id: &str) -> Result<(Delete, Vec<String>), Error>
where
    E: stormbreaker::aio::AsyncExecutor
        + stormbreaker::shard::Reaches<stormbreaker::shard::Unsharded>
        + ?Sized,
{
    type J = tables::TrainingJob;
    let failed = db_err("delete dataset and runs");
    // Not what the runs came to: their reports are large.
    let rows = J::query()
        .filter(J::DATASET_ID.eq(id.to_owned()))
        .for_update()
        .limit(10000)
        .project_async(tx, (J::ID, J::STATUS, J::STUDY_OF))
        .await
        .map_err(&failed)?;
    if rows
        .iter()
        .any(|(_, status, _)| [JOB_QUEUED, JOB_RUNNING].contains(status))
    {
        return Ok((Delete::InUse, Vec::new()));
    }
    let runs = rows.iter().filter(|(_, _, study)| study.is_empty()).count();
    let ids: Vec<String> = rows.into_iter().map(|(id, ..)| id).collect();
    if !ids.is_empty() {
        for col in [
            tables::VisitForecast::CHANCE_JOB_ID,
            tables::VisitForecast::AMOUNT_JOB_ID,
        ] {
            let busy = tables::VisitForecast::query()
                .filter(col.is_in(ids.iter().cloned()))
                .exists_async(tx)
                .await
                .map_err(&failed)?;
            if busy {
                return Ok((Delete::InUse, Vec::new()));
            }
        }
        J::query()
            .filter(J::ID.is_in(ids.iter().cloned()))
            .delete_async(tx)
            .await
            .map_err(&failed)?;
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
