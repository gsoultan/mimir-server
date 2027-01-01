// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The limits that keep one person or app from using up the server, and the
//! meter that counts predictions against them.
//!
//! One [`Meter`] is shared by every core. A prediction takes its lock for
//! a few map lookups, never across a wait. Counts are written in batches
//! ([`Meter::flush`]) so a busy model doesn't write once per answer. What
//! it holds is bounded by the people and keys that asked in the last ten
//! minutes, and the months not yet written.
//!

pub mod service;
pub mod store;

use std::collections::HashMap;
use std::pin::pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use chrono::{DateTime, Datelike, TimeZone, Utc};
use kakarot::{Code, Ctx, Error};
use kinetio::future::{select, Either};
use mimir_cluster::Stop as Told;
use serde_json::Value;
use stormbreaker::driver::postgres::AsyncPgDb;

use crate::again::{Turn, Turns};
use crate::auth::{internal, rate_limited, Principal};
use crate::background::{Every, Stop};
use crate::db::Database;
use crate::log;
use crate::settings::gojson::{Obj, Read};
use crate::settings::store as settings;

/// The settings key the limits are kept under.
pub const KEY_LIMITS: &str = "limits";

/// How often counts are written to the database.
pub const FLUSH_EVERY: Duration = Duration::from_secs(5);

/// The same while the server answers its last calls.
const FLUSH_LEAVING: Duration = Duration::from_secs(1);

/// The one turn that writing counts and reading them take, and how long one
/// waits for it: each takes moments, so past that the database is in trouble.
const COUNTS: &str = "counts";
const WAIT: Duration = Duration::from_secs(20);

/// How long a caller's per-minute allowance is remembered once they stop
/// asking; it is long full again by then.
const IDLE: Duration = Duration::from_secs(10 * 60);

/// What one person or app may use. 0 is no limit.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Limits {
    pub per_minute: i64,
    pub per_month: i64,
    pub training_at_once: i64,
}

impl Limits {
    pub fn from_json(v: &Value) -> Result<Limits, String> {
        let r = Read::new(v)?;
        let mut l = Limits::default();
        r.int("per_minute", &mut l.per_minute)?;
        r.int("per_month", &mut l.per_month)?;
        r.int("training_at_once", &mut l.training_at_once)?;
        Ok(l)
    }

    pub fn to_json(&self) -> String {
        Obj::new()
            .int("per_minute", self.per_minute)
            .int("per_month", self.per_month)
            .int("training_at_once", self.training_at_once)
            .end()
    }

    /// The limits as set, or why they can't be.
    pub fn check(self) -> Result<Limits, &'static str> {
        if !(0..=1_000_000).contains(&self.per_minute) {
            return Err("Predictions a minute: 0 for no limit, or up to 1,000,000.");
        }
        if !(0..=1_000_000_000_000).contains(&self.per_month) {
            return Err("Predictions a month: 0 for no limit, or a positive number.");
        }
        if !(0..=1000).contains(&self.training_at_once) {
            return Err("Training runs at once: 0 for no limit, or up to 1000.");
        }
        Ok(self)
    }
}

/// Reads the limits setting.
pub async fn load(db: &AsyncPgDb) -> Result<Limits, Error> {
    let raw = settings::get(db, None, KEY_LIMITS).await?;
    if raw.is_empty() {
        return Ok(Limits::default());
    }
    serde_json::from_str(&raw)
        .map_err(|e| e.to_string())
        .and_then(|v| Limits::from_json(&v))
        .map_err(|e| internal("limits setting", e))
}

/// The month `t` is in, as the counters are kept: "2026-10".
pub fn month(t: DateTime<Utc>) -> String {
    t.format("%Y-%m").to_string()
}

/// When the month after `t`'s begins.
fn next_month(t: DateTime<Utc>) -> DateTime<Utc> {
    let (y, m) = match t.month() {
        12 => (t.year().saturating_add(1), 1),
        m => (t.year(), m + 1),
    };
    Utc.with_ymd_and_hms(y, m, 1, 0, 0, 0)
        .single()
        .unwrap_or(DateTime::<Utc>::MAX_UTC)
}

/// One counter: a person's predictions in a month, on the web (no key) or
/// with one of their keys.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Counter {
    pub month: Arc<str>,
    pub user: String,
    /// "" for the web app.
    pub key: String,
    pub key_name: String,
}

/// Why one more prediction isn't answered now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refused {
    pub message: String,
    /// Seconds until it is worth asking again, for `Retry-After`.
    pub retry_after: Option<u64>,
}

/// Why [`Meter::admit`] turned a caller away.
#[derive(Debug)]
pub enum Denied {
    /// Over a limit.
    Limit(Refused),
    /// The limits or the counts couldn't be read.
    Failed(Error),
}

impl Denied {
    /// The error to answer an API call with, its `Retry-After` header set
    /// on `ctx`'s answer.
    pub fn answer(self, ctx: &Ctx) -> Error {
        match self {
            Denied::Limit(r) => {
                if let Some(s) = r.retry_after {
                    kakarot::grpcx::add_header(ctx, "retry-after", &s.to_string());
                }
                Error::new(rate_limited(), r.message)
            }
            Denied::Failed(e) => e,
        }
    }
}

/// A caller's allowance for the minute, filling as time passes.
struct Bucket {
    tokens: f64,
    last: Instant,
}

/// Whom a per-minute limit counts.
#[derive(Clone, PartialEq, Eq, Hash)]
enum Caller {
    Person(String),
    Key(String),
}

struct Month {
    name: Arc<str>,
    end: DateTime<Utc>,
}

#[derive(Default)]
struct State {
    /// None until read, and again once they change.
    limits: Option<Limits>,
    /// Counts up when the limits change, so a read that began before the
    /// change isn't kept.
    changes: u64,
    buckets: HashMap<Caller, Bucket>,
    /// This month's predictions by person, for those read from the database
    /// since the limits last changed: only a monthly limit has them read.
    totals: HashMap<(Arc<str>, String), i64>,
    /// Not yet written.
    pending: HashMap<Counter, i64>,
    month: Option<Month>,
}

impl State {
    /// The month `now` is in, one string until it ends.
    fn month(&mut self, now: DateTime<Utc>) -> Arc<str> {
        match &self.month {
            Some(m) if now < m.end => m.name.clone(),
            _ => {
                let name: Arc<str> = month(now).into();
                self.month = Some(Month {
                    name: name.clone(),
                    end: next_month(now),
                });
                name
            }
        }
    }

    /// Whether a person's predictions of `month` were read.
    fn loaded(&self, month: &Arc<str>, user: &str) -> bool {
        self.totals.contains_key(&(month.clone(), user.to_owned()))
    }

    /// A person's counts not written yet.
    fn pending_for(&self, month: &str, user: &str) -> i64 {
        self.pending
            .iter()
            .filter(|(k, _)| &*k.month == month && k.user == user)
            .fold(0, |n, (_, c)| n.saturating_add(*c))
    }

    /// Takes one from the caller's allowance for the minute.
    fn take(&mut self, who: Caller, per_minute: i64, now: Instant) -> Result<(), Refused> {
        let full = per_minute as f64;
        let rate = full / 60.0;
        let b = self.buckets.entry(who).or_insert(Bucket {
            tokens: full,
            last: now,
        });
        let passed = now.saturating_duration_since(b.last).as_secs_f64();
        b.tokens = full.min(b.tokens + passed * rate);
        b.last = now;
        if b.tokens < 1.0 {
            let wait = (1.0 - b.tokens) / rate;
            return Err(Refused {
                message: format!(
                    "Too many questions at once: up to {per_minute} a minute. Try again in {}.",
                    round_up(wait)
                ),
                retry_after: Some(wait.ceil() as u64),
            });
        }
        b.tokens -= 1.0;
        Ok(())
    }
}

/// Counts predictions, holds everyone to the limits and writes the counts
/// now and then.
#[derive(Default)]
pub struct Meter {
    state: Mutex<State>,
    /// Taken while counts are on their way to the database, and while a
    /// person's are read back, so none is missed or read twice.
    turns: Turns,
}

impl Meter {
    pub fn new() -> Arc<Meter> {
        Arc::default()
    }

    fn state(&self) -> MutexGuard<'_, State> {
        // Every change under the lock is complete in itself.
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The limits in force, read once and kept until they change.
    pub async fn limits(&self, db: &AsyncPgDb) -> Result<Limits, Error> {
        let changes = {
            let s = self.state();
            if let Some(l) = s.limits {
                return Ok(l);
            }
            s.changes
        };
        let l = Box::pin(load(db)).await?;
        let mut s = self.state();
        if s.changes == changes {
            s.limits = Some(l);
        }
        Ok(l)
    }

    /// Sets the limits, which hold from the next prediction on.
    ///
    /// It goes on to its end even when the caller leaves part way: given up
    /// just as they are stored, the old ones would stay in force here.
    pub async fn set_limits(self: &Arc<Self>, db: &AsyncPgDb, l: Limits) -> Result<(), Error> {
        let (meter, db) = (self.clone(), db.clone());
        let set = async move {
            let done = settings::set(&db, None, KEY_LIMITS, &l.to_json()).await;
            // Also when it failed: they may be stored, and only the answer
            // that says so lost.
            meter.changed();
            done
        };
        match kinetio::spawn(set).await {
            Ok(done) => done,
            Err(e) => Err(internal("set limits", e)),
        }
    }

    /// Forgets the limits after a change, and starts every allowance
    /// afresh at the new rate. What people asked this month is read again
    /// under a monthly limit, however much of it came before the limit.
    pub fn changed(&self) {
        let mut s = self.state();
        s.limits = None;
        s.changes = s.changes.wrapping_add(1);
        s.buckets.clear();
        s.totals.clear();
    }

    async fn turn(&self) -> Result<Turn, Error> {
        self.turns.take(COUNTS, WAIT).await.ok_or_else(|| {
            Error::new(
                Code::UNAVAILABLE,
                "Predictions are still being counted. Try again in a moment.",
            )
        })
    }

    /// Checks that the caller may make one more prediction now, and counts
    /// it.
    pub async fn admit(&self, db: &AsyncPgDb, p: &Principal) -> Result<(), Denied> {
        let l = self.limits(db).await.map_err(Denied::Failed)?;
        let now = Utc::now();
        let (month, unread) = {
            let mut s = self.state();
            let month = s.month(now);
            let unread = l.per_month > 0 && !s.loaded(&month, &p.user.id);
            (month, unread)
        };
        if unread {
            // Boxed: this is once a month for a person, and every question
            // makes room for what it awaits.
            return Box::pin(self.load_and_count(db, l, month, p, now)).await;
        }
        self.count(l, month, p, now, None).map_err(Denied::Limit)
    }

    /// Counts one more prediction of someone whose others aren't read yet.
    /// No counts are on their way to the database while they are, so each
    /// one is either there or still waits here.
    async fn load_and_count(
        &self,
        db: &AsyncPgDb,
        l: Limits,
        month: Arc<str>,
        p: &Principal,
        now: DateTime<Utc>,
    ) -> Result<(), Denied> {
        let _turn = self.turn().await.map_err(Denied::Failed)?;
        // Another question of theirs may have had them read meanwhile.
        let loaded = self.state().loaded(&month, &p.user.id);
        let stored = if loaded {
            None
        } else {
            let read = store::user_usage(db, &month, &p.user.id).await;
            Some(read.map_err(Denied::Failed)?)
        };
        self.count(l, month, p, now, stored).map_err(Denied::Limit)
    }

    /// Counts one more prediction, unless it is over a limit. `stored` is
    /// what the database has for this person's month when it was just read.
    fn count(
        &self,
        l: Limits,
        month: Arc<str>,
        p: &Principal,
        now: DateTime<Utc>,
        stored: Option<i64>,
    ) -> Result<(), Refused> {
        let (who, key, key_name) = match &p.key {
            Some(k) => (Caller::Key(k.id.clone()), k.id.clone(), k.name.clone()),
            None => (
                Caller::Person(p.user.id.clone()),
                String::new(),
                String::new(),
            ),
        };
        let mut s = self.state();
        let whose = (month.clone(), p.user.id.clone());
        if let Some(stored) = stored {
            let n = stored.saturating_add(s.pending_for(&month, &p.user.id));
            s.totals.entry(whose.clone()).or_insert(n);
        }
        if l.per_minute > 0 {
            s.take(who, l.per_minute, Instant::now())?;
        }
        // Without a total there is no monthly limit, or the limits changed
        // just now. One is never started here at 0: it would leave out what
        // came before it.
        if let Some(total) = s.totals.get_mut(&whose) {
            if l.per_month > 0 && *total >= l.per_month {
                return Err(Refused {
                    message: format!(
                        "This month's {} predictions are used up. They reset on {}; an owner can raise the limit under Settings → Limits.",
                        l.per_month,
                        next_month(now).format("%-d %B")
                    ),
                    retry_after: None,
                });
            }
            *total = total.saturating_add(1);
        }
        let n = s
            .pending
            .entry(Counter {
                month,
                user: p.user.id.clone(),
                key,
                key_name,
            })
            .or_insert(0);
        *n = n.saturating_add(1);
        Ok(())
    }

    /// Writes the counts made since the last time, keeping them for next
    /// time when that fails, and forgets old months and idle callers.
    ///
    /// It goes on to its end even when the caller leaves part way: counts
    /// given up while they are committed might be written twice.
    pub async fn flush(self: &Arc<Self>, db: &AsyncPgDb) -> Result<(), Error> {
        let (meter, db) = (self.clone(), db.clone());
        match kinetio::spawn(async move { meter.write(&db).await }).await {
            Ok(done) => done,
            Err(e) => Err(internal("write usage", e)),
        }
    }

    async fn write(&self, db: &AsyncPgDb) -> Result<(), Error> {
        let _turn = self.turn().await?;
        let batch = {
            let mut s = self.state();
            let current = s.month(Utc::now());
            s.totals.retain(|(m, _), _| *m == current);
            s.buckets.retain(|_, b| b.last.elapsed() <= IDLE);
            std::mem::take(&mut s.pending)
        };
        if batch.is_empty() {
            return Ok(());
        }
        let back = PutBack {
            meter: self,
            batch: Some(batch),
        };
        back.write(db).await
    }

    /// Refuses a new run when the person already has as many waiting or
    /// learning as the limit allows.
    pub async fn check_training(&self, db: &AsyncPgDb, p: &Principal) -> Result<(), Error> {
        let l = self.limits(db).await?;
        if l.training_at_once == 0 {
            return Ok(());
        }
        let n = store::active_jobs(db, &p.user.email).await?;
        if n >= l.training_at_once {
            return Err(Error::new(
                rate_limited(),
                format!("You already have {n} training run(s) waiting or learning, the most allowed at once. Wait for one to finish or stop one."),
            ));
        }
        Ok(())
    }
}

/// Counts on their way to the database: they go back to the meter unless
/// they get there, even when the write is dropped part way.
struct PutBack<'a> {
    meter: &'a Meter,
    batch: Option<HashMap<Counter, i64>>,
}

impl PutBack<'_> {
    async fn write(mut self, db: &AsyncPgDb) -> Result<(), Error> {
        if let Some(batch) = &self.batch {
            store::add_usage(db, batch).await?;
        }
        self.batch = None;
        Ok(())
    }
}

impl Drop for PutBack<'_> {
    fn drop(&mut self) {
        let Some(batch) = self.batch.take() else {
            return;
        };
        let mut s = self.meter.state();
        for (k, n) in batch {
            let c = s.pending.entry(k).or_insert(0);
            *c = c.saturating_add(n);
        }
    }
}

fn round_up(seconds: f64) -> String {
    if seconds < 1.0 {
        return "a second".into();
    }
    format!("{} seconds", seconds.ceil() as u64)
}

/// Writes the counts every [`FLUSH_EVERY`], and once more when it is time
/// to stop: cmd's usage loop. `more` is flushed beside them: the answers
/// kept for feedback.
///
/// From when the server is `leaving` they are written every
/// [`FLUSH_LEAVING`]: its last answers may take longer than whoever stops it
/// waits.
pub async fn run<F>(db: Database, meter: Arc<Meter>, leaving: Told, stop: Stop, more: F)
where
    F: AsyncFn(&AsyncPgDb) -> Result<(), Error>,
{
    let mut every = Every::new(FLUSH_EVERY);
    loop {
        let going = if leaving.asked().is_some() {
            every.within(FLUSH_LEAVING);
            every.beat(&stop).await
        } else {
            let (told, beat) = (pin!(leaving.wait()), pin!(every.beat(&stop)));
            match select(told, beat).await {
                Either::Left(_) => true,
                Either::Right(on) => on,
            }
        };
        match db.get().await {
            Ok(pg) => {
                if let Err(e) = meter.flush(&pg).await {
                    log::error("usage: flush", &[("error", e.message.as_str().into())]);
                }
                if let Err(e) = more(&pg).await {
                    log::error("answers: flush", &[("error", e.message.as_str().into())]);
                }
            }
            Err(e) => log::error("usage: flush", &[("error", e.into())]),
        }
        if !going {
            return;
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn limits() {
        let l = Limits {
            per_minute: 3,
            per_month: 10,
            training_at_once: 1,
        };
        assert_eq!(
            l.to_json(),
            r#"{"per_minute":3,"per_month":10,"training_at_once":1}"#
        );
        let v = serde_json::from_str(&l.to_json()).unwrap();
        assert_eq!(Limits::from_json(&v).unwrap(), l);
        assert!(l.check().is_ok());
        assert!(Limits {
            per_minute: -1,
            ..l
        }
        .check()
        .is_err());
        assert!(Limits {
            training_at_once: 1001,
            ..l
        }
        .check()
        .is_err());
    }

    #[test]
    fn an_allowance_fills_as_time_passes() {
        let mut s = State::default();
        let who = || Caller::Key("k".into());
        let t = Instant::now();
        for _ in 0..3 {
            assert!(s.take(who(), 3, t).is_ok());
        }
        let r = s.take(who(), 3, t).unwrap_err();
        assert_eq!(
            r.message,
            "Too many questions at once: up to 3 a minute. Try again in 20 seconds."
        );
        assert_eq!(r.retry_after, Some(20));
        assert!(s.take(Caller::Person("k".into()), 3, t).is_ok());
        assert!(s.take(who(), 3, t + Duration::from_millis(20_100)).is_ok());
        assert!(s.take(who(), 3, t + Duration::from_millis(20_200)).is_err());
    }

    #[test]
    fn months_turn_over() {
        let at = |s: &str| DateTime::parse_from_rfc3339(s).unwrap().to_utc();
        let mut s = State::default();
        assert_eq!(&*s.month(at("2026-12-31T23:59:59Z")), "2026-12");
        assert_eq!(&*s.month(at("2027-01-01T00:00:00Z")), "2027-01");
        assert_eq!(
            next_month(at("2026-12-29T10:00:00Z"))
                .format("%-d %B")
                .to_string(),
            "1 January"
        );
        assert_eq!(round_up(0.2), "a second");
        assert_eq!(round_up(1.2), "2 seconds");
    }
}
