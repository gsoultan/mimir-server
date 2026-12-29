// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Asking order forecasts and models from a history about the rows of a table,
//! as a solution's questions do.
//!
//! A row only says who it is about. What the models are asked is worked
//! out from the forecast's own history as of today, the same way its
//! examples were, so a forecast made ready holds that whole history. A
//! [`Histories`] shares it between the cores and keeps it for a few
//! minutes, so that an app asking about a few rows at a time doesn't read
//! it again each time.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use kakarot::Error;
use kinetio::sync::oneshot;
use mimir_arch::ask::{encode, Files};
use mimir_runtime::{Answer, Cancel};
use mimir_store as tables;
use mimir_visits::plan::{Fields, Ranker};
use mimir_visits::teach::{COL_CUSTOMER, COL_SNAPSHOT};
use stormbreaker::driver::postgres::AsyncPgDb;

use super::forecast::History;
use super::making::{ranker, CHUNK};
use super::service::{from_history, ready, Visits};
use super::teaching::{QUESTION_AMOUNT, QUESTION_CHANCE};
use super::{daysoff, example, records, store};
use crate::asking::{problem, Cells, Engine, Fault, Ready, Shelf};
use crate::files;
use crate::solutions::plan::suggest;

/// How many days ahead a question asks about, unless the forecast says.
const QUESTION_DAYS: i64 = 30;
/// How long a forecast made ready is kept.
const FRESH: Duration = Duration::from_secs(5 * 60);
/// The most forecasts kept ready; past it, it starts again empty.
const MOST: usize = 16;

/// What an order forecast answers: what a customer is expected to order,
/// the chance times the amount, then both and why.
const FORECAST_COLUMNS: [&str; 5] = ["expected", "chance", "amount", "why", "problem"];
/// What a model that answers one number does: the number and why.
const SINGLE_COLUMNS: [&str; 3] = ["predicted", "why", "problem"];

const STOPPED: &str = "stopped";
const NO_ANSWER: &str = "the model couldn't answer";

/// What a forecast knows people, or whatever it is about, by.
enum Known {
    /// Its orders and visits, by the customer's id.
    Orders(Box<History>),
    /// The records of a model from a history, by its own ids.
    Records(Box<records::History>),
}

/// A model of a forecast, and how its answers are read; or why it can't
/// be asked, for people.
struct Model {
    id: String,
    reads: Result<Ranker, String>,
}

/// The models of a forecast: which question they answer.
enum Asks<T> {
    /// Whether they order, or whatever else is a yes.
    Chance(T),
    /// How much, or how many.
    Amount(T),
    Both {
        chance: T,
        amount: T,
    },
}

/// A forecast made ready to be asked.
pub struct ReadyForecast {
    ahead: i64,
    known: Known,
    models: Asks<Model>,
}

/// Whoever has it last lets go of every order in it, which may be a core that
/// has others waiting.
impl Drop for ReadyForecast {
    fn drop(&mut self) {
        let empty = Known::Orders(Box::default());
        files::let_go(std::mem::replace(&mut self.known, empty));
    }
}

struct Kept {
    forecast: Arc<ReadyForecast>,
    taught: Option<DateTime<Utc>>,
    at: Instant,
}

/// What a forecast's loading came to.
type Loaded = Result<Arc<ReadyForecast>, String>;
/// A forecast as it was taught.
type Key = (String, Option<DateTime<Utc>>);

/// The forecasts made ready a moment ago, shared by all cores. At most 16 stay
/// in memory, for five minutes, and those who need the same one at once wait
/// for one reading of its history.
#[derive(Default)]
pub struct Histories {
    kept: Mutex<HashMap<String, Kept>>,
    loading: Mutex<HashMap<Key, Vec<oneshot::Sender<Loaded>>>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A loading going on. Whoever waits for it hears what it came to, or
/// that nobody is loading any more when it was given up.
struct Loading<'a> {
    all: &'a Histories,
    key: Key,
}

impl Loading<'_> {
    fn done(&self, came: &Loaded) {
        for w in lock(&self.all.loading)
            .remove(&self.key)
            .into_iter()
            .flatten()
        {
            let _ = w.send(came.clone());
        }
    }
}

impl Drop for Loading<'_> {
    fn drop(&mut self) {
        // Dropped, the senders wake whoever waits on them.
        let waiting = lock(&self.all.loading).remove(&self.key);
        drop(waiting);
    }
}

impl Histories {
    /// `fc` ready to be asked, from a moment ago or made now; or why it
    /// can't be, for people. The caller checks whose it is.
    pub async fn get(&self, visits: &Visits, fc: &tables::VisitForecast) -> Loaded {
        let key = (fc.id.clone(), fc.taught_at);
        loop {
            if let Some(f) = self.fresh(&key) {
                return Ok(f);
            }
            if let Some(going) = self.going(&key) {
                if let Ok(came) = going.await {
                    return came;
                }
                continue; // whoever was loading it left
            }
            let loading = Loading { all: self, key };
            let came = visits.ready_to_ask(fc.clone()).await.map(Arc::new);
            if let Ok(f) = &came {
                self.keep(fc, f.clone());
            }
            loading.done(&came);
            return came;
        }
    }

    fn fresh(&self, (id, taught): &Key) -> Option<Arc<ReadyForecast>> {
        let kept = lock(&self.kept);
        let k = kept.get(id)?;
        (k.taught == *taught && k.at.elapsed() < FRESH).then(|| k.forecast.clone())
    }

    /// What the loading of this forecast that is going on will come to;
    /// `None` when there was none, which marks one as begun.
    fn going(&self, key: &Key) -> Option<oneshot::Receiver<Loaded>> {
        let mut loading = lock(&self.loading);
        if let Some(waiting) = loading.get_mut(key) {
            let (tx, rx) = oneshot::channel();
            waiting.push(tx);
            return Some(rx);
        }
        loading.insert(key.clone(), Vec::new());
        None
    }

    /// Keeps a forecast, dropping those that are no longer fresh so that
    /// their histories don't stay in memory until the next one is kept.
    fn keep(&self, fc: &tables::VisitForecast, forecast: Arc<ReadyForecast>) {
        let mut kept = lock(&self.kept);
        kept.retain(|_, k| k.at.elapsed() < FRESH);
        if kept.len() >= MOST {
            kept.clear();
        }
        let k = Kept {
            forecast,
            taught: fc.taught_at,
            at: Instant::now(),
        };
        kept.insert(fc.id.clone(), k);
    }
}

impl Visits {
    /// Go's `planForecastOf`, for asking: the forecast's models in use and
    /// its history read fresh; or why it can't be asked, for people.
    async fn ready_to_ask(&self, fc: tables::VisitForecast) -> Result<ReadyForecast, String> {
        let db = self.db().await.map_err(|e| e.message)?;
        let fc = self.settle(&db, fc).await;
        let single = !fc.question.is_empty();
        if !ready(&fc) {
            return Err(if single || from_history(&fc) {
                format!(
                    "{} isn't taught yet. Teach it, and use it once its model is made.",
                    fc.name
                )
            } else {
                format!("The visit forecast {} isn't taught yet. Teach it, and plan once both of its models are made.", fc.name)
            });
        }
        let customs = crate::datasets::store::customs(&db)
            .await
            .map_err(|e| e.message)?;
        let model = async |id: &str| {
            let row = store::model(&db, id).await;
            let m = row.map_err(|e| e.message)?.ok_or_else(|| {
                if single {
                    format!("The model {} was deleted. Teach it again.", fc.name)
                } else {
                    format!(
                        "A model of the visit forecast {} was deleted. Teach it again.",
                        fc.name
                    )
                }
            })?;
            Ok::<_, String>(Model {
                reads: ranker(&m, &customs),
                id: m.id,
            })
        };
        let models = match fc.question.as_str() {
            QUESTION_CHANCE => Asks::Chance(model(&fc.chance_model_id).await?),
            QUESTION_AMOUNT => Asks::Amount(model(&fc.amount_model_id).await?),
            _ => Asks::Both {
                chance: model(&fc.chance_model_id).await?,
                amount: model(&fc.amount_model_id).await?,
            },
        };
        // The history is read here or nowhere.
        if from_history(&fc) {
            let read = self.model_history(&fc).await;
            let (h, _) = read.map_err(|e| e.message)??;
            return Ok(ReadyForecast {
                ahead: h.spec.question.ahead,
                known: Known::Records(Box::new(h)),
                models,
            });
        }
        let read = self.forecast_history(&fc).await;
        Ok(ReadyForecast {
            ahead: if single { fc.ahead_days } else { 0 },
            known: Known::Orders(Box::new(read.map_err(|e| e.message)??)),
            models,
        })
    }
}

fn matched<'a>(matches: &'a [(String, String)], want: &'a str) -> &'a str {
    matches
        .iter()
        .find(|(to, from)| to == want && !from.is_empty())
        .map_or(want, |(_, from)| from)
}

/// The table's column for each of the columns `who` that name what a model
/// from a history answers about: the one matched to it, the one with its name,
/// or one with a name like it that no other took. The error is the first with
/// none.
fn ids_in(
    who: &[String],
    matches: &[(String, String)],
    known: &[String],
) -> Result<Vec<usize>, String> {
    let mut left = known.to_vec();
    let mut take = |at: Option<usize>| {
        if let Some(c) = at.and_then(|at| left.get_mut(at)) {
            c.clear();
        }
        at
    };
    let mut ids: Vec<Option<usize>> = Vec::with_capacity(who.len());
    for w in who {
        let name = matched(matches, w);
        ids.push(take(known.iter().position(|k| k == name)));
    }
    let mut out = Vec::with_capacity(who.len());
    for (w, id) in who.iter().zip(ids) {
        let id = id.or_else(|| {
            let like = suggest(&left, w);
            let at = left.iter().position(|k| !like.is_empty() && *k == like)?;
            if let Some(c) = left.get_mut(at) {
                c.clear();
            }
            Some(at)
        });
        out.push(id.ok_or_else(|| w.clone())?);
    }
    Ok(out)
}

impl ReadyForecast {
    /// Readies the forecast for rows with the columns `known`; `matches` says
    /// which column holds an id under another name. The error, for people,
    /// starts with `label`, the question's name.
    pub fn asker(
        self: &Arc<Self>,
        label: &str,
        known: &[String],
        matches: &[(String, String)],
    ) -> Result<ForecastAsker, String> {
        self.asker_on(example::today(), label, known, matches)
    }

    /// [`ReadyForecast::asker`] for a day other than today, counted from
    /// 1 January 1970.
    pub fn asker_on(
        self: &Arc<Self>,
        today: i64,
        label: &str,
        known: &[String],
        matches: &[(String, String)],
    ) -> Result<ForecastAsker, String> {
        let (who, ids) = match &self.known {
            Known::Records(h) => {
                let who = h.spec.who();
                let ids = ids_in(&who, matches, known).map_err(|missing| {
                    format!(
                        "{label}: pick the column with the {missing}; the model knows them by it."
                    )
                })?;
                (who, ids)
            }
            Known::Orders(_) => {
                let at = |name: &str| known.iter().position(|k| k == name);
                let id = at(matched(matches, COL_CUSTOMER))
                    .or_else(|| at(&suggest(known, COL_CUSTOMER)))
                    .ok_or_else(|| format!("{label}: pick the column with the customer id; the forecast knows customers by it."))?;
                (vec!["customer id".to_owned()], vec![id])
            }
        };
        let models = match &self.models {
            Asks::Chance(m) | Asks::Amount(m) => vec![m],
            Asks::Both { chance, amount } => vec![chance, amount],
        };
        for m in models {
            if let Err(why) = &m.reads {
                return Err(format!("{label}: {why}"));
            }
        }
        let added: &[&str] = match self.models {
            Asks::Both { .. } => &FORECAST_COLUMNS,
            _ => &SINGLE_COLUMNS,
        };
        Ok(ForecastAsker {
            forecast: self.clone(),
            models: RefCell::default(),
            added: added.iter().map(|&c| c.to_owned()).collect(),
            ids,
            who,
            today,
        })
    }

    /// What the forecast knows of whoever has these ids, as of `today`.
    fn about(&self, who: &[String], today: i64) -> Seen {
        match &self.known {
            Known::Records(h) => {
                let (fields, why) = h.at(today, who);
                Seen {
                    fields,
                    why,
                    usual: 0.0,
                    boost: 1.0,
                }
            }
            Known::Orders(h) => {
                let id = who.first().map_or("", String::as_str);
                let o = h.outlook(id, today, self.window());
                let mut fields = o.features.map();
                fields.insert(COL_SNAPSHOT.to_owned(), daysoff::date(today));
                Seen {
                    fields,
                    why: o.reason,
                    usual: o.features.avg_amount.round(),
                    boost: o.boost,
                }
            }
        }
    }

    /// How many days ahead a question asks about.
    fn window(&self) -> i64 {
        match self.ahead {
            0 => QUESTION_DAYS,
            n => n,
        }
    }

    /// The columns of `known` the model reads, with how many days ahead an
    /// order forecast is asked about.
    fn question(&self, reads: &Ranker, known: &Fields) -> Fields {
        let known: Fields = known
            .iter()
            .filter(|(k, _)| reads.reads(k))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        match self.known {
            Known::Orders(_) => reads.question(known, self.window()),
            Known::Records(_) => known,
        }
    }
}

/// What a forecast knows of one row.
struct Seen {
    /// The columns its models read.
    fields: Fields,
    /// Its recent past, in a few words.
    why: String,
    /// What they usually order, and how much less they may as they are
    /// falling away.
    usual: f64,
    boost: f64,
}

/// Who a row is about: its ids, or the first it has none of.
type Who = Result<Vec<String>, String>;

/// The models of a forecast to be asked; none for one that is gone since the
/// forecast was made ready.
type Models = Rc<Asks<Option<Rc<Ready>>>>;

/// Asks a forecast about rows of the table it was made for.
pub struct ForecastAsker {
    forecast: Arc<ReadyForecast>,
    /// Its models, once they are read: the same ones for all rows, also while
    /// the database is away.
    models: RefCell<Option<Models>>,
    /// The columns its answers fill, the answer first; the last says why a
    /// row wasn't answered.
    pub added: Vec<String>,
    /// The columns of a row it asks by.
    pub ids: Vec<usize>,
    /// What those hold, for a row that has none.
    who: Vec<String>,
    today: i64,
}

/// What a model said about one row.
enum Said {
    Answer(Answer),
    /// The question makes no sense to it.
    Unread,
    Nothing,
    Stopped,
}

impl ForecastAsker {
    /// The answers about rows, in their order; "stopped" for those left
    /// when `stop` says so.
    pub async fn ask<R: AsRef<[String]>>(
        &self,
        engine: &Engine,
        shelf: &Shelf,
        db: &AsyncPgDb,
        rows: &[R],
        stop: &Cancel,
    ) -> Vec<Cells> {
        let mut out = Vec::with_capacity(rows.len());
        let Ok(models) = self.models(shelf, db).await else {
            // The database can't say. The next rows look again.
            out.extend(rows.iter().map(|_| self.problem(self.no_answer())));
            return out;
        };
        for some in rows.chunks(CHUNK) {
            if stop.is_cancelled() {
                out.extend(some.iter().map(|_| self.problem(STOPPED)));
                continue;
            }
            self.ask_some(engine, &models, some, stop, &mut out).await;
        }
        out
    }

    async fn models(&self, shelf: &Shelf, db: &AsyncPgDb) -> Result<Models, Error> {
        if let Some(models) = &*self.models.borrow() {
            return Ok(models.clone());
        }
        let ready = async |m: &Model| {
            let kept = shelf.get(db, &m.id).await?;
            Ok::<_, Error>(kept.and_then(|s| s.ready.clone()))
        };
        let models = Rc::new(match &self.forecast.models {
            Asks::Chance(m) => Asks::Chance(ready(m).await?),
            Asks::Amount(m) => Asks::Amount(ready(m).await?),
            Asks::Both { chance, amount } => Asks::Both {
                chance: ready(chance).await?,
                amount: ready(amount).await?,
            },
        });
        *self.models.borrow_mut() = Some(models.clone());
        Ok(models)
    }

    /// Asks about some of the rows: who they are about and what is known
    /// of them is worked out away from the core.
    async fn ask_some<R: AsRef<[String]>>(
        &self,
        engine: &Engine,
        models: &Asks<Option<Rc<Ready>>>,
        rows: &[R],
        stop: &Cancel,
        out: &mut Vec<Cells>,
    ) {
        let who: Vec<Who> = rows.iter().map(|r| self.who_in(r.as_ref())).collect();
        let (f, today) = (self.forecast.clone(), self.today);
        let seen = files::aside(move || {
            let about = |w: Who| w.map(|w| f.about(&w, today));
            who.into_iter().map(about).collect::<Vec<_>>()
        });
        let seen: Vec<Result<Seen, String>> = seen.await;
        let known: Vec<&Seen> = seen.iter().filter_map(|s| s.as_ref().ok()).collect();
        let answers = match (models, &self.forecast.models) {
            (Asks::Chance(r), Asks::Chance(m)) | (Asks::Amount(r), Asks::Amount(m)) => {
                self.say(engine, r.as_deref(), m, &known, stop).await
            }
            (
                Asks::Both { chance, amount },
                Asks::Both {
                    chance: c,
                    amount: a,
                },
            ) => {
                let chances = self.say(engine, chance.as_deref(), c, &known, stop).await;
                let amounts = self.say(engine, amount.as_deref(), a, &known, stop).await;
                let mut answers = Vec::with_capacity(known.len());
                for ((s, c), a) in known.iter().zip(chances).zip(amounts) {
                    answers.push(self.expected(s, &c, &a, stop));
                }
                return self.fill(&seen, answers.into_iter(), out);
            }
            _ => Vec::new(),
        };
        let cells = known.iter().zip(answers).map(|(s, a)| self.single(s, &a));
        self.fill(&seen, cells.collect::<Vec<_>>().into_iter(), out);
    }

    /// Puts the answers where their rows are, and why where a row has none.
    fn fill(
        &self,
        seen: &[Result<Seen, String>],
        mut answers: impl Iterator<Item = Cells>,
        out: &mut Vec<Cells>,
    ) {
        out.extend(seen.iter().map(|s| match s {
            Ok(_) => answers.next().unwrap_or_else(|| self.problem(NO_ANSWER)),
            Err(missing) => self.problem(format!("no {missing}")),
        }));
    }

    fn who_in(&self, row: &[String]) -> Who {
        let mut out = Vec::with_capacity(self.ids.len());
        for (&id, what) in self.ids.iter().zip(&self.who) {
            match row.get(id).map(|c| c.trim()) {
                Some(v) if !v.is_empty() => out.push(v.to_owned()),
                _ => return Err(what.clone()),
            }
        }
        Ok(out)
    }

    /// What a model says about each of `known`. One that is gone since the
    /// forecast was made ready says nothing.
    async fn say(
        &self,
        engine: &Engine,
        ready: Option<&Ready>,
        model: &Model,
        known: &[&Seen],
        stop: &Cancel,
    ) -> Vec<Said> {
        let (Some(m), Ok(reads)) = (ready, &model.reads) else {
            return known.iter().map(|_| Said::Nothing).collect();
        };
        let mut out: Vec<Said> = Vec::with_capacity(known.len());
        let (mut inputs, mut asked) = (Vec::with_capacity(known.len()), Vec::new());
        for (i, s) in known.iter().enumerate() {
            let q = self.forecast.question(reads, &s.fields);
            match encode(&m.kind, &m.columns, &m.features, &q, Files::default()) {
                Ok(x) => {
                    inputs.push(x);
                    asked.push(i);
                    out.push(Said::Nothing);
                }
                Err(_) => out.push(Said::Unread),
            }
        }
        let answers = engine.answer_all(m, inputs, stop).await;
        for (i, a) in asked.into_iter().zip(answers) {
            if let Some(o) = out.get_mut(i) {
                *o = said(a, stop);
            }
        }
        out
    }

    /// The answer of a model that gives one number.
    fn single(&self, s: &Seen, a: &Said) -> Cells {
        let from_records = matches!(self.forecast.known, Known::Records(_));
        let a = match a {
            Said::Answer(a) => a,
            Said::Stopped => return self.problem(STOPPED),
            Said::Unread if from_records => return self.problem("the model couldn't read it"),
            Said::Unread | Said::Nothing => return self.problem(self.no_answer()),
        };
        let cell = match &self.forecast.models {
            Asks::Amount(_) if from_records => a.output.first().and_then(|&v| {
                let v = f64::from(v);
                v.is_finite().then(|| amount(v.max(0.0)))
            }),
            Asks::Amount(_) => a
                .output
                .first()
                .map(|&v| amount(sum(f64::from(v)).unwrap_or(s.usual))),
            Asks::Chance(m) | Asks::Both { chance: m, .. } => {
                chance(m, a).map(|p| format!("{p:.4}"))
            }
        };
        match cell {
            Some(cell) => Cells {
                cells: vec![cell, s.why.clone(), String::new()],
                bad: false,
            },
            None => self.problem(self.no_answer()),
        }
    }

    /// What someone is expected to order: the chance that they do times
    /// how much, which is what they usually order when the model of
    /// amounts can't say.
    fn expected(&self, s: &Seen, c: &Said, a: &Said, stop: &Cancel) -> Cells {
        let p = match (c, &self.forecast.models) {
            (Said::Answer(a), Asks::Both { chance: m, .. }) => chance(m, a),
            _ => None,
        };
        let Some(p) = p else {
            let stopped = matches!(c, Said::Stopped) || stop.is_cancelled();
            return self.problem(if stopped { STOPPED } else { self.no_answer() });
        };
        let said = match a {
            Said::Answer(a) => a.output.first().and_then(|&v| sum(f64::from(v))),
            _ => None,
        };
        let sum = said.unwrap_or(s.usual);
        Cells {
            cells: vec![
                amount(p * sum * s.boost),
                format!("{p:.4}"),
                amount(sum),
                s.why.clone(),
                String::new(),
            ],
            bad: false,
        }
    }

    fn no_answer(&self) -> &'static str {
        match (&self.forecast.known, &self.forecast.models) {
            (Known::Orders(_), Asks::Chance(_) | Asks::Both { .. }) => {
                "the forecast couldn't answer"
            }
            _ => NO_ANSWER,
        }
    }

    fn problem(&self, why: impl Into<String>) -> Cells {
        problem(self.added.len(), why)
    }
}

fn said(a: Result<Answer, Fault>, stop: &Cancel) -> Said {
    match a {
        Ok(a) => Said::Answer(a),
        Err(_) if stop.is_cancelled() => Said::Stopped,
        Err(_) => Said::Nothing,
    }
}

/// The chance a model gives the answer that means yes.
fn chance(m: &Model, a: &Answer) -> Option<f64> {
    let yes = m.reads.as_ref().ok()?.positive;
    a.probability.get(yes).map(|&p| f64::from(p))
}

/// An amount of money a model said, whole; none for none at all.
fn sum(v: f64) -> Option<f64> {
    (v > 0.0 && v.is_finite()).then(|| v.round())
}

/// A number as a cell: two places, or four below one, without the zeros at its
/// end.
fn amount(v: f64) -> String {
    let places = if v.abs() < 1.0 { 4 } else { 2 };
    let s = format!("{v:.places$}");
    let s = match s.contains('.') {
        true => s.trim_end_matches('0').trim_end_matches('.'),
        false => &s,
    };
    if s == "-0" { "0" } else { s }.to_owned()
}
