// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Visit plans as they are made: put in the queue, claimed by whoever
//! makes them, and finished. The part of internal/store's visitplans.go
//! that writes them.

use chrono::{DateTime, Duration, Utc};
use kakarot::Error;
use mimir_store as tables;
use mimir_visits::plan::{Made, Summary};
use serde_json::{json, Value};
use stormbreaker::aio::{AsyncCrud, AsyncDatabase, AsyncTransaction};
use stormbreaker::driver::postgres::AsyncPgDb;
use stormbreaker::prelude::*;
use tables::{VisitPlan as Plan, VisitPlanSalesperson as Person};

use super::service::{js, schedule_of};
use super::store::{db_err, now, plan_files, remove, JOB_CANCELLED, JOB_FAILED, JOB_QUEUED};
use super::store::{JOB_RUNNING, JOB_SUCCEEDED};
use super::zone::{self, Found, Zone};
use crate::accounts::store::new_id;
use crate::auth::internal;
use crate::datasets::fixes::write_file_atomic;
use crate::files;

/// How many salespeople are written at once.
const WRITE_AT_ONCE: usize = 500;

/// Go's `NextVisitRun` for a plan made again every `seconds` or on
/// `schedule`: none when it isn't. A zone this host can't tell plans in
/// UTC, as Go does for one it doesn't know.
fn next_run(
    seconds: i64,
    schedule: &Value,
    zone: &str,
    after: DateTime<Utc>,
) -> Option<DateTime<Utc>> {
    if seconds <= 0 {
        return None;
    }
    Some(match schedule_of(schedule) {
        None => after + Duration::seconds(seconds),
        Some(sc) => {
            let zone = match zone::find(zone) {
                Found::Zone(z) => z,
                _ => Zone::utc(),
            };
            zone.next(sc.at_minute, &sc.weekdays, after)
        }
    })
}

/// A plan with nothing in it yet, waiting to be made.
pub fn blank() -> Plan {
    Plan {
        id: String::new(),
        create_time: now(),
        name: String::new(),
        team_id: None,
        model_id: String::new(),
        dataset_id: String::new(),
        driver: String::new(),
        dsn: String::new(),
        customers_query: String::new(),
        salespeople_query: String::new(),
        settings: json!({}),
        status: JOB_QUEUED,
        error: String::new(),
        stage: String::new(),
        done: 0,
        total: 0,
        start_date: String::new(),
        end_date: String::new(),
        customers: 0,
        left_out: 0,
        unassigned: 0,
        unplaced: 0,
        failed: 0,
        salespeople: 0,
        visits: 0,
        km: 0.0,
        covered: 0.0,
        need_look: 0,
        warnings: Vec::new(),
        areas: json!([]),
        created_by: String::new(),
        start_time: None,
        end_time: None,
        repeat_seconds: 0,
        schedule: json!({}),
        next_run: None,
        runs: 0,
        connection_id: String::new(),
        days_off: json!([]),
        work_days: 0,
    }
}

/// Go's `CreateVisitPlan`: the plan in the queue, with the customers and
/// salespeople it was given kept as files for its first run. `plan.id` is
/// set, and `plan.dsn` sealed for it, by the caller.
pub async fn create(
    db: &AsyncPgDb,
    data: &str,
    mut plan: Plan,
    customers: Vec<u8>,
    salespeople: Option<Vec<u8>>,
) -> Result<Plan, Error> {
    let paths = plan_files(data, &plan.id);
    let [customers_path, salespeople_path] = paths.clone();
    let written = files::aside(move || {
        super::forecast_store::folder(&customers_path)?;
        write_file_atomic(&customers_path, &customers)?;
        match salespeople {
            Some(b) => write_file_atomic(&salespeople_path, &b),
            None => Ok(()),
        }
    })
    .await;
    if let Err(e) = written {
        let _ = remove(&paths, "remove visit plan files");
        return Err(internal("write visit plan rows", e));
    }
    plan.create_time = now();
    plan.status = JOB_QUEUED;
    plan.next_run = next_run(
        plan.repeat_seconds,
        &plan.schedule,
        &js(&plan.settings, "time_zone"),
        plan.create_time,
    );
    if let Err(e) = plan.insert_async(db).await {
        let _ = remove(&paths, "remove visit plan files");
        return Err(internal("insert visit plan", e));
    }
    Ok(plan)
}

/// Takes the oldest plan in the queue that isn't one of `skip` and marks
/// it being made; none when there is none. Go's `ClaimVisitPlan`.
pub async fn claim(db: &AsyncPgDb, skip: &[String]) -> Result<Option<Plan>, Error> {
    let tx = db.begin().await.map_err(db_err("claim visit plan"))?;
    let done = claim_in(&tx, skip).await;
    match done {
        Ok(Some(plan)) => {
            tx.commit().await.map_err(db_err("claim visit plan"))?;
            Ok(Some(plan))
        }
        other => {
            let _ = tx.rollback().await;
            other
        }
    }
}

async fn claim_in<E>(tx: &E, skip: &[String]) -> Result<Option<Plan>, Error>
where
    E: stormbreaker::aio::AsyncExecutor
        + stormbreaker::shard::Reaches<stormbreaker::shard::Unsharded>
        + ?Sized,
{
    let mut q = Plan::query().filter(Plan::STATUS.eq(JOB_QUEUED));
    if !skip.is_empty() {
        q = q.filter(Plan::ID.not_in(skip.iter().cloned()));
    }
    let next = q
        .order_by(Plan::CREATE_TIME.asc())
        .order_by(Plan::ID.asc())
        .for_update()
        .skip_locked()
        .first_async(tx)
        .await
        .map_err(db_err("claim visit plan"))?;
    let Some(mut plan) = next else {
        return Ok(None);
    };
    plan.status = JOB_RUNNING;
    plan.start_time = Some(now());
    plan.end_time = None;
    plan.error = String::new();
    plan.stage = String::new();
    (plan.done, plan.total) = (0, 0);
    Plan::query()
        .filter(Plan::ID.eq(plan.id.clone()))
        .update_async(
            tx,
            vec![
                Plan::STATUS.set(plan.status),
                Plan::START_TIME.set(plan.start_time),
                Plan::END_TIME.set(None),
                Plan::ERROR.set(String::new()),
                Plan::STAGE.set(String::new()),
                Plan::DONE.set(0),
                Plan::TOTAL.set(0),
            ],
        )
        .await
        .map_err(db_err("claim visit plan"))?;
    Ok(Some(plan))
}

/// Writes down what a plan being made is at and how far it is. Go's
/// `VisitPlanProgress`.
pub async fn progress(
    db: &AsyncPgDb,
    id: &str,
    stage: &str,
    done: i64,
    total: i64,
) -> Result<(), Error> {
    Plan::query()
        .filter(Plan::ID.eq(id.to_owned()))
        .update_async(
            db,
            vec![
                Plan::STAGE.set(stage.to_owned()),
                Plan::DONE.set(done),
                Plan::TOTAL.set(total),
            ],
        )
        .await
        .map_err(db_err("visit plan progress"))?;
    Ok(())
}

/// Whether a plan is still being made: it may have been cancelled here or
/// by another server.
pub async fn still_wanted(db: &AsyncPgDb, id: &str) -> Result<bool, Error> {
    Plan::query()
        .filter(Plan::ID.eq(id.to_owned()))
        .filter(Plan::STATUS.eq(JOB_RUNNING))
        .exists_async(db)
        .await
        .map_err(db_err("visit plan status"))
}

/// Ends a plan being made: with what it came to, in place of its last
/// run's, or failed with why; and says when it is made next. A plan
/// cancelled meanwhile stays cancelled, and there is none to give back.
/// Go's `FinishVisitPlan`.
pub async fn finish(
    db: &AsyncPgDb,
    id: &str,
    made: Result<(Summary, Vec<Made>), String>,
) -> Result<Option<Plan>, Error> {
    let tx = db.begin().await.map_err(db_err("finish visit plan"))?;
    match finish_in(&tx, id, made).await {
        Ok(Some(plan)) => {
            tx.commit().await.map_err(db_err("finish visit plan"))?;
            Ok(Some(plan))
        }
        other => {
            let _ = tx.rollback().await;
            other
        }
    }
}

async fn finish_in<E>(
    tx: &E,
    id: &str,
    made: Result<(Summary, Vec<Made>), String>,
) -> Result<Option<Plan>, Error>
where
    E: stormbreaker::aio::AsyncExecutor
        + stormbreaker::shard::Reaches<stormbreaker::shard::Unsharded>
        + ?Sized,
{
    let found = Plan::query()
        .filter(Plan::ID.eq(id.to_owned()))
        .filter(Plan::STATUS.eq(JOB_RUNNING))
        .for_update()
        .first_async(tx)
        .await
        .map_err(db_err("finish visit plan"))?;
    let Some(mut plan) = found else {
        return Ok(None);
    };
    let ended = now();
    plan.end_time = Some(ended);
    plan.stage = String::new();
    match made {
        Err(why) => {
            plan.status = JOB_FAILED;
            plan.error = why;
        }
        Ok((summary, people)) => {
            replace_people(tx, id, people, ended).await?;
            plan.status = JOB_SUCCEEDED;
            plan.error = String::new();
            plan.runs += 1;
            sum_up(&mut plan, summary);
        }
    }
    if plan.repeat_seconds > 0 {
        let zone = js(&plan.settings, "time_zone");
        plan.next_run = next_run(plan.repeat_seconds, &plan.schedule, &zone, ended);
    }
    plan.update_async(tx)
        .await
        .map_err(db_err("finish visit plan"))?;
    Ok(Some(plan))
}

/// Puts what a plan came to on its row.
pub fn sum_up(plan: &mut Plan, s: Summary) {
    plan.areas = s.areas_json();
    plan.days_off = s.days_off_json();
    plan.start_date = s.start_date;
    plan.end_date = s.end_date;
    plan.customers = s.customers;
    plan.left_out = s.left_out;
    plan.unassigned = s.unassigned;
    plan.unplaced = s.unplaced;
    plan.failed = s.failed;
    plan.salespeople = s.salespeople;
    plan.visits = s.visits;
    plan.km = s.km;
    plan.covered = s.covered;
    plan.need_look = s.need_look;
    plan.warnings = s.warnings;
    plan.work_days = s.work_days;
}

/// One salesperson's part of a plan as a row of it.
pub fn person_row(plan_id: &str, m: Made, at: DateTime<Utc>) -> Person {
    Person {
        id: new_id(),
        create_time: at,
        plan_id: plan_id.to_owned(),
        search_text: format!("{} {} {}", m.id, m.name, m.area).to_lowercase(),
        days_off: m.off_json(),
        salesperson_id: m.id,
        name: m.name,
        area: m.area,
        customers: m.customers,
        visits: m.visits,
        km: m.km,
        covered: m.covered,
        likely_left: m.likely_left,
        problem: m.problem,
        need_look: m.need_look,
        detail: m.detail,
        work_days: m.work_days,
    }
}

async fn replace_people<E>(
    tx: &E,
    plan_id: &str,
    people: Vec<Made>,
    at: DateTime<Utc>,
) -> Result<(), Error>
where
    E: stormbreaker::aio::AsyncExecutor
        + stormbreaker::shard::Reaches<stormbreaker::shard::Unsharded>
        + ?Sized,
{
    Person::query()
        .filter(Person::PLAN_ID.eq(plan_id.to_owned()))
        .delete_async(tx)
        .await
        .map_err(db_err("finish visit plan"))?;
    let mut people = people.into_iter();
    loop {
        let mut rows: Vec<Person> = people
            .by_ref()
            .take(WRITE_AT_ONCE)
            .map(|m| person_row(plan_id, m, at))
            .collect();
        if rows.is_empty() {
            return Ok(());
        }
        Person::insert_many_async(&mut rows, tx)
            .await
            .map_err(db_err("finish visit plan"))?;
    }
}

/// Stops a plan that waits or is being made, and says whether it did.
/// Go's `CancelVisitPlan`.
pub async fn cancel(db: &AsyncPgDb, id: &str) -> Result<bool, Error> {
    let n = Plan::query()
        .filter(Plan::ID.eq(id.to_owned()))
        .filter(Plan::STATUS.is_in([JOB_QUEUED, JOB_RUNNING]))
        .update_async(
            db,
            vec![
                Plan::STATUS.set(JOB_CANCELLED),
                Plan::END_TIME.set(Some(now())),
                Plan::STAGE.set(String::new()),
            ],
        )
        .await
        .map_err(db_err("cancel visit plan"))?;
    Ok(n > 0)
}

/// Queues a plan that doesn't wait and isn't being made, and says whether
/// it did. Go's `RequeueVisitPlan`.
pub async fn requeue(db: &AsyncPgDb, id: &str) -> Result<bool, Error> {
    let n = Plan::query()
        .filter(Plan::ID.eq(id.to_owned()))
        .filter(Plan::STATUS.ge(JOB_SUCCEEDED))
        .update_async(
            db,
            vec![
                Plan::STATUS.set(JOB_QUEUED),
                Plan::ERROR.set(String::new()),
                Plan::END_TIME.set(None),
            ],
        )
        .await
        .map_err(db_err("requeue visit plan"))?;
    Ok(n > 0)
}

/// Queues the repeating plans due at `at`. Go's `QueueDueVisitPlans`.
pub async fn queue_due(db: &AsyncPgDb, at: DateTime<Utc>) -> Result<u64, Error> {
    Plan::query()
        .filter(Plan::REPEAT_SECONDS.gt(0))
        .filter(Plan::NEXT_RUN.is_not_null())
        .filter(Plan::NEXT_RUN.le(Some(at)))
        .filter(Plan::STATUS.ge(JOB_SUCCEEDED))
        .update_async(
            db,
            vec![
                Plan::STATUS.set(JOB_QUEUED),
                Plan::ERROR.set(String::new()),
                Plan::END_TIME.set(None),
                Plan::NEXT_RUN.set(None),
            ],
        )
        .await
        .map_err(db_err("queue due visit plans"))
}

/// Queues again the plans a server that stopped left half made. Go's
/// `ResetRunningVisitPlans`: for the start, before any plan is claimed.
pub async fn reset_running(db: &AsyncPgDb) -> Result<u64, Error> {
    Plan::query()
        .filter(Plan::STATUS.eq(JOB_RUNNING))
        .update_async(db, vec![Plan::STATUS.set(JOB_QUEUED)])
        .await
        .map_err(db_err("reset running visit plans"))
}
