// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Visit plans and order forecasts in the database and the data folder,
//! through stormbreaker, as internal/store's visitplans.go and
//! visitforecasts.go keep them.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use chrono::{DateTime, DurationRound, Utc};
use kakarot::Error;
use mimir_store as tables;
use serde_json::Value;
use stormbreaker::driver::postgres::AsyncPgDb;
use stormbreaker::prelude::*;

use crate::auth::internal;

// Go's `JobStatus` values.
pub const JOB_QUEUED: i32 = 1;
pub const JOB_RUNNING: i32 = 2;
pub const JOB_SUCCEEDED: i32 = 3;
pub const JOB_FAILED: i32 = 4;
pub const JOB_CANCELLED: i32 = 5;

pub(super) fn db_err(what: &'static str) -> impl Fn(stormbreaker::Error) -> Error {
    move |e| internal(what, e)
}

/// Go's store `now()`: the time to the millisecond.
pub fn now() -> DateTime<Utc> {
    let t = Utc::now();
    t.duration_trunc(chrono::Duration::milliseconds(1))
        .unwrap_or(t)
}

/// One plan. Go's `GetVisitPlan`.
pub async fn plan(db: &AsyncPgDb, id: &str) -> Result<Option<tables::VisitPlan>, Error> {
    tables::VisitPlan::query()
        .filter(tables::VisitPlan::ID.eq(id.to_owned()))
        .first_async(db)
        .await
        .map_err(db_err("get visit plan"))
}

/// A team's plans, newest first. Go's `ListVisitPlans`.
pub async fn plans(db: &AsyncPgDb, team: &str) -> Result<Vec<tables::VisitPlan>, Error> {
    tables::VisitPlan::query()
        .filter(tables::VisitPlan::TEAM_ID.eq(Some(team.to_owned())))
        .order_by(tables::VisitPlan::CREATE_TIME.desc())
        .order_by(tables::VisitPlan::ID.desc())
        .limit(1000)
        .all_async(db)
        .await
        .map_err(db_err("list visit plans"))
}

/// Picks a plan's salespeople to list. Go's `PlanSalespeopleQuery`.
pub struct PeopleQuery<'a> {
    pub area: &'a str,
    pub search: &'a str,
    pub need_look: bool,
    pub order: &'a str,
    pub limit: i64,
    pub offset: i64,
}

/// One page of a plan's salespeople and how many match in all. Go's
/// `ListPlanSalespeople`.
pub async fn plan_people(
    db: &AsyncPgDb,
    plan_id: &str,
    q: &PeopleQuery<'_>,
) -> Result<(Vec<tables::VisitPlanSalesperson>, i64), Error> {
    type P = tables::VisitPlanSalesperson;
    let search = q.search.trim().to_lowercase();
    let mut base = P::query().filter(P::PLAN_ID.eq(plan_id.to_owned()));
    if !q.area.is_empty() {
        base = base.filter(P::AREA.eq(q.area.to_owned()));
    }
    if !search.is_empty() {
        let escaped = search
            .replace('\\', "\\\\")
            .replace('%', "\\%")
            .replace('_', "\\_");
        base = base.filter(P::SEARCH_TEXT.like(format!("%{escaped}%")));
    }
    if q.need_look {
        base = base.filter(P::NEED_LOOK.eq(true));
    }
    let total = base
        .count_async(db)
        .await
        .map_err(db_err("count plan salespeople"))?;
    let mut rows = match q.order {
        "covered" => base
            .order_by(P::NEED_LOOK.desc())
            .order_by(P::COVERED.asc()),
        "visits" => base.order_by(P::VISITS.desc()),
        "left" => base.order_by(P::LIKELY_LEFT.desc()),
        _ => base,
    };
    rows = rows
        .order_by(P::NAME.asc())
        .order_by(P::SALESPERSON_ID.asc());
    let limit = if q.limit <= 0 || q.limit > 200 {
        50
    } else {
        q.limit
    };
    let rows = rows
        .limit(u64::try_from(limit).unwrap_or(50))
        .offset(u64::try_from(q.offset.max(0)).unwrap_or(0))
        .all_async(db)
        .await
        .map_err(db_err("list plan salespeople"))?;
    Ok((rows, total))
}

/// All of a plan's salespeople, by name. Go's `AllPlanSalespeople`.
pub async fn all_plan_people(
    db: &AsyncPgDb,
    plan_id: &str,
) -> Result<Vec<tables::VisitPlanSalesperson>, Error> {
    type P = tables::VisitPlanSalesperson;
    P::query()
        .filter(P::PLAN_ID.eq(plan_id.to_owned()))
        .order_by(P::NAME.asc())
        .order_by(P::SALESPERSON_ID.asc())
        .all_async(db)
        .await
        .map_err(db_err("plan salespeople"))
}

/// The ids of a plan's salespeople's rows, by name.
pub async fn plan_people_ids(db: &AsyncPgDb, plan_id: &str) -> Result<Vec<String>, Error> {
    type P = tables::VisitPlanSalesperson;
    P::query()
        .filter(P::PLAN_ID.eq(plan_id.to_owned()))
        .order_by(P::NAME.asc())
        .order_by(P::SALESPERSON_ID.asc())
        .pluck_async(db, P::ID)
        .await
        .map_err(db_err("plan salespeople"))
}

/// The salespeople whose rows have these ids, in no order.
pub async fn plan_people_by_id(
    db: &AsyncPgDb,
    ids: &[String],
) -> Result<Vec<tables::VisitPlanSalesperson>, Error> {
    type P = tables::VisitPlanSalesperson;
    P::query()
        .filter(P::ID.is_in(ids.iter().cloned()))
        .all_async(db)
        .await
        .map_err(db_err("plan salespeople"))
}

/// One salesperson's part of a plan. Go's `GetPlanSalesperson`.
pub async fn plan_person(
    db: &AsyncPgDb,
    plan_id: &str,
    who: &str,
) -> Result<Option<tables::VisitPlanSalesperson>, Error> {
    type P = tables::VisitPlanSalesperson;
    P::query()
        .filter(P::PLAN_ID.eq(plan_id.to_owned()))
        .filter(P::SALESPERSON_ID.eq(who.to_owned()))
        .first_async(db)
        .await
        .map_err(db_err("get plan salesperson"))
}

/// Go's `SetVisitPlanRepeat`: how often a plan is made again, on what
/// schedule, and when next; false when the plan is gone.
pub async fn set_plan_repeat(
    db: &AsyncPgDb,
    id: &str,
    seconds: i64,
    schedule: Value,
    next: Option<DateTime<Utc>>,
) -> Result<bool, Error> {
    let n = tables::VisitPlan::query()
        .filter(tables::VisitPlan::ID.eq(id.to_owned()))
        .update_async(
            db,
            vec![
                tables::VisitPlan::REPEAT_SECONDS.set(seconds),
                tables::VisitPlan::SCHEDULE.set(schedule),
                tables::VisitPlan::NEXT_RUN.set(next),
            ],
        )
        .await
        .map_err(db_err("set visit plan repeat"))?;
    Ok(n > 0)
}

/// Go's `VisitPlanCustomersPath` and `VisitPlanSalespeoplePath`.
pub(super) fn plan_files(data: &str, id: &str) -> [PathBuf; 2] {
    let dir = Path::new(data).join("visit_plans");
    [
        dir.join(format!("{id}.customers.csv")),
        dir.join(format!("{id}.salespeople.csv")),
    ]
}

pub(super) fn remove(paths: &[PathBuf], what: &'static str) -> Result<(), Error> {
    for p in paths {
        match std::fs::remove_file(p) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(internal(what, e)),
            _ => {}
        }
    }
    Ok(())
}

/// Go's `DeleteVisitPlan`: the plan, its salespeople (by the foreign
/// key) and its files; false when there is no such plan that isn't
/// running.
pub async fn delete_plan(db: &AsyncPgDb, data: &str, id: &str) -> Result<bool, Error> {
    let n = tables::VisitPlan::query()
        .filter(tables::VisitPlan::ID.eq(id.to_owned()))
        .filter(tables::VisitPlan::STATUS.ne(JOB_RUNNING))
        .delete_async(db)
        .await
        .map_err(db_err("delete visit plan"))?;
    if n == 0 {
        return Ok(false);
    }
    remove(&plan_files(data, id), "remove visit plan files")?;
    Ok(true)
}

/// One model. Go's `Get`.
pub async fn model(db: &AsyncPgDb, id: &str) -> Result<Option<tables::MlModel>, Error> {
    tables::MlModel::query()
        .filter(tables::MlModel::ID.eq(id.to_owned()))
        .first_async(db)
        .await
        .map_err(db_err("get model"))
}

/// A team's models, newest first. Go's `List`.
pub async fn team_models(db: &AsyncPgDb, team: &str) -> Result<Vec<tables::MlModel>, Error> {
    tables::MlModel::query()
        .filter(tables::MlModel::TEAM_ID.eq(Some(team.to_owned())))
        .order_by(tables::MlModel::CREATE_TIME.desc())
        .order_by(tables::MlModel::ID.desc())
        .limit(1000)
        .all_async(db)
        .await
        .map_err(db_err("list models"))
}

/// A dataset's name, when there is one. Go's `GetDataset`.
pub async fn dataset_name(db: &AsyncPgDb, id: &str) -> Result<Option<String>, Error> {
    Ok(tables::Dataset::query()
        .filter(tables::Dataset::ID.eq(id.to_owned()))
        .first_async(db)
        .await
        .map_err(db_err("get dataset"))?
        .map(|d| d.name))
}

/// The names of a team's datasets (the newest 1000), by id. Go's
/// `datasetNames`.
pub async fn dataset_names(db: &AsyncPgDb, team: &str) -> Result<HashMap<String, String>, Error> {
    Ok(tables::Dataset::query()
        .filter(tables::Dataset::TEAM_ID.eq(Some(team.to_owned())))
        .order_by(tables::Dataset::CREATE_TIME.desc())
        .order_by(tables::Dataset::ID.desc())
        .limit(1000)
        .all_async(db)
        .await
        .map_err(db_err("list datasets"))?
        .into_iter()
        .map(|d| (d.id, d.name))
        .collect())
}

/// One solution. Go's `GetSolution`.
pub async fn solution(db: &AsyncPgDb, id: &str) -> Result<Option<tables::Solution>, Error> {
    tables::Solution::query()
        .filter(tables::Solution::ID.eq(id.to_owned()))
        .first_async(db)
        .await
        .map_err(db_err("get solution"))
}

/// One saved connection. Go's `GetConnection`.
pub async fn connection(db: &AsyncPgDb, id: &str) -> Result<Option<tables::Connection>, Error> {
    tables::Connection::query()
        .filter(tables::Connection::ID.eq(id.to_owned()))
        .first_async(db)
        .await
        .map_err(db_err("get connection"))
}

/// One training run. Go's `GetJob`.
pub async fn job(db: &AsyncPgDb, id: &str) -> Result<Option<tables::TrainingJob>, Error> {
    tables::TrainingJob::query()
        .filter(tables::TrainingJob::ID.eq(id.to_owned()))
        .first_async(db)
        .await
        .map_err(db_err("get job"))
}

/// The models whose base is the model: its fine-tunes. Go's `FineTunes`
/// (only whether there are any).
pub async fn has_fine_tunes(db: &AsyncPgDb, id: &str) -> Result<bool, Error> {
    tables::MlModel::query()
        .filter(tables::MlModel::BASE_MODEL_ID.eq(id.to_owned()))
        .filter(tables::MlModel::BASE_MODEL_ID.ne(String::new()))
        .exists_async(db)
        .await
        .map_err(db_err("fine-tunes"))
}

/// One forecast. Go's `GetVisitForecast`.
pub async fn forecast(db: &AsyncPgDb, id: &str) -> Result<Option<tables::VisitForecast>, Error> {
    tables::VisitForecast::query()
        .filter(tables::VisitForecast::ID.eq(id.to_owned()))
        .first_async(db)
        .await
        .map_err(db_err("get visit forecast"))
}

/// A team's forecasts, newest first. Go's `ListVisitForecasts`.
pub async fn forecasts(db: &AsyncPgDb, team: &str) -> Result<Vec<tables::VisitForecast>, Error> {
    tables::VisitForecast::query()
        .filter(tables::VisitForecast::TEAM_ID.eq(Some(team.to_owned())))
        .order_by(tables::VisitForecast::CREATE_TIME.desc())
        .order_by(tables::VisitForecast::ID.desc())
        .limit(1000)
        .all_async(db)
        .await
        .map_err(db_err("list visit forecasts"))
}

/// Go's `forecastUpdate`: false when the forecast is gone.
pub(super) async fn forecast_update(
    db: &AsyncPgDb,
    id: &str,
    set: Vec<stormbreaker::Assign<tables::VisitForecast>>,
) -> Result<bool, Error> {
    let n = tables::VisitForecast::query()
        .filter(tables::VisitForecast::ID.eq(id.to_owned()))
        .update_async(db, set)
        .await
        .map_err(db_err("update visit forecast"))?;
    Ok(n > 0)
}

/// Go's `SetVisitForecastRepeat`: how often a forecast is taught again;
/// 0 stops it.
pub async fn set_forecast_repeat(db: &AsyncPgDb, id: &str, seconds: i64) -> Result<bool, Error> {
    let next = (seconds > 0).then(|| now() + chrono::Duration::seconds(seconds));
    forecast_update(
        db,
        id,
        vec![
            tables::VisitForecast::REPEAT_SECONDS.set(seconds),
            tables::VisitForecast::NEXT_RUN.set(next),
        ],
    )
    .await
}

/// Go's `SetVisitForecastModels`: the models plans use.
pub async fn set_forecast_models(
    db: &AsyncPgDb,
    id: &str,
    chance: &str,
    amount: &str,
) -> Result<bool, Error> {
    forecast_update(
        db,
        id,
        vec![
            tables::VisitForecast::CHANCE_MODEL_ID.set(chance.to_owned()),
            tables::VisitForecast::AMOUNT_MODEL_ID.set(amount.to_owned()),
        ],
    )
    .await
}

/// Go's `SetVisitForecastProof`.
pub async fn set_forecast_proof(db: &AsyncPgDb, id: &str, proof: Value) -> Result<bool, Error> {
    forecast_update(db, id, vec![tables::VisitForecast::PROOF.set(proof)]).await
}

/// Go's `maxLogFiles`.
pub(super) const MAX_LOG_FILES: usize = 3;

/// The files a forecast keeps: Go's `removeVisitForecastFiles` list.
pub(super) fn forecast_files(data: &str, id: &str) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = ["orders", "visits", "promos", "daysoff", "details"]
        .iter()
        .map(|k| forecast_file(data, id, k))
        .collect();
    for i in 0..MAX_LOG_FILES {
        out.push(forecast_file(data, id, &format!("log-{i}")));
    }
    out
}

/// Where a forecast keeps one of its uploads: its orders, visits, promos,
/// daysoff, details, or a history's log-0 to log-2.
pub fn forecast_file(data: &str, id: &str, what: &str) -> PathBuf {
    Path::new(data)
        .join("visit_forecasts")
        .join(format!("{id}.{what}.csv"))
}

/// Go's `DeleteVisitForecast`: the forecast and its files; its runs and
/// models stay. False when there is no such forecast.
pub async fn delete_forecast(db: &AsyncPgDb, data: &str, id: &str) -> Result<bool, Error> {
    let n = tables::VisitForecast::query()
        .filter(tables::VisitForecast::ID.eq(id.to_owned()))
        .delete_async(db)
        .await
        .map_err(db_err("delete visit forecast"))?;
    if n == 0 {
        return Ok(false);
    }
    remove(&forecast_files(data, id), "remove visit forecast files")?;
    Ok(true)
}
