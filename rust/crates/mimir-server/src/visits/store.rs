// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Visit plans and order forecasts in the database and the data folder,
//! through stormbreaker.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use chrono::{DateTime, DurationRound, Utc};
use kakarot::Error;
use mimir_store as tables;
use serde_json::Value;
use stormbreaker::driver::postgres::AsyncPgDb;
use stormbreaker::prelude::*;

use crate::auth::internal;
use crate::light::light;
use crate::models::store::Named;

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

/// One plan.
pub async fn plan(db: &AsyncPgDb, id: &str) -> Result<Option<tables::VisitPlan>, Error> {
    tables::VisitPlan::query()
        .filter(tables::VisitPlan::ID.eq(id.to_owned()))
        .first_async(db)
        .await
        .map_err(db_err("get visit plan"))
}

/// A team's plans, newest first.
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

light! {
    /// A salesperson as the list of a plan's reads them. Every word about
    /// each of their visits, up to a megabyte once read, is for their own
    /// page.
    struct ListedPerson of VisitPlanSalesperson in "visit_plan_salespersons" {
        create_time: DateTime<Utc>,
        plan_id: String,
        salesperson_id: String,
        name: String,
        area: String,
        search_text: String,
        customers: i64,
        visits: i64,
        km: f64,
        covered: f64,
        likely_left: i64,
        problem: String,
        need_look: bool,
        work_days: i64,
        days_off: Value,
    } without {
        detail: Value::Null,
    }
}

/// Picks a plan's salespeople to list.
pub struct PeopleQuery<'a> {
    pub area: &'a str,
    pub search: &'a str,
    pub need_look: bool,
    pub order: &'a str,
    pub limit: i64,
    pub offset: i64,
}

/// One page of a plan's salespeople, without their details, and how many
/// match in all.
pub async fn plan_people(
    db: &AsyncPgDb,
    plan_id: &str,
    q: &PeopleQuery<'_>,
) -> Result<(Vec<tables::VisitPlanSalesperson>, i64), Error> {
    type P = ListedPerson;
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
    Ok((rows.into_iter().map(Into::into).collect(), total))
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

/// One salesperson's part of a plan.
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

/// The most ids one statement takes. Each number of them is a statement of
/// its own, whose text the process keeps.
pub(super) const IDS_AT_ONCE: usize = 100;

/// Of the plans with these ids, [`IDS_AT_ONCE`] at most, those that have the
/// salesperson.
pub(super) async fn plans_with(
    db: &AsyncPgDb,
    who: &str,
    plans: impl IntoIterator<Item = String>,
) -> Result<HashSet<String>, Error> {
    type P = tables::VisitPlanSalesperson;
    let found = P::query()
        .filter(P::PLAN_ID.is_in(plans))
        .filter(P::SALESPERSON_ID.eq(who.to_owned()))
        .pluck_async(db, P::PLAN_ID)
        .await
        .map_err(db_err("the plans of a salesperson"))?;
    Ok(found.into_iter().collect())
}

/// How often a plan is made again, on what schedule, and when next; false when
/// the plan is gone.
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

pub(super) fn plan_files(data: &str, id: &str) -> [PathBuf; 2] {
    let dir = Path::new(data).join("visit_plans");
    [
        dir.join(format!("{id}.customers.csv")),
        dir.join(format!("{id}.salespeople.csv")),
    ]
}

/// Where it is counted how often the server went down with a plan.
pub(super) fn plan_tries(data: &str, id: &str) -> PathBuf {
    let dir = Path::new(data).join("visit_plans");
    dir.join(format!("{id}.tries"))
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

/// The plan, its salespeople (by the foreign key) and its files; false when
/// there is no such plan that isn't running.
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
    remove(&[plan_tries(data, id)], "remove visit plan files")?;
    Ok(true)
}

/// One model.
pub async fn model(db: &AsyncPgDb, id: &str) -> Result<Option<tables::MlModel>, Error> {
    tables::MlModel::query()
        .filter(tables::MlModel::ID.eq(id.to_owned()))
        .first_async(db)
        .await
        .map_err(db_err("get model"))
}

/// What one model is called and whose it is, when there is one.
pub async fn named_model(db: &AsyncPgDb, id: &str) -> Result<Option<Named>, Error> {
    Named::query()
        .filter(Named::ID.eq(id.to_owned()))
        .first_async(db)
        .await
        .map_err(db_err("model name"))
}

/// A dataset's name, when there is one.
pub async fn dataset_name(db: &AsyncPgDb, id: &str) -> Result<Option<String>, Error> {
    crate::datasets::store::name(db, id).await
}

/// The names of a team's datasets (the newest 1000), by id.
pub async fn dataset_names(db: &AsyncPgDb, team: &str) -> Result<HashMap<String, String>, Error> {
    crate::datasets::store::names(db, team).await
}

/// A row's connection string as it is sealed, and what the row is called.
pub(super) type Sealed = (String, String);

/// The sealed connection string and the name of a solution, when there is one.
pub(super) async fn solution_name(db: &AsyncPgDb, id: &str) -> Result<Option<Sealed>, Error> {
    let found = tables::Solution::query()
        .filter(tables::Solution::ID.eq(id.to_owned()))
        .project_async(db, (tables::Solution::DSN, tables::Solution::NAME))
        .await
        .map_err(db_err("solution name"))?;
    Ok(found.into_iter().next())
}

/// The sealed connection string and the name of a forecast, when there is one.
pub(super) async fn forecast_name(db: &AsyncPgDb, id: &str) -> Result<Option<Sealed>, Error> {
    type F = tables::VisitForecast;
    let found = F::query()
        .filter(F::ID.eq(id.to_owned()))
        .project_async(db, (F::DSN, F::NAME))
        .await
        .map_err(db_err("visit forecast name"))?;
    Ok(found.into_iter().next())
}

/// What the saved connections with these ids are called, by id.
pub(super) async fn connection_names(
    db: &AsyncPgDb,
    ids: &[String],
) -> Result<HashMap<String, String>, Error> {
    type C = tables::Connection;
    let mut names = HashMap::with_capacity(ids.len());
    for some in ids.chunks(IDS_AT_ONCE) {
        let found = C::query()
            .filter(C::ID.is_in(some.iter().cloned()))
            .project_async(db, (C::ID, C::NAME))
            .await
            .map_err(db_err("connection names"))?;
        names.extend(found);
    }
    Ok(names)
}

/// A training run: its id, how it goes, the model it made and when it ended.
pub(super) type RunRow = (String, i32, String, Option<DateTime<Utc>>);

/// The training runs with these ids, in no order.
pub(super) async fn runs(db: &AsyncPgDb, ids: &[String]) -> Result<Vec<RunRow>, Error> {
    type J = tables::TrainingJob;
    let mut runs = Vec::with_capacity(ids.len());
    for some in ids.chunks(IDS_AT_ONCE) {
        let found = J::query()
            .filter(J::ID.is_in(some.iter().cloned()))
            .project_async(db, (J::ID, J::STATUS, J::MODEL_ID, J::END_TIME))
            .await
            .map_err(db_err("get jobs"))?;
        runs.extend(found);
    }
    Ok(runs)
}

/// The reports of the training runs with these few ids, each with its run's
/// id.
pub(super) async fn reports(
    db: &AsyncPgDb,
    ids: Vec<String>,
) -> Result<Vec<(String, Value)>, Error> {
    type J = tables::TrainingJob;
    J::query()
        .filter(J::ID.is_in(ids))
        .project_async(db, (J::ID, J::REPORT))
        .await
        .map_err(db_err("get the reports of jobs"))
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

/// One forecast.
pub async fn forecast(db: &AsyncPgDb, id: &str) -> Result<Option<tables::VisitForecast>, Error> {
    tables::VisitForecast::query()
        .filter(tables::VisitForecast::ID.eq(id.to_owned()))
        .first_async(db)
        .await
        .map_err(db_err("get visit forecast"))
}

light! {
    /// A forecast as the list of them reads it. What its models proved to
    /// know is for its own page.
    struct ListedForecast of VisitForecast in "visit_forecasts" {
        create_time: DateTime<Utc>,
        name: String,
        team_id: Option<String>,
        driver: String,
        dsn: String,
        orders_query: String,
        visits_query: String,
        findings: Value,
        chance_job_id: String,
        amount_job_id: String,
        chance_model_id: String,
        amount_model_id: String,
        error: String,
        created_by: String,
        taught_at: Option<DateTime<Utc>>,
        teaches: i64,
        repeat_seconds: i64,
        next_run: Option<DateTime<Utc>>,
        history_months: i64,
        connection_id: String,
        promos_query: String,
        days_off_query: String,
        question: String,
        recent_days: i64,
        longer_days: i64,
        average_days: i64,
        ahead_days: i64,
        spec: Value,
    } without {
        proof: Value::Null,
    }
}

/// A team's forecasts, newest first, without their proofs.
pub async fn forecasts(db: &AsyncPgDb, team: &str) -> Result<Vec<tables::VisitForecast>, Error> {
    type F = ListedForecast;
    let all = F::query()
        .filter(F::TEAM_ID.eq(Some(team.to_owned())))
        .order_by(F::CREATE_TIME.desc())
        .order_by(F::ID.desc())
        .limit(1000)
        .all_async(db)
        .await
        .map_err(db_err("list visit forecasts"))?;
    Ok(all.into_iter().map(Into::into).collect())
}

/// The name and the question of the newest of a team's forecasts that has the
/// model in use.
pub(super) async fn forecast_using(
    db: &AsyncPgDb,
    team: &str,
    model: &str,
) -> Result<Option<(String, String)>, Error> {
    type F = tables::VisitForecast;
    let chance = F::CHANCE_MODEL_ID.eq(model.to_owned());
    let amount = F::AMOUNT_MODEL_ID.eq(model.to_owned());
    let found = F::query()
        .filter(F::TEAM_ID.eq(Some(team.to_owned())))
        .filter(chance.or(amount))
        .order_by(F::CREATE_TIME.desc())
        .order_by(F::ID.desc())
        .limit(1)
        .project_async(db, (F::NAME, F::QUESTION))
        .await
        .map_err(db_err("the forecast of a model"))?;
    Ok(found.into_iter().next())
}

/// What a forecast's models proved to know, when there is the forecast.
pub(super) async fn forecast_proof(db: &AsyncPgDb, id: &str) -> Result<Option<Value>, Error> {
    let found = tables::VisitForecast::query()
        .filter(tables::VisitForecast::ID.eq(id.to_owned()))
        .pluck_async(db, tables::VisitForecast::PROOF)
        .await
        .map_err(db_err("visit forecast proof"))?;
    Ok(found.into_iter().next())
}

/// False when the forecast is gone.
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

/// How often a forecast is taught again; 0 stops it.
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

/// The models plans use.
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

pub async fn set_forecast_proof(db: &AsyncPgDb, id: &str, proof: Value) -> Result<bool, Error> {
    forecast_update(db, id, vec![tables::VisitForecast::PROOF.set(proof)]).await
}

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

/// The forecast and its files; its runs and models stay. False when there is
/// no such forecast.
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
