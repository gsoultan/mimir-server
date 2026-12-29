// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The loop that makes plans: Go's `RunVisitPlans`. It queues the plans
//! that repeat when they are due, teaches the forecasts that keep
//! learning, and makes the plans in the queue one at a time, each planning
//! several salespeople at once.
//!
//! The Go server still runs its own, and two would do the work twice, so
//! nothing starts it here yet: [`Visits::run_visit_plans`] is for the
//! switch, on one core, with a [`Planner`] the calls on every core share.

use std::collections::HashMap;
use std::future::{poll_fn, Future};
use std::pin::{pin, Pin};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Poll, Waker};
use std::time::{Duration, Instant};

use chrono::Utc;
use kakarot::Error;
use kinetio::future::{select, Either};
use kinetio::JoinHandle;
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
use crate::files;
use crate::models::event::{emit_in, Json};
use crate::settings::daysoff::{DayOff, MAX_DAYS_OFF};
use crate::solutions;

/// Go's `panicFailure`.
const BROKE: &str = "Something went wrong on the server. It's been logged; try again.";
/// Who the audit log says did what no one asked for.
pub(super) const SERVER: &str = "server";

/// Wakes whoever waits on it, from any core. Rung while no one waits, it
/// wakes the next to wait at once; rung twice, it wakes once.
#[derive(Clone, Default)]
struct Bell(Arc<Ring>);

#[derive(Default)]
struct Ring {
    rung: AtomicBool,
    waker: Mutex<Option<Waker>>,
}

impl Bell {
    fn ring(&self) {
        self.0.rung.store(true, Ordering::SeqCst);
        let waiting = self
            .0
            .waker
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(w) = waiting {
            w.wake();
        }
    }

    /// Ends when it rings. One waits at a time.
    async fn heard(&self) {
        poll_fn(|cx| {
            // Left before looking, so a ring in between is not missed.
            *self.0.waker.lock().unwrap_or_else(PoisonError::into_inner) = Some(cx.waker().clone());
            if self.0.rung.swap(false, Ordering::SeqCst) {
                Poll::Ready(())
            } else {
                Poll::Pending
            }
        })
        .await;
    }
}

/// The loop that makes plans, as the calls reach it from any core.
#[derive(Clone, Default)]
pub struct Planner(Arc<Shared>);

#[derive(Default)]
struct Shared {
    kick: Bell,
    /// What stops each plan being made, by its id.
    making: Mutex<HashMap<String, Bell>>,
}

impl Planner {
    /// Asks the loop to look at the queue now. Go's `KickVisitPlans`.
    pub fn kick(&self) {
        self.0.kick.ring();
    }

    /// Stops a plan being made here, if it is.
    pub fn cancel(&self, id: &str) {
        let making = self.0.making.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(stop) = making.get(id) {
            stop.ring();
        }
    }

    fn set(&self, id: &str, stop: Option<Bell>) {
        let mut making = self.0.making.lock().unwrap_or_else(PoisonError::into_inner);
        match stop {
            Some(b) => making.insert(id.to_owned(), b),
            None => making.remove(id),
        };
    }
}

/// A plan being made. Dropped, it isn't made any further.
struct Job {
    plan: tables::VisitPlan,
    stop: Bell,
    task: JoinHandle<()>,
    planner: Planner,
}

impl Drop for Job {
    fn drop(&mut self) {
        self.task.abort();
        self.planner.set(&self.plan.id, None);
    }
}

fn log(what: &str, id: &str, why: &str) {
    eprintln!("mimir-server-rs: {what} {id}: {why}");
}

/// Ends when the plan being made is, saying whether it broke; never when
/// there is none.
async fn ended(job: Option<&mut Job>) -> bool {
    match job {
        Some(j) => match Pin::new(&mut j.task).await {
            Err(e) => e.is_panic(),
            Ok(()) => false,
        },
        None => std::future::pending().await,
    }
}

/// Why the loop goes round again.
enum Woken {
    Stop,
    /// It is time to look at the queue, or someone put something in it.
    Look,
    /// The plan being made is done; true when it broke.
    Ended(bool),
}

/// Waits for the next thing the loop has to do.
async fn woken(
    next: Instant,
    planner: &Planner,
    job: Option<&mut Job>,
    stop: Pin<&mut impl Future<Output = ()>>,
) -> Woken {
    let beat = pin!(kinetio::time::sleep_until(next));
    let kicked = pin!(planner.0.kick.heard());
    let look = pin!(select(beat, kicked));
    let done = pin!(ended(job));
    match select(stop, pin!(select(look, done))).await {
        Either::Left(()) => Woken::Stop,
        Either::Right(Either::Left(_)) => Woken::Look,
        Either::Right(Either::Right(broke)) => Woken::Ended(broke),
    }
}

impl Visits {
    /// Makes the plans in the queue until `stop` ends, looking at it every
    /// `every` and whenever the planner is kicked: Go's `RunVisitPlans`. A
    /// plan cut short goes back in the queue when the loop starts again.
    ///
    /// It needs [`super::partners::Partners::planner`], and to make every
    /// plan and teach every forecast the other partners too.
    pub async fn run_visit_plans(&self, every: Duration, stop: impl Future<Output = ()>) {
        let Some(planner) = self.partners.planner.clone() else {
            log("visit plan runner", "", "no planner given");
            return;
        };
        let mut stop = pin!(stop);
        let mut job: Option<Job> = None;
        if let Either::Left(()) = select(stop.as_mut(), pin!(self.begin_plans())).await {
            return;
        }
        let mut next = Instant::now() + every;
        loop {
            let look = pin!(self.look_at_plans(job.is_none()));
            match select(stop.as_mut(), look).await {
                Either::Left(()) => break,
                Either::Right(Some(plan)) => job = Some(self.start_plan(&planner, plan)),
                Either::Right(None) => {}
            }
            match woken(next, &planner, job.as_mut(), stop.as_mut()).await {
                Woken::Stop => break,
                Woken::Look => {}
                Woken::Ended(broke) => {
                    if let Some(job) = job.take().filter(|_| broke) {
                        self.end_plan(&job.plan, Err(BROKE.into())).await;
                    }
                }
            }
            if Instant::now() >= next {
                next = Instant::now() + every;
            }
        }
        // A plan made already is still written down.
        if let Some(mut job) = job {
            job.stop.ring();
            let _ = Pin::new(&mut job.task).await;
        }
    }

    /// What the loop does once, before anything else.
    async fn begin_plans(&self) {
        match self.db().await {
            Ok(db) => {
                if let Err(e) = plan_store::reset_running(&db).await {
                    log("visit plans", "", &e.message);
                }
            }
            Err(e) => log("visit plans", "", &e.message),
        }
        // Models from a history taught before each kept one dataset get
        // theirs.
        self.group_history_datasets().await;
    }

    /// Queues what is due, and takes a plan to make when one may be.
    async fn look_at_plans(&self, free: bool) -> Option<tables::VisitPlan> {
        let db = match self.db().await {
            Ok(db) => db,
            Err(e) => {
                log("visit plans", "", &e.message);
                return None;
            }
        };
        if let Err(e) = plan_store::queue_due(&db, Utc::now()).await {
            log("visit plan: queue due", "", &e.message);
        }
        self.teach_due_forecasts(&db).await;
        if !free {
            return None;
        }
        plan_store::claim(&db, &[]).await.unwrap_or_else(|e| {
            log("visit plan: claim", "", &e.message);
            None
        })
    }

    fn start_plan(&self, planner: &Planner, plan: tables::VisitPlan) -> Job {
        let stop = Bell::default();
        planner.set(&plan.id, Some(stop.clone()));
        let (visits, row, heard) = (self.clone(), plan.clone(), stop.clone());
        let task = kinetio::spawn(async move {
            let made = match select(pin!(heard.heard()), pin!(visits.make_claimed(&row))).await {
                // Cancelled, or the server is stopping: queued again at the
                // next start.
                Either::Left(()) => return,
                Either::Right(made) => made,
            };
            let made = match made {
                Ok(out) => Ok(out),
                Err(Halt::Stopped) => return,
                Err(Halt::Failed(why)) => Err(why),
                Err(Halt::Broke(e)) => {
                    log("visit plan", &row.id, &e.message);
                    Err(told(&e)
                        .unwrap_or_else(|| "Something went wrong making the plan.".to_owned()))
                }
            };
            visits.end_plan(&row, made).await;
        });
        Job {
            plan,
            stop,
            task,
            planner: planner.clone(),
        }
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
            self.alert(&format!("Visit plan failed: {}", plan.name), &why);
        }
    }

    /// Tells the admins something, where the server says how.
    pub(super) fn alert(&self, subject: &str, text: &str) {
        if let Some(alert) = &self.partners.alert {
            alert(subject, text);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bell_rung_on_another_thread_wakes_once() {
        kinetio::block_on(async {
            let bell = Bell::default();
            let far = bell.clone();
            let thread = std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(20));
                far.ring();
            });
            bell.heard().await;
            let again = kinetio::time::timeout(Duration::from_millis(30), bell.heard());
            assert!(again.await.is_err());
            assert!(thread.join().is_ok());
            // Rung before anyone waits.
            bell.ring();
            bell.heard().await;
        });
    }

    #[test]
    fn only_a_plan_being_made_can_be_stopped() {
        let planner = Planner::default();
        planner.cancel("a"); // nothing to stop
        let stop = Bell::default();
        planner.set("a", Some(stop.clone()));
        planner.cancel("b");
        assert!(!stop.0.rung.load(Ordering::SeqCst));
        planner.cancel("a");
        assert!(stop.0.rung.load(Ordering::SeqCst));
        planner.set("a", None);
        assert!(planner.0.making.lock().is_ok_and(|m| m.is_empty()));
    }
}
