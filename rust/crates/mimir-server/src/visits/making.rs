// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! A visit plan made: internal/api's `makePlan` around the working out
//! that is in mimir-visits. Models and solutions are asked here, a few
//! hundred customers at a time; the tables and the days are worked
//! through on other threads.

use std::cell::Cell;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::Utc;
use kakarot::{Code, Error};
use mimir_arch::Architecture;
use mimir_store as tables;
use mimir_visits::plan::{
    self, Answers, Customers, Days, Fields, Input, Made, Outcome, Person, Ranker, Settings, Start,
};
use stormbreaker::driver::postgres::AsyncPgDb;

use super::forecast::{equal_fold, History};
use super::partners::{Fallback, Models, Ranking};
use super::service::Visits;
use super::zone::{self, Found, Zone};
use super::{plan_store, store};
use crate::files;
use crate::scorings::models;
use crate::settings::daysoff::DayOff;
use crate::solutions::cond;
use crate::solutions::store::Solution;
use crate::text::go_quote;

/// How many customers a model or a solution is asked about at a time.
pub(super) const CHUNK: usize = 512;
/// Go's `scoringCheck`: how often a plan being made says how far it is and
/// looks whether it is still wanted.
const CHECK: Duration = Duration::from_secs(2);
/// The most threads that plan salespeople's days for one plan.
const THREADS: usize = 4;

/// Why no plan came of making one.
pub(super) enum Halt {
    /// Something people can put right: Go's `planFailure`.
    Failed(String),
    /// Someone cancelled it: Go's `errPlanStopped`.
    Stopped,
    /// The server couldn't, or hands it to another.
    Broke(Error),
}

impl From<String> for Halt {
    fn from(why: String) -> Halt {
        Halt::Failed(why)
    }
}

impl From<Error> for Halt {
    fn from(e: Error) -> Halt {
        Halt::Broke(e)
    }
}

/// A forecast readied for a plan: its models in use and its history read
/// fresh. Go's `planForecast`.
pub(super) struct Ready {
    pub name: String,
    pub history: Arc<History>,
    pub chance: tables::MlModel,
    pub amount: tables::MlModel,
}

/// What a plan is made from. Go's `planInput`.
#[derive(Default)]
pub(super) struct Making {
    pub settings: Settings,
    pub customers: Vec<u8>,
    pub salespeople: Vec<Person>,
    pub days_off: Vec<DayOff>,
    /// What ranks the customers, at most one of these; their own priority
    /// column when there is none.
    pub model: Option<tables::MlModel>,
    pub forecast: Option<Ready>,
    pub solution: Option<Solution>,
}

/// Where a plan being made says how far it is.
pub(super) struct Progress<'a> {
    of: Option<(&'a Visits, &'a str)>,
    last: Cell<Instant>,
}

impl<'a> Progress<'a> {
    /// For a plan nobody watches.
    pub fn none() -> Progress<'a> {
        Progress {
            of: None,
            last: Cell::new(Instant::now()),
        }
    }

    /// On the row of the plan `id`.
    pub fn of(visits: &'a Visits, id: &'a str) -> Progress<'a> {
        Progress {
            of: Some((visits, id)),
            last: Cell::new(Instant::now()),
        }
    }

    /// Writes down where the plan is, at most every [`CHECK`] within a
    /// stage, and stops it when it was cancelled, here or by another
    /// server.
    async fn at(&self, stage: &str, done: usize, total: usize) -> Result<(), Halt> {
        let Some((visits, id)) = self.of else {
            return Ok(());
        };
        if done != 0 && self.last.get().elapsed() < CHECK {
            return Ok(());
        }
        self.last.set(Instant::now());
        // A plan goes on when the database can't say; finishing it asks
        // again.
        let Ok(db) = visits.db().await else {
            return Ok(());
        };
        if matches!(plan_store::still_wanted(&db, id).await, Ok(false)) {
            return Err(Halt::Stopped);
        }
        let count = |n: usize| i64::try_from(n).unwrap_or(i64::MAX);
        if let Err(e) = plan_store::progress(&db, id, stage, count(done), count(total)).await {
            eprintln!("mimir-server-rs: visit plan {id}: progress: {}", e.message);
        }
        Ok(())
    }
}

/// How model `m` ranks customers, or why it can't, for people. Go's
/// `newPlanModel`.
pub(super) fn ranker(m: &tables::MlModel, customs: &[Architecture]) -> Result<Ranker, String> {
    let t = models::scorable(models::lookup(&m.architecture, customs))
        .map_err(|why| format!("{} can't plan visits: {why}.", m.name))?;
    let answers = match t.answers.as_str() {
        models::CLASS => Answers::Label(&m.labels),
        models::NUMBER => Answers::Number,
        _ => Answers::Other,
    };
    Ranker::new(&m.name, models::columns(m), answers)
}

/// What model `m` reads, to check a table for: its answers don't matter.
pub(super) fn reader(m: &tables::MlModel) -> Result<Ranker, String> {
    Ranker::new(&m.name, models::columns(m), Answers::Number)
}

/// The number in a solution's answer: "1,200", "45%" and "$3.5" read too.
/// Go's `number`.
fn number(cell: &str) -> Option<f64> {
    let v = cell.trim();
    if v.is_empty() {
        return None;
    }
    if let Some(n) = crate::plain::go_parse_float(v) {
        return Some(n);
    }
    let mut bare = v.to_owned();
    for sign in [",", "$", "€", "£", "Rp"] {
        bare = bare.replace(sign, "");
    }
    cond::parse_number(&bare)
}

/// Salespeople's days planned on a few threads; dropped, the threads stop
/// after the salesperson they are at.
struct Threads {
    stop: Arc<AtomicBool>,
    done: Arc<AtomicUsize>,
    made: Vec<kinetio::BlockingHandle<Vec<Made>>>,
}

impl Threads {
    fn start(days: &Arc<Days>) -> Threads {
        let cores = std::thread::available_parallelism().map_or(1, std::num::NonZero::get);
        let (stop, done) = (Arc::new(AtomicBool::new(false)), Arc::default());
        let made = (0..cores.min(THREADS).min(days.len()))
            .map(|_| {
                let (days, stop, done) = (days.clone(), stop.clone(), Arc::clone(&done));
                kinetio::spawn_blocking(move || work(&days, &stop, &done))
            })
            .collect();
        Threads { stop, done, made }
    }
}

impl Drop for Threads {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// Plans salespeople's days until there are none left.
fn work(days: &Days, stop: &AtomicBool, done: &AtomicUsize) -> Vec<Made> {
    let mut out = Vec::new();
    while !stop.load(Ordering::Relaxed) {
        let Some(made) = days.plan_next() else {
            break;
        };
        out.push(made);
        done.fetch_add(1, Ordering::Relaxed);
    }
    out
}

/// Plans every salesperson's days and adds them up.
async fn plan_days(days: Days, progress: &Progress<'_>) -> Result<Outcome, Halt> {
    let days = Arc::new(days);
    let total = days.len();
    progress.at("planning", 0, total).await?;
    let mut threads = Threads::start(&days);
    let mut people = Vec::with_capacity(total);
    while let Some(mut one) = threads.made.pop() {
        let made = loop {
            match kinetio::time::timeout(CHECK, &mut one).await {
                Ok(made) => break made,
                Err(_) => {
                    let done = threads.done.load(Ordering::Relaxed);
                    progress.at("planning", done.max(1), total).await?;
                }
            }
        };
        people.extend(made);
    }
    let summary = days.summary().clone();
    // The tables go with the last of `days`, away from the core.
    Ok(files::aside(move || {
        drop(days);
        plan::outcome(summary, people)
    })
    .await)
}

/// Asks `models` about every customer, handing each lot of answers to
/// `take` with where it starts. Go's `askAll`.
async fn ask_all(
    models: &dyn Models,
    (m, ranker): (&tables::MlModel, &Ranker),
    cs: &mut Customers,
    (stage, progress): (&str, &Progress<'_>),
    take: impl Fn(&mut Customers, usize, &[Option<plan::Answer>]),
) -> Result<(), Halt> {
    let total = cs.len();
    progress.at(stage, 0, total).await?;
    let mut from = 0;
    while from < total {
        let end = total.min(from + CHUNK);
        let questions: Vec<Fields> = cs.asks(ranker, from..end);
        let answers = models.ask(m, questions).await;
        take(cs, from, &answers);
        progress.at(stage, end, total).await?;
        from = end;
    }
    Ok(())
}

impl Visits {
    /// The time zone a plan's days are in.
    pub(super) fn plan_zone(&self, to: Fallback<'_>, name: &str) -> Result<Zone, Halt> {
        match zone::find(name) {
            Found::Zone(z) => Ok(z),
            Found::Unknown => Err(Halt::Failed(format!(
                "{} isn't a time zone.",
                go_quote(name)
            ))),
            Found::Elsewhere => Err(to.pass("This host has no file for the time zone.").into()),
        }
    }

    /// Go's `makePlan`.
    pub(super) async fn make_plan(
        &self,
        to: Fallback<'_>,
        job: Making,
        progress: &Progress<'_>,
    ) -> Result<Outcome, Halt> {
        let now = Utc::now();
        let today = self.plan_zone(to, &job.settings.time_zone)?.day(now);
        let input = Input {
            customers: job.customers,
            salespeople: job.salespeople,
            days_off: job.days_off,
            today,
            now: Zone::utc().day(now),
            history: job.forecast.as_ref().map(|f| f.history.clone()),
            settings: job.settings,
        };
        let column = input.settings.solution_column.clone();
        progress.at("reading", 0, 0).await?;
        let mut start = files::aside(move || Start::read(input)).await?;
        if let Some(sol) = &job.solution {
            start = self.rank(to, start, sol, &column, progress).await?;
        }
        let customs = crate::datasets::store::customs(&self.db().await?).await?;
        let amount = match &job.forecast {
            Some(f) => Some((&f.amount, ranker(&f.amount, &customs)?)),
            None => None,
        };
        let model = job
            .forecast
            .as_ref()
            .map(|f| &f.chance)
            .or(job.model.as_ref());
        start.check(model.map(reader).transpose()?.as_ref())?;
        let Some(m) = model else {
            let cs = files::aside(move || start.customers(false)).await?;
            let days = files::aside(move || cs.days(None)).await;
            return plan_days(days, progress).await;
        };
        let chance = ranker(m, &customs)?;
        let models = self
            .partners
            .models
            .clone()
            .ok_or_else(|| to.pass("Asking a model isn't served here yet."))?;
        let mut cs = files::aside(move || start.customers(true)).await?;
        let scoring = ("scoring", progress);
        ask_all(&*models, (m, &chance), &mut cs, scoring, |cs, from, a| {
            cs.chances(&chance, from, a);
        })
        .await?;
        if let Some((m, amount)) = &amount {
            let amounts = ("amounts", progress);
            ask_all(&*models, (m, amount), &mut cs, amounts, Customers::amounts).await?;
        }
        let name = job.forecast.as_ref().map_or(&m.name, |f| &f.name).clone();
        let days = files::aside(move || cs.days(Some((&chance, &name)))).await;
        plan_days(days, progress).await
    }

    /// Answers every customer row with solution `sol` and puts its answer
    /// `column` (its main one when "") in the customers' priority. Go's
    /// `rankBySolution`.
    async fn rank(
        &self,
        to: Fallback<'_>,
        mut start: Start,
        sol: &Solution,
        column: &str,
        progress: &Progress<'_>,
    ) -> Result<Start, Halt> {
        let Some(solutions) = self.partners.solutions.clone() else {
            return Err(to.pass("Asking a solution isn't served here yet.").into());
        };
        let name = &sol.row.name;
        let ranking = solutions
            .open(&sol.row, &start.table().header)
            .await?
            .map_err(|why| format!("{name} can't rank these customers: {why}"))?;
        let want = if column.is_empty() {
            ranking.main()
        } else {
            column
        };
        let col = ranking
            .columns()
            .iter()
            .position(|c| equal_fold(c, want))
            .ok_or_else(|| {
                format!(
                    "{name} has no answer called {}; pick another.",
                    go_quote(column)
                )
            })?;
        let total = start.table().len();
        // Steps that compare each customer with all of them need them all.
        let chunk = if ranking.list_wide() {
            total.max(1)
        } else {
            CHUNK
        };
        let mut answers = Vec::with_capacity(total);
        let mut failed = 0;
        while answers.len() < total {
            progress.at("ranking", answers.len(), total).await?;
            let from = answers.len();
            let end = total.min(from + chunk);
            for v in answer_rows(&*ranking, &start, from..end, col).await {
                failed += usize::from(v.is_none());
                answers.push(v.unwrap_or(0.0));
            }
        }
        start.rank(name, answers, failed);
        Ok(start)
    }

    /// Go's `planForecastOf`, for the forecast a plan is ranked by: its
    /// models in use and its history read fresh; or why it can't rank,
    /// for people. Models taught from orders or a history alone can't.
    pub(super) async fn ready(
        &self,
        to: Fallback<'_>,
        db: &AsyncPgDb,
        fc: tables::VisitForecast,
    ) -> Result<Result<Ready, String>, Error> {
        let fc = self.settle(db, fc).await;
        if fc.chance_model_id.is_empty() || fc.amount_model_id.is_empty() {
            return Ok(Err(format!("The visit forecast {} isn't taught yet. Teach it, and plan once both of its models are made.", fc.name)));
        }
        let mut both = Vec::with_capacity(2);
        for id in [&fc.chance_model_id, &fc.amount_model_id] {
            match store::model(db, id).await {
                Ok(Some(m)) => both.push(m),
                _ => {
                    return Ok(Err(format!(
                        "A model of the visit forecast {} was deleted. Teach it again.",
                        fc.name
                    )))
                }
            }
        }
        let (Some(amount), Some(chance)) = (both.pop(), both.pop()) else {
            return Err(crate::auth::internal("visit forecast", "no models"));
        };
        Ok(self.forecast_history(to, &fc).await?.map(|h| Ready {
            name: fc.name,
            history: Arc::new(h),
            chance,
            amount,
        }))
    }
}

/// A solution's answers about some of the customers: none where it isn't
/// a number that can rank one.
async fn answer_rows(
    ranking: &dyn Ranking,
    start: &Start,
    range: std::ops::Range<usize>,
    col: usize,
) -> Vec<Option<f64>> {
    let rows: Vec<Vec<String>> = range.clone().map(|i| start.table().row(i)).collect();
    let mut out: Vec<Option<f64>> = ranking
        .answer(rows)
        .await
        .into_iter()
        .map(|row| number(row.get(col).map_or("", String::as_str)).filter(|v| *v >= 0.0))
        .collect();
    out.resize(range.len(), None);
    out
}

/// The words for people in an error, when it has them: what they asked
/// can't be done here, rather than that something broke.
pub(super) fn told(e: &Error) -> Option<String> {
    (e.code == Code::INVALID).then(|| e.message.clone())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn answers_read_as_numbers_people_write() {
        for (cell, want) in [
            ("12.5", Some(12.5)),
            (" 1,200 ", Some(1200.0)),
            ("$3.5", Some(3.5)),
            ("Rp1.000.000", Some(1e6)),
            ("45%", Some(0.45)),
            ("-2", Some(-2.0)),
            ("", None),
            ("yes", None),
            ("NaN", None),
        ] {
            assert_eq!(number(cell), want, "{cell}");
        }
    }
}
