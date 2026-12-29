// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The loop that makes plans: Go's `RunVisitPlans`. It queues the plans
//! that repeat when they are due, teaches the forecasts that keep
//! learning, and makes the plans in the queue one at a time, each planning
//! several salespeople at once.

use std::pin::pin;
use std::time::Duration;

use chrono::Utc;
use kakarot::Error;
use kinetio::future::{select, Either};
use kinetio::JoinSet;
use mimir_store as tables;
use mimir_visits::plan::{
    read_salespeople, Outcome, Person, Settings, FROM_FORECAST, FROM_QUERY, FROM_UPLOAD,
    MAX_CUSTOMERS, MAX_SALESPEOPLE,
};

use super::making::{told, Halt, Making, Progress, Ready};
use super::partners::Fallback;
use super::reading::{all_utf8, write_csv, Fetch, NOT_UTF8};
use super::records::capital;
use super::service::Visits;
use super::{forecast, plan_store, store};
use crate::app::{Core, Shared};
use crate::background::runs::BROKE;
use crate::background::{caught, Every, Queue, Stop};
use crate::files;
use crate::models::event::{emit_in, Json};
use crate::settings::daysoff::{DayOff, MAX_DAYS_OFF};
use crate::solutions;

/// Who the audit log says did what no one asked for.
pub(super) const SERVER: &str = "server";

/// How many plans are made at a time: Go's `VisitPlansAtOnce`.
const AT_ONCE: usize = 1;

/// How often the queue is looked at without being kicked, as Go's main
/// asks for.
const LOOK: Duration = Duration::from_secs(30);

/// How long after the database couldn't be reached it is tried again.
const AGAIN: Duration = Duration::from_secs(5);

fn log(what: &str, id: &str, why: &str) {
    eprintln!("mimir-server-rs: {what} {id}: {why}");
}

/// The loop as the server starts it, on a thread of its own. A plan a
/// stopped server left half made goes back in the queue first.
pub async fn serve(shared: Shared, stop: Stop) {
    let visits = Core::new(&shared).visits();
    let mut again = Every::new(AGAIN);
    loop {
        let back = async { plan_store::reset_running(&visits.db().await?).await };
        match stop.or(back).await {
            Some(Ok(_)) => return visits.run_visit_plans(shared.plans, stop, LOOK).await,
            Some(Err(e)) => log("visit plans", "", &e.message),
            None => return,
        }
        if !again.beat(&stop).await {
            return;
        }
    }
}

impl Visits {
    /// Makes the plans in the queue until it is time to stop, looking at it
    /// every `every` and on each kick of `queue`: Go's `RunVisitPlans`. A
    /// plan cut short goes back in the queue at the next start
    /// ([`plan_store::reset_running`]).
    pub async fn run_visit_plans(self, queue: Queue, stop: Stop, every: Duration) {
        // Models from a history taught before each kept one dataset get
        // theirs.
        if stop.or(self.group_history_datasets()).await.is_none() {
            return;
        }
        let mut every = Every::new(every);
        let mut going: JoinSet<()> = JoinSet::new();
        loop {
            let looked = self.look_at_plans(&queue, &stop, &mut going);
            if let Some(Err(e)) = stop.or(looked).await {
                log("visit plans", "", &e.message);
            }
            let look = queue.wait(&mut every, &stop);
            if going.is_empty() {
                if !look.await {
                    return;
                }
                continue;
            }
            // One that ends makes room for the next.
            let ended = going.join_next();
            if let Either::Left(false) = select(pin!(look), pin!(ended)).await {
                break;
            }
        }
        going.join_all().await;
    }

    /// Queues the plans that are due, teaches the forecasts that are, and
    /// starts waiting plans while there is room.
    async fn look_at_plans(
        &self,
        queue: &Queue,
        stop: &Stop,
        going: &mut JoinSet<()>,
    ) -> Result<(), Error> {
        let db = self.db().await?;
        if let Err(e) = plan_store::queue_due(&db, Utc::now()).await {
            log("visit plan: queue due", "", &e.message);
        }
        self.teach_due_forecasts(&db).await;
        while going.len() < AT_ONCE && !stop.stopped() {
            let Some(plan) = plan_store::claim(&db, &queue.ids()).await? else {
                break;
            };
            let (visits, queue, stop) = (self.clone(), queue.clone(), stop.clone());
            going.spawn(async move { visits.run_one(&queue, &stop, plan).await });
            // Listed as going before the next is claimed.
            kinetio::yield_now().await;
        }
        Ok(())
    }

    /// Makes one claimed plan and writes down how it went: Go's
    /// `runVisitPlan`.
    async fn run_one(&self, queue: &Queue, stop: &Stop, plan: tables::VisitPlan) {
        let what = format!("visit plan {}", plan.id);
        let work = caught(&what, self.make_claimed(&plan));
        let made = match queue.work(&plan.id, stop, work).await {
            // Cancelled, or the server is stopping: queued again at the
            // next start.
            None | Some(Some(Err(Halt::Stopped))) => return,
            Some(None) => Err(BROKE.to_owned()),
            Some(Some(Ok(out))) => Ok(out),
            Some(Some(Err(Halt::Failed(why)))) => Err(why),
            Some(Some(Err(Halt::Broke(e)))) => {
                log("visit plan", &plan.id, &e.message);
                Err(told(&e).unwrap_or_else(|| "Something went wrong making the plan.".to_owned()))
            }
        };
        self.end_plan(&plan, made).await;
    }

    /// Go's `runVisitPlan` up to its end: the claimed plan made.
    async fn make_claimed(&self, plan: &tables::VisitPlan) -> Result<Outcome, Halt> {
        let to = Fallback::None;
        let settings = Settings::from_json(&plan.settings);
        let (customers, salespeople) = self.plan_rows(plan, &settings).await?;
        let mut job = Making {
            customers,
            salespeople,
            ..Making::default()
        };
        let db = self.db().await?;
        if !settings.solution_id.is_empty() {
            let sol = solutions::store::get(&db, self.secrets.as_ref(), &settings.solution_id)
                .await
                .ok()
                .flatten()
                .filter(|s| s.row.team_id == plan.team_id);
            job.solution =
                Some(sol.ok_or_else(|| {
                    "The solution that ranks the customers was deleted.".to_owned()
                })?);
        }
        if !plan.model_id.is_empty() {
            let m = store::model(&db, &plan.model_id).await.ok().flatten();
            job.model = Some(m.ok_or_else(|| "The model was deleted.".to_owned())?);
        }
        if !settings.forecast_id.is_empty() {
            let fc = store::forecast(&db, &settings.forecast_id)
                .await
                .map_err(|e| {
                    log("visit plan: forecast", &plan.id, &e.message);
                    "Something went wrong reading the visit forecast.".to_owned()
                })?
                .ok_or_else(|| "The visit forecast was deleted.".to_owned())?;
            job.forecast = Some(self.ready(to, &db, fc).await??);
        }
        drop(db);
        job.days_off = self
            .plan_days_off(plan, &settings, job.forecast.as_ref())
            .await?;
        job.settings = settings;
        self.make_plan(to, job, &Progress::of(self, &plan.id)).await
    }

    /// The plan's connection string, opened.
    fn plan_dsn(&self, plan: &tables::VisitPlan) -> Result<String, Error> {
        let context = format!("visit_plans.dsn:{}", plan.id);
        match &self.secrets {
            Some(b) => b
                .open(&plan.dsn, &context)
                .map_err(|e| crate::auth::internal("open connection string", format!("{e:?}"))),
            None => Ok(plan.dsn.clone()),
        }
    }

    /// The rows of one of a plan's queries as a CSV, or why it gave none.
    async fn plan_query(
        &self,
        plan: &tables::VisitPlan,
        what: &str,
        query: &str,
        most: usize,
    ) -> Result<Vec<u8>, Halt> {
        let dsn = self.plan_dsn(plan)?;
        match self
            .run_query(Fallback::None, &plan.driver, &dsn, query, most)
            .await?
        {
            Fetch::Rows((columns, rows)) => {
                Ok(files::aside(move || write_csv(&columns, &rows)).await)
            }
            Fetch::Failed(why) => Err(Halt::Failed(format!(
                "The {what} query didn't give rows: {why}"
            ))),
        }
    }

    /// Go's `planRows`: a plan's customers and salespeople, kept from an
    /// upload or from when it was made, or fetched again.
    async fn plan_rows(
        &self,
        plan: &tables::VisitPlan,
        settings: &Settings,
    ) -> Result<(Vec<u8>, Vec<Person>), Halt> {
        let [customers_file, people_file] = store::plan_files(&self.data, &plan.id);
        let upload = plan.customers_query.is_empty() && plan.dataset_id.is_empty();
        let customers = if let Ok(b) = files::read(&customers_file).await {
            if !upload {
                // Fetched once, for the first run.
                let _ = std::fs::remove_file(&customers_file);
            }
            b
        } else if upload {
            return Err(Halt::Failed(
                "The uploaded customers are gone. Make a new plan with the file.".into(),
            ));
        } else if !plan.dataset_id.is_empty() {
            files::dataset(&self.data, &plan.dataset_id)
                .await
                .map_err(|_| "The dataset the customers came from was deleted.".to_owned())?
        } else {
            self.plan_query(plan, "customers", &plan.customers_query, MAX_CUSTOMERS + 1)
                .await?
        };
        if !all_utf8([&customers[..]]) {
            return Err(Halt::Failed(NOT_UTF8.into()));
        }
        if !settings.salespeople.is_empty() {
            return Ok((customers, settings.salespeople.clone()));
        }
        let table = if let Ok(b) = files::read(&people_file).await {
            if !settings.salespeople_upload {
                let _ = std::fs::remove_file(&people_file);
            }
            b
        } else if settings.salespeople_upload || plan.salespeople_query.is_empty() {
            return Err(Halt::Failed(
                "The uploaded salespeople are gone. Make a new plan with the file.".into(),
            ));
        } else {
            self.plan_query(
                plan,
                "salespeople",
                &plan.salespeople_query,
                MAX_SALESPEOPLE + 1,
            )
            .await?
        };
        if !all_utf8([&table[..]]) {
            return Err(Halt::Failed(NOT_UTF8.into()));
        }
        let people = files::work(table.len(), move || read_salespeople(&table)).await?;
        Ok((customers, people))
    }

    /// Go's `planDaysOff`: a plan's dates off for a run.
    async fn plan_days_off(
        &self,
        plan: &tables::VisitPlan,
        settings: &Settings,
        ranked_by: Option<&Ready>,
    ) -> Result<Vec<DayOff>, Halt> {
        match settings.days_off_from.as_str() {
            FROM_FORECAST => match ranked_by {
                Some(f) => Ok(f.history.days_off.clone().unwrap_or_default()),
                None => Err(Halt::Failed(
                    "The plan takes its days off from a sales forecast it no longer has.".into(),
                )),
            },
            FROM_QUERY => {
                let b = self
                    .plan_query(plan, "days off", &settings.days_off_query, MAX_DAYS_OFF)
                    .await?;
                forecast::read_days_off(&b).map_err(|e| Halt::Failed(capital(&e) + "."))
            }
            FROM_UPLOAD => Ok(settings.days_off.clone()),
            // A plan with no days off of its own takes the company's.
            _ => Ok(self.company_days_off(Fallback::None).await?),
        }
    }

    /// Writes down how a plan went and tells who listens: the end of Go's
    /// `runVisitPlan`. One cancelled meanwhile stays cancelled.
    async fn end_plan(&self, plan: &tables::VisitPlan, made: Result<Outcome, String>) {
        let failure = made.as_ref().err().cloned();
        let made = made.map(|o| (o.summary, o.people));
        let ended = async {
            let db = self.db().await?;
            Ok::<_, Error>((plan_store::finish(&db, &plan.id, made).await?, db))
        };
        let (plan, db) = match ended.await {
            Ok((Some(done), db)) => (done, db),
            Ok((None, _)) => return,
            Err(e) => return log("visit plan: finish", &plan.id, &e.message),
        };
        let team = plan.team_id.as_deref().unwrap_or("");
        let (what, detail) = match &failure {
            None => (
                "visit_plan.finished",
                format!(
                    "{} visits for {} salespeople",
                    plan.visits, plan.salespeople
                ),
            ),
            Some(why) => ("visit_plan.failed", why.clone()),
        };
        self.record
            .audit_in(team, SERVER, what, &plan.name, &detail)
            .await;
        emit_in(&db, team, what, plan_event(&plan)).await;
        if let Some(why) = failure {
            log("visit plan failed", &plan.id, &why);
            self.alert(&format!("Visit plan failed: {}", plan.name), &why)
                .await;
        }
    }

    /// Tells the admins something, where this server is on its own.
    pub(super) async fn alert(&self, subject: &str, text: &str) {
        if let Some(partners) = &self.partners {
            partners.notifier.notify(subject, text).await;
        }
    }
}

/// Go's `visitPlanEvent`: the data of a `visit_plan.*` event.
fn plan_event(plan: &tables::VisitPlan) -> Vec<(&'static str, Json)> {
    let status = if plan.status == store::JOB_SUCCEEDED {
        "succeeded"
    } else {
        "failed"
    };
    vec![
        ("id", Json::str(&plan.id)),
        ("name", Json::str(&plan.name)),
        ("model_id", Json::str(&plan.model_id)),
        ("status", Json::str(status)),
        ("error", Json::str(&plan.error)),
        ("start_date", Json::str(&plan.start_date)),
        ("end_date", Json::str(&plan.end_date)),
        ("salespeople", Json::Int(plan.salespeople)),
        ("visits", Json::Int(plan.visits)),
        ("covered", Json::Float(plan.covered)),
        ("need_look", Json::Int(plan.need_look)),
    ]
}
