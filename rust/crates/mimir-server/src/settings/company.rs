// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The company's days off (internal/api's companydaysoff.go): a file kept
//! in the settings, or a query read again each time they are needed.

use std::time::Duration;

use kakarot::Error;
use stormbreaker::driver::postgres::AsyncPgDb;

use super::daysoff::{self, DayOff};
use super::{store, CompanyDaysOff, DAYS_OFF_NONE, DAYS_OFF_QUERY, DAYS_OFF_UPLOAD};
use crate::auth::internal;
use crate::connections::{conns, fetch, own, source, store as saved};
use crate::csv;
use crate::db::Database;
use crate::log;
use crate::secret::SecretBox;

/// How long the query may take.
const FETCH_TIMEOUT: Duration = Duration::from_secs(5 * 60);

/// Why the days off can't be read.
#[derive(Debug)]
pub enum Unread {
    /// Said to people.
    Why(String),
    /// This server doesn't read that database.
    NotHere(String),
    Failed(Error),
}

impl From<Error> for Unread {
    fn from(e: Error) -> Unread {
        Unread::Failed(e)
    }
}

/// Where the company's days off come from. Go's `loadCompanyDaysOff`.
pub async fn load(db: &AsyncPgDb) -> Result<CompanyDaysOff, Error> {
    let raw = store::get(db, None, super::KEY_COMPANY_DAYS_OFF).await?;
    if raw.is_empty() {
        return Ok(CompanyDaysOff::default());
    }
    let v = serde_json::from_str(&raw).map_err(|e| internal("days off setting", e))?;
    CompanyDaysOff::from_json(&v).map_err(|e| internal("days off setting", e))
}

/// The days off now: none when there are none. Go's `readCompanyDaysOff`.
pub async fn read(
    db: &Database,
    secrets: Option<&SecretBox>,
    c: &CompanyDaysOff,
) -> Result<Vec<DayOff>, Unread> {
    let rows = match c.source.as_str() {
        DAYS_OFF_UPLOAD => c.csv.clone().into_bytes(),
        DAYS_OFF_QUERY => query(db, secrets, c).await?,
        _ => return Ok(Vec::new()),
    };
    daysoff::read(&rows).map_err(|e| Unread::Why(format!("The company's days off: {e}.")))
}

async fn query(
    db: &Database,
    secrets: Option<&SecretBox>,
    c: &CompanyDaysOff,
) -> Result<Vec<u8>, Unread> {
    let ours = db.url().and_then(own::OwnDatabase::new);
    let at = db.get().await.map_err(|e| internal("database", e))?;
    let secrets = secrets
        .ok_or_else(|| internal("connections", "no secret key yet: the Go server makes it"))?;
    let conn = saved::get(&at, secrets, &c.connection_id)
        .await?
        .filter(|conn| conns::is_database(&conn.kind))
        .ok_or_else(|| Unread::Why("The connection the company's days off are read through is gone. Pick another one in Settings.".into()))?;
    drop(at);
    let (driver, dsn) = conns::source(&conn.kind, &conn.settings, &conn.secret);
    if !fetch::reads(&driver) {
        return Err(Unread::NotHere(
            "Reading this kind of database isn't served here yet.".into(),
        ));
    }
    let most = daysoff::MAX_DAYS_OFF;
    let got = fetch::run(
        &driver,
        &dsn,
        ours.as_ref(),
        &c.query,
        most,
        2,
        FETCH_TIMEOUT,
    )
    .await;
    let why = |why: &str| {
        Unread::Why(format!(
            "The company's days off query didn't give rows: {why}"
        ))
    };
    match got {
        Ok(r) => Ok(csv::write_all(&r.columns, &r.rows).into_bytes()),
        Err(source::Failure::Bad(msg)) => Err(why(&msg)),
        Err(source::Failure::TimedOut) => Err(why("context deadline exceeded")),
        Err(source::Failure::NotHere(why)) => Err(Unread::NotHere(format!(
            "Reading this database isn't served here yet ({why})."
        ))),
    }
}

/// The company's days off for a forecast or a plan without its own: none
/// when they aren't set or can't be read, which is logged and not a
/// failure of what asked. Go's `companyDaysOffNow`.
pub async fn now(db: &Database, secrets: Option<&SecretBox>) -> Vec<DayOff> {
    let kept = async {
        let at = db.get().await.map_err(|e| internal("database", e))?;
        load(&at).await
    };
    let c = match kept.await {
        Ok(c) if c.source != DAYS_OFF_NONE => c,
        _ => return Vec::new(),
    };
    read(db, secrets, &c).await.unwrap_or_else(|e| {
        let why = match e {
            Unread::Why(why) | Unread::NotHere(why) => why,
            Unread::Failed(e) => e.message,
        };
        log::warn("company days off: can't read them", &[("why", why.into())]);
        Vec::new()
    })
}
