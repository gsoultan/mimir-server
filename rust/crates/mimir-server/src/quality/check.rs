// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The hourly look at how models do.
//!
//! A model that gets clearly fewer answers right in use than when it was
//! trained, or whose questions stopped looking like the examples it
//! learned from, is told to its owners and its team's webhooks, and
//! taught again on its own when it is set to.

use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;
use std::time::Duration;

use chrono::{DateTime, SecondsFormat, Utc};
use kakarot::{Code, Error};
use mimir_arch::media::Shown;
use mimir_arch::Architecture;
use mimir_data::schema;
use mimir_store as tables;
use serde_json::Value;
use stormbreaker::driver::postgres::AsyncPgDb;

use super::drift::{self, Change, Shape};
use super::looks::{self, Told};
use super::store as answers;
use crate::alerts::Notifier;
use crate::background::{Every, Stop};
use crate::datasets::archs::{PHOTOS, PHOTO_TABLE, SOUNDS, TABLE};
use crate::datasets::keep::file_path;
use crate::datasets::{fixes, store as datasets};
use crate::db::Database;
use crate::files;
use crate::log;
use crate::models::event::{emit_in, Json};
use crate::models::service::{week, Week, QUALITY_MIN_FEEDBACK};
use crate::models::store as models;
use crate::settings::store as settings;

/// How often models are looked at.
const EVERY: Duration = Duration::from_secs(60 * 60);

/// The questions of the last week, at most this many of the newest, are
/// compared with the examples. A change that lasts alerts again after a
/// week.
const SAMPLE: usize = 2000;
const WEEK: chrono::Duration = chrono::Duration::days(7);

/// How a model was set to learn again.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Relearning {
    /// The training run queued.
    pub job: String,
    /// What it learns from, for people.
    pub from: LearnsFrom,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LearnsFrom {
    /// This many rows, fetched again from its database or storage.
    Fetched(i64),
    /// Its examples, with this many checked answers added.
    Checked(i64),
}

/// A future on this core.
pub type Local<'a, T> = Pin<Box<dyn Future<Output = T> + 'a>>;

/// Teaches a model again when an alert about it fires, with no person
/// there: the way in to teaching for the checks, so they can be tested
/// without it. [`crate::again::Again`] is the real one.
pub trait Relearn {
    /// Queues a pass for `m`; `why` is what the alert found, for the
    /// pass's note. The error is what to tell its owners.
    fn relearn<'a>(
        &'a self,
        m: &'a tables::MlModel,
        why: &'a str,
    ) -> Local<'a, Result<Relearning, Error>>;
}

/// Takes the table out of a photo table's ZIP, or none when it can't be
/// read. The training crate reads such archives.
pub type PhotoTable = fn(&[u8]) -> Option<Vec<u8>>;

/// What the checks read and tell.
#[derive(Clone)]
pub struct Checks {
    db: Database,
    /// The data folder, where the examples are.
    data: String,
    notifier: Option<Notifier>,
    teach: Rc<dyn Relearn>,
    photo_table: PhotoTable,
}

impl Checks {
    pub fn new(
        db: Database,
        data: String,
        notifier: Option<Notifier>,
        teach: Rc<dyn Relearn>,
        photo_table: PhotoTable,
    ) -> Checks {
        Checks {
            db,
            data,
            notifier,
            teach,
            photo_table,
        }
    }

    /// Looks at every model each hour until it is time to stop; the first look
    /// comes an hour in.
    pub async fn run(self, stop: Stop) {
        let mut every = Every::new(EVERY);
        while every.beat(&stop).await {
            let now = Utc::now();
            for (what, done) in [
                ("quality: check", stop.or(self.quality(now)).await),
                ("data: check", stop.or(self.questions(now)).await),
            ] {
                match done {
                    Some(Ok(())) => {}
                    Some(Err(e)) => log::error(what, &[("error", e.message.as_str().into())]),
                    None => return,
                }
            }
        }
    }

    async fn db(&self) -> Result<AsyncPgDb, Error> {
        self.db
            .get()
            .await
            .map_err(|e| crate::auth::internal("database", e))
    }

    /// Alerts about each model that gets clearly fewer answers right than
    /// when it was trained, at most once a day for each.
    pub async fn quality(&self, now: DateTime<Utc>) -> Result<(), Error> {
        let db = self.db().await?;
        let mut per: BTreeMap<String, Vec<tables::AnswerDay>> = BTreeMap::new();
        for d in answers::days(&db, now - WEEK).await? {
            per.entry(d.model_id.clone()).or_default().push(d);
        }
        let today = models::day(now).format("%Y-%m-%d").to_string();
        for (id, days) in per {
            let q = week(&days, now);
            if q.feedback < QUALITY_MIN_FEEDBACK {
                continue;
            }
            let Ok(Some(m)) = models::model(&db, &id).await else {
                continue;
            };
            if !q.dropped(m.accuracy) {
                continue;
            }
            let key = format!("quality_alert:{id}");
            if settings::get(&db, None, &key).await.ok().as_ref() == Some(&today) {
                continue;
            }
            settings::set(&db, None, &key, &today).await?;
            self.dropped(&db, &m, &q, now).await;
        }
        Ok(())
    }

    /// Tells that `m` gets fewer answers right.
    async fn dropped(&self, db: &AsyncPgDb, m: &tables::MlModel, q: &Week, now: DateTime<Utc>) {
        let (live, trained) = (q.accuracy() * 100.0, m.accuracy * 100.0);
        let why = format!(
            "it got {live:.0}% right in the last week, against {trained:.0}% when it was trained."
        );
        let taught = self.retrain(db, m, &why, now).await;
        if let Some(n) = &self.notifier {
            let next = taught.as_ref().map_or(
                "Look at its versions on the model's page, or teach it again with newer examples.",
                |t| t.said.as_str(),
            );
            let body = format!(
                "{} got {live:.0}% of the last week's answers right, by the feedback apps sent on {} of them. It got {trained:.0}% right when it was trained.\n\n{next}",
                m.name, q.feedback
            );
            n.notify(&format!("Accuracy dropped: {}", m.name), &body)
                .await;
        }
        let mut event = vec![
            ("model", model_json(m)),
            (
                "week",
                Json::map(vec![
                    ("answers", Json::Int(q.answers)),
                    ("feedback", Json::Int(q.feedback)),
                    ("accuracy", Json::Float(q.accuracy())),
                ]),
            ),
            ("accuracy", Json::Float(m.accuracy)),
        ];
        event.extend(taught.map(|t| ("retrain", t.json())));
        emit_in(db, team(m), "model.accuracy_dropped", event).await;
        log::warn(
            "model accuracy dropped",
            &[
                ("model_id", (&m.id).into()),
                ("week_accuracy", q.accuracy().into()),
                ("trained_accuracy", m.accuracy.into()),
                ("feedback", q.feedback.into()),
            ],
        );
    }

    /// Compares the questions each model of a table, photos or sounds was
    /// asked in the last week with the examples its live version learned from,
    /// and keeps the result for the model's page. What changed a lot alerts
    /// once, and again after a week if it lasts. It needs no feedback.
    pub async fn questions(&self, now: DateTime<Utc>) -> Result<(), Error> {
        let db = self.db().await?;
        let days = answers::days(&db, now - WEEK).await?;
        let mut ids: Vec<&String> = days.iter().map(|d| &d.model_id).collect();
        ids.sort_unstable();
        ids.dedup();
        for id in ids {
            if let Err(e) = self.questions_of(&db, id, now).await {
                log::warn(
                    "data check",
                    &[
                        ("model_id", id.into()),
                        ("error", e.message.as_str().into()),
                    ],
                );
            }
        }
        Ok(())
    }

    async fn questions_of(
        &self,
        db: &AsyncPgDb,
        id: &str,
        now: DateTime<Utc>,
    ) -> Result<(), Error> {
        let Ok(Some(m)) = models::model(db, id).await else {
            return Ok(()); // deleted since
        };
        let table = m.columns.as_array().is_some_and(|c| !c.is_empty());
        if !table && seen_by(&m).is_none() {
            return Ok(());
        }
        let last = models::data_check(db, id).await?;
        let (alert_time, alert_columns) = last
            .as_ref()
            .map(|d| (d.alert_time, d.alert_columns.clone()))
            .unwrap_or_default();
        let mut base = match &last {
            Some(d) if d.version_id == m.version_id => Examples::from(&d.baseline),
            // First check, or another version went live.
            _ => self.baseline(db, &m).await,
        };
        let has = |of: &str| base.told.iter().any(|t| t.of == of);
        if (has(looks::PHOTO) || has(looks::SOUND)) && !has(looks::ANSWERS) {
            let first = answers::sure(db, id, &m.version_id, None, looks::FIRST).await?;
            base.told.extend(looks::first(surely(first)));
        }
        let mut d = tables::DataCheck {
            model_id: id.to_owned(),
            version_id: m.version_id.clone(),
            baseline: base.json(),
            check_time: now,
            questions: 0,
            changes: serde_json::json!([]),
            alert_time,
            alert_columns,
        };
        let (asked, changes) = self.compared(db, &m, base, now - WEEK).await?;
        d.questions = i64::try_from(asked).unwrap_or(i64::MAX);
        d.changes = drift::changes_json(&changes);
        let quiet = changes.is_empty();
        let big: Vec<Change> = changes.into_iter().filter(|c| c.a_lot).collect();
        let mut alert = false;
        if quiet {
            // Back to normal: the next change alerts again.
            d.alert_columns = Vec::new();
        } else if !big.is_empty() {
            let fresh = big.iter().any(|c| !d.alert_columns.contains(&c.column));
            alert = fresh || d.alert_time.is_none_or(|t| now - t >= WEEK);
            if alert {
                d.alert_time = Some(now);
                d.alert_columns = big.iter().map(|c| c.column.clone()).collect();
            }
        }
        let asked = d.questions;
        answers::save_check(db, d).await?;
        if alert {
            self.changed(db, &m, asked, &big, now).await;
        }
        Ok(())
    }

    /// What changed in the questions since a time, the biggest change first,
    /// and how many there were.
    async fn compared(
        &self,
        db: &AsyncPgDb,
        m: &tables::MlModel,
        base: Examples,
        since: DateTime<Utc>,
    ) -> Result<(usize, Vec<Change>), Error> {
        let (id, version) = (&m.id, &m.version_id);
        let (mut most, mut changes) = (0, Vec::new());
        if !base.columns.is_empty() {
            let asked = answers::questions(db, id, version, since, SAMPLE).await?;
            most = asked.len();
            let size = asked.len().saturating_mul(base.columns.len());
            let size = size.saturating_mul(16);
            changes = files::work(size, move || drift::compare(&base.columns, &asked)).await;
        }
        for told in base.told {
            let asked = if told.of == looks::ANSWERS {
                surely(answers::sure(db, id, version, Some(since), SAMPLE).await?)
            } else {
                let kept = answers::looks(db, id, version, since, SAMPLE).await?;
                let numbers = |(answer, v)| Some((answer, told.of_answer(&v)?));
                kept.into_iter().filter_map(numbers).collect()
            };
            most = most.max(asked.len());
            let size = (asked.len() + told.each.len()).saturating_mul(64);
            changes.extend(files::work(size, move || told.compare(&asked)).await);
        }
        changes.sort_by(|a, b| b.score.total_cmp(&a.score));
        Ok((most, changes))
    }

    /// What the examples of `m`'s live version look like, or nothing when
    /// they can't be read: an uploaded model, or its examples are gone.
    async fn baseline(&self, db: &AsyncPgDb, m: &tables::MlModel) -> Examples {
        if m.job_id.is_empty() {
            return Examples::default();
        }
        let Ok(Some(j)) = models::job(db, &m.job_id).await else {
            return Examples::default();
        };
        let Ok(Some(ds)) = datasets::get(db, &j.dataset_id).await else {
            return Examples::default();
        };
        let (table, seen) = match ds.kind {
            TABLE => (true, None),
            PHOTO_TABLE => (true, seen_by(m)),
            PHOTOS | SOUNDS => (false, seen_by(m)),
            _ => return Examples::default(),
        };
        let Ok(b) = files::examples(file_path(&self.data, &ds)).await else {
            return Examples::default();
        };
        let (columns, labels) = (fixes::columns(&m.columns), m.labels.clone());
        let shown = Shown::of(m.shown);
        let (photos, photo_table) = (ds.kind == PHOTO_TABLE, self.photo_table);
        // Photos take much longer to look at than their bytes to read.
        let size = if seen.is_some() { usize::MAX } else { b.len() };
        let done = files::work(size, move || {
            let mut base = Examples::default();
            if let Some(a) = seen {
                let photo = columns.iter().find(|c| c.kind == schema::PHOTO);
                let beside = photo.filter(|_| table).map(|c| looks::Beside {
                    answer: ds.target.clone(),
                    photo: c.name.clone(),
                });
                let told = looks::examples(a, shown, b.bytes(), &labels, beside.as_ref())?;
                base.told.extend(told);
            }
            if table {
                let inside =
                    photos.then(|| photo_table(b.bytes()).ok_or("its photos' table can't be read"));
                let inside = inside.transpose()?;
                let table = inside.as_deref().unwrap_or(b.bytes());
                base.columns = drift::baseline(table, &ds.target, &columns)?;
            }
            Ok(base)
        })
        .await;
        done.unwrap_or_else(|e: String| {
            log::warn(
                "data check: couldn't read the examples",
                &[("model_id", (&m.id).into()), ("error", e.into())],
            );
            Examples::default()
        })
    }

    /// Tells that `m`'s questions changed.
    async fn changed(
        &self,
        db: &AsyncPgDb,
        m: &tables::MlModel,
        asked: i64,
        big: &[Change],
        now: DateTime<Utc>,
    ) {
        // Less sure of its answers, with nothing odd about what it was asked.
        let unsure = big.iter().all(|c| c.of == looks::ANSWERS);
        let why = match unsure {
            true => "it is less sure of its answers than it was at first.".to_owned(),
            false => format!(
                "the questions it gets look different from what it learned from, in {}.",
                columns_said(big)
            ),
        };
        let taught = self.retrain(db, m, &why, now).await;
        if let Some(n) = &self.notifier {
            let is = |of: &str| big.iter().any(|c| c.of == of);
            let (what, look) = match (is(looks::PHOTO), is(looks::SOUND)) {
                (true, _) => ("photos", "Check the camera, its lens and the light, and that the app asking sends what it used to"),
                (_, true) => ("sounds", "Check the microphone, and that the app asking sends what it used to"),
                _ => ("questions", "Check that the app asking sends what it used to"),
            };
            let next = match &taught {
                Some(t) => format!("{look}. {}", t.said),
                None => format!("{look}, or teach the model again with newer examples."),
            };
            let lines: Vec<String> = big
                .iter()
                .map(|c| match c.of.as_str() {
                    "" => format!("- {}: {}", c.column, c.summary),
                    _ => format!("- {}", c.summary),
                })
                .collect();
            let (title, head) = match unsure {
                true => (
                    "Less sure of its answers",
                    format!("{} was asked {asked} questions in the last week, and something about them is new to it:", m.name),
                ),
                false => (
                    "Questions look different",
                    format!("The last {asked} {what} sent to {} look different from the examples it learned from:", m.name),
                ),
            };
            let body = format!(
                "{head}\n\n{}\n\nIts answers may be less reliable. {next}",
                lines.join("\n")
            );
            n.notify(&format!("{title}: {}", m.name), &body).await;
        }
        let columns = big
            .iter()
            .map(|c| {
                Json::map(vec![
                    ("column", Json::str(&c.column)),
                    ("score", Json::Float(c.score)),
                    ("summary", Json::str(&c.summary)),
                ])
            })
            .collect();
        let mut event = vec![
            ("model", model_json(m)),
            ("questions", Json::Int(asked)),
            ("columns", Json::Array(columns)),
        ];
        event.extend(taught.map(|t| ("retrain", t.json())));
        emit_in(db, team(m), "model.data_changed", event).await;
        log::warn(
            "model questions changed",
            &[
                ("model_id", (&m.id).into()),
                ("columns", big.len().into()),
                ("questions", asked.into()),
            ],
        );
    }

    /// Teaches `m` again on its own after an alert, when it is set to and
    /// hasn't been in the last week, and says what it did. The pass goes live
    /// only if it does at least as well, as every pass that continues a model.
    async fn retrain(
        &self,
        db: &AsyncPgDb,
        m: &tables::MlModel,
        why: &str,
        now: DateTime<Utc>,
    ) -> Option<Taught> {
        if !m.retrain_on_alert {
            return None;
        }
        let key = format!("auto_retrain:{}", m.id);
        let last = settings::get(db, None, &key).await.unwrap_or_default();
        if let Ok(at) = DateTime::parse_from_rfc3339(&last) {
            if now.signed_duration_since(at) < WEEK {
                return Some(Taught {
                    said: format!(
                        "It was taught again on its own on {}, so it waits a week from then before it is again.",
                        at.format("%-d %B")
                    ),
                    job: String::new(),
                });
            }
        }
        let r = match self.teach.relearn(m, why).await {
            Ok(r) => r,
            Err(e) => {
                log::warn(
                    "retrain on alert",
                    &[
                        ("model_id", (&m.id).into()),
                        ("error", e.message.as_str().into()),
                    ],
                );
                let msg = if e.is(Code::INTERNAL) {
                    "it couldn't start"
                } else {
                    &e.message
                };
                return Some(Taught {
                    said: format!(
                        "It is set to be taught again on its own, but couldn't be: {msg}"
                    ),
                    job: String::new(),
                });
            }
        };
        let when = now.to_rfc3339_opts(SecondsFormat::Secs, true);
        if let Err(e) = settings::set(db, None, &key, &when).await {
            log::warn(
                "retrain on alert: keep when",
                &[
                    ("model_id", (&m.id).into()),
                    ("error", e.message.as_str().into()),
                ],
            );
        }
        let how = match r.from {
            LearnsFrom::Fetched(rows) => format!("from its {rows} rows fetched just now"),
            LearnsFrom::Checked(rows) => {
                format!("with {rows} checked answers added to its examples")
            }
        };
        Some(Taught {
            said: format!(
                "It is being taught again on its own, {how}. The new version goes live only if it does at least as well."
            ),
            job: r.job,
        })
    }
}

/// What an alert says of teaching the model again on its own.
struct Taught {
    said: String,
    /// The run it started, or "".
    job: String,
}

impl Taught {
    fn json(&self) -> Json {
        Json::map(vec![
            ("job_id", Json::str(&self.job)),
            ("note", Json::str(&self.said)),
        ])
    }
}

fn team(m: &tables::MlModel) -> &str {
    m.team_id.as_deref().unwrap_or("")
}

fn model_json(m: &tables::MlModel) -> Json {
    Json::map(vec![
        ("id", Json::str(&m.id)),
        ("name", Json::str(&m.name)),
        ("architecture", Json::str(&m.architecture)),
        ("version_id", Json::str(&m.version_id)),
    ])
}

/// What the examples a model learned from look like: the columns of a table, and
/// what is told of photos, sounds and its own first answers.
#[derive(Default)]
struct Examples {
    columns: Vec<Shape>,
    told: Vec<Told>,
}

impl Examples {
    /// As a data check keeps them.
    fn from(v: &Value) -> Examples {
        Examples {
            columns: drift::shapes_from(v),
            told: Told::all_from(v),
        }
    }

    fn json(&self) -> Value {
        let mut all = drift::shapes_json(&self.columns);
        if let Some(all) = all.as_array_mut() {
            all.extend(self.told.iter().map(Told::json));
        }
        all
    }
}

/// How sure each answer was, as it is compared.
fn surely(answers: Vec<(String, f64)>) -> Vec<(String, Vec<f64>)> {
    let one = |(answer, c)| (answer, looks::sure(c));
    answers.into_iter().map(one).collect()
}

/// The kind of `m`, when what it is asked about is photos or sounds.
fn seen_by(m: &tables::MlModel) -> Option<&'static Architecture> {
    mimir_arch::lookup(&m.architecture).filter(|a| !mimir_arch::looks::told(a).is_empty())
}

/// What changed, for a sentence.
fn columns_said(big: &[Change]) -> String {
    match big {
        [] => String::new(),
        [one] => looks::called(one),
        [first @ .., last] => {
            let first: Vec<String> = first.iter().map(looks::called).collect();
            format!("{} and {}", first.join(", "), looks::called(last))
        }
    }
}
