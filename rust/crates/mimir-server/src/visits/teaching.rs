// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Teaching order forecasts and models from a history: their examples
//! made into datasets and a training run started on each, when someone
//! asks (`TeachVisitForecast`) or when one is due to learn again. Go's
//! `teachForecast`, `teachHistory` and `teachDueForecasts`.

use chrono::Utc;
use kakarot::{Ctx, Error, Result};
use mimir_api::mimir::v1 as pb;
use mimir_store as tables;
use mimir_training::jobs::Job;
use mimir_training::{DatasetKind, Settings};
use mimir_visits::teach::{self, COL_AMOUNT, COL_BUYS, MIN_HISTORY_DAYS};
use stormbreaker::driver::postgres::AsyncPgDb;
use tables::{Dataset, VisitForecast as Forecast};

use super::forecast::History;
use super::forecast_store::{self, Started};
use super::history::Spec;
use super::partners::Fallback;
use super::planner::SERVER;
use super::reading::{all_utf8, NOT_UTF8};
use super::records::{self, capital};
use super::sampling::{queries, Queried, Source};
use super::service::{caller, from_history, needs, Visits};
use super::{example, store};
use crate::accounts::service::actor;
use crate::auth::{failed_precondition, internal};
use crate::datasets::archs::TABLE;
use crate::datasets::check::describe_table;
use crate::datasets::fixes::describe;
use crate::datasets::keep::{self, trim_name};
use crate::datasets::store::FORECAST_TAUGHT;
use crate::datasets::table::{parse_table, Described};
use crate::files;
use crate::training::calls::Training;

/// Go's `fromOrdersTaught`: describes a model taught from orders alone.
const FROM_ORDERS_TAUGHT: &str = "Taught from orders; a solution asks it by customer_id.";
/// Go's `historyTaught`: describes a model taught from a history.
pub(super) const HISTORY_TAUGHT: &str = "Taught from a history; a solution asks it by id.";
/// Go's `QuestionChance`: whether they order. The other is how much.
pub(super) const QUESTION_CHANCE: &str = "chance";
pub(super) const QUESTION_AMOUNT: &str = "amount";

/// A table of examples and what teaches a model from it.
struct Lesson {
    /// What its answers are, for the names of its dataset and run.
    what: &'static str,
    architecture: &'static str,
    table: Described,
    csv: Vec<u8>,
}

/// What a teaching started from: what the rows showed, as the forecast
/// keeps it, and the lessons, or why there are none.
struct Taught<T> {
    findings: serde_json::Value,
    lessons: std::result::Result<T, Why>,
}

/// Why nothing can be taught.
enum Why {
    /// The rows don't do; the words are for people.
    Rows(String),
    Broke(String),
}

/// The examples of an order forecast.
struct Orders {
    lessons: Vec<Lesson>,
    chance_rows: usize,
    hold_out: f64,
}

/// The examples of a model from a history.
struct Records {
    table: Described,
    csv: Vec<u8>,
    rows: usize,
    hold_out: f64,
}

/// The share of the rows a run is scored on: the latest eight weeks or
/// so, as the rows are dated.
fn hold_out(weeks: f64) -> f64 {
    (8.0 / weeks).clamp(0.1, 0.3)
}

fn lesson(
    what: &'static str,
    architecture: &'static str,
    csv: Vec<u8>,
    target: &str,
) -> std::result::Result<Lesson, String> {
    let (t, _) = describe_table(&csv, target, None, &Default::default(), &[])?;
    Ok(Lesson {
        what,
        architecture,
        table: t.describe(),
        csv,
    })
}

/// The examples of `h` as of `today`, a table for each model it teaches.
fn from_orders(h: &History, today: i64, (chance, amount): (bool, bool)) -> Taught<Orders> {
    let found = h.find(today);
    let fail = |why| Taught {
        findings: found.to_json(0, 0.0),
        lessons: Err(why),
    };
    if !found.problem.is_empty() {
        return fail(Why::Rows(found.problem.clone()));
    }
    let ex = match h.examples(today, found.order_delay) {
        Ok(ex) => ex,
        Err(e) => return fail(Why::Rows(capital(&e) + ".")),
    };
    let weeks = (found.days - MIN_HISTORY_DAYS - found.order_delay).max(7) as f64 / 7.0;
    let findings = found.to_json(ex.chance_rows, ex.bought);
    let teach::Examples {
        chance: chances,
        amount: amounts,
        chance_rows,
        ..
    } = ex;
    let lessons = [
        chance.then(|| lesson("chance of an order", "table-boost", chances, COL_BUYS)),
        amount.then(|| lesson("order amount", "number-boost", amounts, COL_AMOUNT)),
    ];
    let lessons: std::result::Result<Vec<_>, _> = lessons.into_iter().flatten().collect();
    Taught {
        findings,
        lessons: lessons.map_err(Why::Broke).map(|lessons| Orders {
            lessons,
            chance_rows,
            hold_out: hold_out(weeks),
        }),
    }
}

/// Go's `describeExamples`: the examples of a history read into what a
/// dataset says of them, with the columns the model must not learn from
/// marked as ids. The error is in Go's words, its code first.
pub(super) fn describe_examples(csv: &[u8], spec: &Spec) -> std::result::Result<Described, String> {
    parse_table(csv, &spec.answer_column(), &spec.kinds(), &spec.known())
        .map(|t| t.describe())
        .map_err(|e| format!("{}.", capital(&format!("invalid_argument: {e}"))))
}

/// The examples of a history as of `today`.
fn from_records(h: &records::History, today: i64) -> Taught<Records> {
    let found = h.find(today);
    let fail = |ex: Option<&records::Examples>, why| Taught {
        findings: found.to_json(ex),
        lessons: Err(Why::Rows(why)),
    };
    if !found.problem.is_empty() {
        return fail(None, found.problem.clone());
    }
    let ex = match h.examples(today) {
        Ok(ex) => ex,
        Err(e) => return fail(None, capital(&e) + "."),
    };
    match describe_examples(&ex.table, &h.spec) {
        Err(e) => fail(Some(&ex), e),
        Ok(table) => Taught {
            findings: found.to_json(Some(&ex)),
            lessons: Ok(Records {
                table,
                rows: ex.rows,
                hold_out: hold_out((ex.dates as f64).max(1.0)),
                csv: ex.table,
            }),
        },
    }
}

/// A run that teaches `architecture` the rows of `d`, a team's dataset.
fn run_on(d: Dataset, architecture: &str) -> Job {
    Job {
        architecture: architecture.to_owned(),
        settings: Settings {
            // Boosted trees learn in one go; the network beside them takes
            // its usual passes.
            epochs: 1,
            ..Settings::for_rows(DatasetKind::Table, d.rows)
        },
        dataset_id: d.id,
        team_id: d.team_id.unwrap_or_default(),
        trained_rows: d.rows,
        ..Job::default()
    }
}

/// The day a teaching's datasets are named after, such as "2 Jan 2026".
fn today_in_words() -> String {
    Utc::now().format("%-d %b %Y").to_string()
}

/// A dataset that says of its rows what `t` does.
pub(super) fn dataset_of(t: &Described) -> Dataset {
    let mut d = keep::blank(TABLE);
    describe(&mut d, t);
    d
}

fn log(what: &str, id: &str, why: &str) {
    eprintln!("mimir-server-rs: {what} {id}: {why}");
}

impl Visits {
    /// A forecast's connection string, opened.
    pub(super) fn forecast_dsn(&self, fc: &Forecast) -> Result<String> {
        if fc.dsn.is_empty() {
            return Ok(String::new());
        }
        self.secrets
            .as_ref()
            .ok_or_else(|| internal("visit forecast", "no secret key yet"))?
            .open(&fc.dsn, &format!("visit_forecasts.dsn:{}", fc.id))
            .map_err(|e| internal("open connection string", format!("{e:?}")))
    }

    /// Whether a forecast's last teaching is still waiting or learning.
    pub(super) async fn being_taught(&self, db: &AsyncPgDb, fc: &Forecast) -> bool {
        matches!(
            self.forecast_status(db, fc).await,
            store::JOB_QUEUED | store::JOB_RUNNING
        )
    }

    /// Go's `TeachVisitForecast`: the examples made again from the newest
    /// rows, and learned.
    pub(super) async fn teach_visit_forecast(
        &self,
        ctx: Ctx,
        req: pb::TeachVisitForecastRequest,
    ) -> Result<pb::TeachVisitForecastResponse> {
        let p = caller(&ctx)?;
        let to = Fallback::Go(&ctx);
        let partners = self.partners(to)?;
        let runs = &partners.training;
        let db = self.db().await?;
        let fc = self.forecast_for(&db, p, &req.id).await?;
        if self.being_taught(&db, &fc).await {
            return Err(taught_now());
        }
        runs.check_limit(&db, p).await?;
        let fc = if from_history(&fc) {
            let (h, _) = self.model_history(to, &fc).await?.map_err(cant)?;
            self.teach_history(&db, runs, fc, h, &actor(p)).await?
        } else {
            let h = self.forecast_history(to, &fc).await?.map_err(cant)?;
            self.teach_forecast(&db, runs, fc, h, &actor(p)).await?
        };
        Ok(pb::TeachVisitForecastResponse {
            forecast: Some(self.forecast_proto(&db, p, fc).await),
        })
    }

    /// Go's `teachForecast`: makes the tables of examples from `h` and
    /// starts a run on each. A history that can't be taught is written
    /// down on the forecast, and is an error for people.
    pub(super) async fn teach_forecast(
        &self,
        db: &AsyncPgDb,
        runs: &Training,
        fc: Forecast,
        h: History,
        actor: &str,
    ) -> Result<Forecast> {
        let (today, needs) = (example::today(), needs(&fc));
        let made = files::aside(move || from_orders(&h, today, needs)).await;
        let Orders {
            lessons,
            chance_rows,
            hold_out,
        } = self
            .can_teach(db, &fc, &made.findings, made.lessons)
            .await?;
        let mut started = Started::default();
        let date = today_in_words();
        for l in lessons {
            let chance = l.architecture == "table-boost";
            let mut run = self.new_lesson(db, &fc, l, &date).await?;
            run.settings.hold_out = hold_out;
            actor.clone_into(&mut run.created_by);
            let id = runs.add(db, run, &fc.id).await?.id;
            if chance {
                started.chance = id;
            } else {
                started.amount = id;
            }
        }
        self.started(db, &fc, (made.findings, started), (actor, chance_rows))
            .await
    }

    /// Keeps a lesson's rows as a dataset, and names the run on them. A
    /// model from orders alone teaches only its own run, which is called
    /// what the model is.
    async fn new_lesson(
        &self,
        db: &AsyncPgDb,
        fc: &Forecast,
        l: Lesson,
        date: &str,
    ) -> Result<Job> {
        let single = !fc.question.is_empty();
        let named = format!("{}: {}", fc.name, l.what);
        let mut d = dataset_of(&l.table);
        d.name = trim_name(if single {
            format!("{}, {date}", fc.name)
        } else {
            format!("{named}, {date}")
        });
        d.team_id.clone_from(&fc.team_id);
        keep::insert(db, &self.data, &mut d, Some(l.csv)).await?;
        let (name, description) = if single {
            (fc.name.clone(), FROM_ORDERS_TAUGHT.to_owned())
        } else {
            (trim_name(named), format!("{FORECAST_TAUGHT}{}.", fc.name))
        };
        Ok(Job {
            name,
            description,
            ..run_on(d, l.architecture)
        })
    }

    /// The lessons, or why there are none written down on the forecast.
    async fn can_teach<T>(
        &self,
        db: &AsyncPgDb,
        fc: &Forecast,
        findings: &serde_json::Value,
        lessons: std::result::Result<T, Why>,
    ) -> Result<T> {
        match lessons {
            Ok(l) => Ok(l),
            Err(Why::Broke(e)) => Err(internal("teach visit forecast", e)),
            Err(Why::Rows(why)) => {
                forecast_store::taught(db, fc, Some(findings.clone()), Err(&why)).await?;
                Err(cant(why))
            }
        }
    }

    /// Writes down the runs a teaching started, and gives the forecast as
    /// it is then.
    async fn started(
        &self,
        db: &AsyncPgDb,
        fc: &Forecast,
        (findings, started): (serde_json::Value, Started),
        (actor, examples): (&str, usize),
    ) -> Result<Forecast> {
        forecast_store::taught(db, fc, Some(findings), Ok(started)).await?;
        let team = fc.team_id.as_deref().unwrap_or_default();
        let detail = format!("{examples} examples");
        self.record
            .audit_in(team, actor, "visit_forecast.taught", &fc.name, &detail)
            .await;
        self.read_again(db, &fc.id).await
    }

    /// A forecast as it is now.
    pub(super) async fn read_again(&self, db: &AsyncPgDb, id: &str) -> Result<Forecast> {
        store::forecast(db, id)
            .await?
            .ok_or_else(|| internal("get visit forecast", "gone"))
    }

    /// Go's `teachHistory`: the examples go into the model's own dataset,
    /// and a run learns from a version of it, which stays as it is when
    /// the dataset is built again.
    pub(super) async fn teach_history(
        &self,
        db: &AsyncPgDb,
        runs: &Training,
        fc: Forecast,
        h: records::History,
        actor: &str,
    ) -> Result<Forecast> {
        let today = example::today();
        let made = files::aside(move || from_records(&h, today)).await;
        let r = self
            .can_teach(db, &fc, &made.findings, made.lessons)
            .await?;
        let lead = self.save_history_rows(db, &fc, &r.table, r.csv).await?;
        let d = keep::new_version(db, &self.data, &lead).await?;
        let chance = fc.question == QUESTION_CHANCE;
        let architecture = if chance {
            "table-either"
        } else {
            "number-either"
        };
        let mut run = Job {
            name: fc.name.clone(),
            description: HISTORY_TAUGHT.to_owned(),
            created_by: actor.to_owned(),
            ..run_on(d, architecture)
        };
        run.settings.hold_out = r.hold_out;
        let id = runs.add(db, run, "").await?.id;
        if let Err(e) = keep::prune_versions(db, &self.data, &lead.id).await {
            log("history model: prune versions", &fc.id, &e.message);
        }
        let started = if chance {
            Started {
                chance: id,
                ..Started::default()
            }
        } else {
            Started {
                amount: id,
                ..Started::default()
            }
        };
        self.started(db, &fc, (made.findings, started), (actor, r.rows))
            .await
    }

    /// Go's `modelHistory`: a model from a history's records, kept from
    /// the upload or read again by their queries, and what they show; or
    /// why they can't be read, for people.
    pub(super) async fn model_history(
        &self,
        to: Fallback<'_>,
        fc: &Forecast,
    ) -> Result<std::result::Result<(records::History, records::Findings), String>> {
        let mut spec = Spec::of(&fc.spec).normal();
        let mut read = Queried::default();
        if !queries(&spec).is_empty() {
            let dsn = self.forecast_dsn(fc)?;
            let src = Source {
                driver: &fc.driver,
                dsn: &dsn,
            };
            read = match self.sample_history(to, src, &spec).await? {
                Ok(q) => q,
                Err((i, why)) => {
                    let what = table_name(&spec, i);
                    return Ok(Err(format!("The {what} query didn't give rows: {why}")));
                }
            };
        }
        let (logs, details) = match self.kept_records(&fc.id, &spec, read).await {
            Ok(r) => r,
            Err(why) => return Ok(Err(why)),
        };
        if !all_utf8(logs.iter().map(Vec::as_slice).chain([&details[..]])) {
            return Err(to.pass(NOT_UTF8));
        }
        spec.months = fc.history_months;
        let today = example::today();
        let size = logs.iter().map(Vec::len).sum::<usize>() + details.len();
        let read = files::work(size, move || {
            let h = records::History::read(&spec, &logs, &details, today)?;
            let found = h.find(today);
            Ok::<_, String>((h, found))
        });
        Ok(read.await.map_err(|e| capital(&e) + "."))
    }

    /// The tables of a model from a history: those a query just read, and
    /// the uploads kept.
    async fn kept_records(
        &self,
        id: &str,
        spec: &Spec,
        mut read: Queried,
    ) -> std::result::Result<(Vec<Vec<u8>>, Vec<u8>), String> {
        let file = |what: &str| files::read(store::forecast_file(&self.data, id, what));
        let mut logs = Vec::with_capacity(spec.logs.len());
        for (i, l) in spec.logs.iter().enumerate() {
            if !l.query.is_empty() {
                let queried = read.logs.get_mut(i).and_then(Option::take);
                logs.push(queried.unwrap_or_default());
                continue;
            }
            logs.push(file(&format!("log-{i}")).await.map_err(|_| {
                let what = table_name(spec, i as i64);
                format!("The uploaded {what} are gone. Make the model again with the files.")
            })?);
        }
        let details = match &spec.details {
            Some(d) if !d.query.is_empty() => read.details.unwrap_or_default(),
            Some(_) => file("details").await.unwrap_or_default(),
            None => Vec::new(),
        };
        Ok((logs, details))
    }

    /// Go's `teachDueForecasts`: the forecasts whose time it is taught
    /// again. Without a queue for their runs they are left for whoever has
    /// one.
    pub(super) async fn teach_due_forecasts(&self, db: &AsyncPgDb) {
        let Some(partners) = self.partners.clone() else {
            return;
        };
        let runs = &partners.training;
        let due = match forecast_store::due(db, Utc::now()).await {
            Ok(due) => due,
            Err(e) => return log("visit forecast: due", "", &e.message),
        };
        for fc in due {
            if self.being_taught(db, &fc).await {
                continue; // the last teaching is still going; next time
            }
            let id = fc.id.clone();
            if let Err(e) = self.teach_due(db, runs, fc).await {
                log("visit forecast: teach", &id, &e.message);
            }
        }
    }

    /// Teaches one forecast that is due; the admins hear why when its rows
    /// can't be read.
    async fn teach_due(&self, db: &AsyncPgDb, runs: &Training, fc: Forecast) -> Result<()> {
        let to = Fallback::None;
        let (subject, why) = if from_history(&fc) {
            match reason(self.model_history(to, &fc).await)? {
                Ok((h, _)) => {
                    self.teach_history(db, runs, fc, h, SERVER).await?;
                    return Ok(());
                }
                Err(why) => ("Model couldn't learn: ", why),
            }
        } else {
            match reason(self.forecast_history(to, &fc).await)? {
                Ok(h) => {
                    self.teach_forecast(db, runs, fc, h, SERVER).await?;
                    return Ok(());
                }
                Err(why) => ("Visit forecast couldn't learn: ", why),
            }
        };
        let kept = forecast_store::taught(db, &fc, None, Err(&why)).await;
        self.alert(&format!("{subject}{}", fc.name), &why).await;
        kept
    }
}

/// Rows that this server can't read, told as rows that can't be read at
/// all: there is no one else to read them.
fn reason<T>(
    read: Result<std::result::Result<T, String>>,
) -> Result<std::result::Result<T, String>> {
    match read {
        Err(e) => super::making::told(&e).map(Err).ok_or(e),
        read => read,
    }
}

/// Go's `whatOf`: the name of a history's table, -1 for the details, as
/// people read it.
fn table_name(spec: &Spec, i: i64) -> String {
    let Ok(i) = usize::try_from(i) else {
        return "details".to_owned();
    };
    match spec.logs.get(i) {
        Some(l) if !l.name.is_empty() => l.name.replace('_', " "),
        _ => "history".to_owned(),
    }
}

/// Why something can't be done with a forecast as it is.
pub(super) fn cant(why: String) -> Error {
    Error::new(failed_precondition(), why)
}

pub(super) fn taught_now() -> Error {
    cant("It is being taught now; wait for that to finish.".to_owned())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn a_run_is_scored_on_the_last_eight_weeks_or_so() {
        assert_eq!(hold_out(1.0), 0.3);
        assert_eq!(hold_out(40.0), 0.2);
        assert_eq!(hold_out(500.0), 0.1);
    }

    #[test]
    fn a_table_of_a_history_is_named_for_people() {
        let spec = Spec::of(&serde_json::json!({
            "logs": [{"name": "invoice_lines"}, {}],
        }));
        assert_eq!(table_name(&spec, 0), "invoice lines");
        assert_eq!(table_name(&spec, 1), "history");
        assert_eq!(table_name(&spec, -1), "details");
    }

    /// The example's orders teach both models, or the one asked for.
    #[test]
    fn orders_make_a_lesson_for_each_model() {
        let today = 20_000;
        let (orders, visits, _) = example::orders(today);
        let h = History::read(&orders, &visits).unwrap();
        for (needs, archs) in [
            ((true, true), vec!["table-boost", "number-boost"]),
            ((true, false), vec!["table-boost"]),
            ((false, true), vec!["number-boost"]),
        ] {
            let made = from_orders(&h, today, needs);
            let l = made.lessons.ok().unwrap();
            assert_eq!(
                l.lessons.iter().map(|l| l.architecture).collect::<Vec<_>>(),
                archs
            );
            assert_eq!(
                made.findings["examples"].as_u64(),
                Some(l.chance_rows as u64)
            );
        }
    }
}
