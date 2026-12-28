// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Saved connections in the store: internal/store's connections.go, on
//! stormbreaker's async API.

use chrono::{DateTime, Utc};
use kakarot::Error;
use mimir_store as tables;
use stormbreaker::driver::postgres::AsyncPgDb;
use stormbreaker::prelude::*;

use super::Settings;
use crate::auth::internal;
use crate::secret::SecretBox;

/// A saved connection, its secret opened.
#[derive(Clone, Debug)]
pub struct Connection {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub settings: Settings,
    pub secret: String,
    pub check_time: Option<DateTime<Utc>>,
    pub check_ok: bool,
    pub check_message: String,
    pub created_by: String,
    pub created: DateTime<Utc>,
    pub team_id: String,
}

/// One thing that reads through a connection.
#[derive(Clone, Debug, PartialEq)]
pub struct Use {
    pub kind: &'static str,
    pub id: String,
    pub name: String,
}

/// What a delete came to.
pub enum Delete {
    Done,
    /// Something still reads through it.
    InUse,
}

fn db_err(what: &'static str) -> impl Fn(stormbreaker::Error) -> Error {
    move |e| internal(what, e)
}

fn of(box_: &SecretBox, r: tables::Connection) -> Result<Connection, Error> {
    let secret = box_
        .open(&r.secret, &format!("connections.secret:{}", r.id))
        .map_err(|e| internal("open connection secret", e))?;
    Ok(Connection {
        settings: Settings::from_json(&r.settings),
        id: r.id,
        name: r.name,
        kind: r.kind,
        secret,
        check_time: r.check_time,
        check_ok: r.check_ok,
        check_message: r.check_message,
        created_by: r.created_by,
        created: r.create_time,
        team_id: r.team_id.unwrap_or_default(),
    })
}

/// One connection.
pub async fn get(db: &AsyncPgDb, box_: &SecretBox, id: &str) -> Result<Option<Connection>, Error> {
    let row = tables::Connection::query()
        .filter(tables::Connection::ID.eq(id.to_owned()))
        .first_async(db)
        .await
        .map_err(db_err("get connection"))?;
    row.map(|r| of(box_, r)).transpose()
}

/// A team's connections, by name.
pub async fn list(db: &AsyncPgDb, box_: &SecretBox, team: &str) -> Result<Vec<Connection>, Error> {
    tables::Connection::query()
        .filter(tables::Connection::TEAM_ID.eq(Some(team.to_owned())))
        .order_by(tables::Connection::NAME.asc())
        .limit(1000)
        .all_async(db)
        .await
        .map_err(db_err("list connections"))?
        .into_iter()
        .map(|r| of(box_, r))
        .collect()
}

/// What reads through a connection: datasets, scorings, visit plans,
/// visit forecasts and solutions, each by name. Go's `ConnectionUses`.
pub async fn uses(db: &AsyncPgDb, id: &str) -> Result<Vec<Use>, Error> {
    let mut out = Vec::new();
    for r in tables::Dataset::query()
        .filter(tables::Dataset::CONNECTION_ID.eq(id.to_owned()))
        .order_by(tables::Dataset::NAME.asc())
        .limit(1000)
        .all_async(db)
        .await
        .map_err(db_err("datasets of connection"))?
    {
        out.push(Use {
            kind: "dataset",
            id: r.id,
            name: r.name,
        });
    }
    for r in tables::Scoring::query()
        .filter(tables::Scoring::CONNECTION_ID.eq(id.to_owned()))
        .order_by(tables::Scoring::NAME.asc())
        .limit(1000)
        .all_async(db)
        .await
        .map_err(db_err("scorings of connection"))?
    {
        out.push(Use {
            kind: "scoring",
            id: r.id,
            name: r.name,
        });
    }
    for r in tables::VisitPlan::query()
        .filter(tables::VisitPlan::CONNECTION_ID.eq(id.to_owned()))
        .order_by(tables::VisitPlan::NAME.asc())
        .limit(1000)
        .all_async(db)
        .await
        .map_err(db_err("visit plans of connection"))?
    {
        out.push(Use {
            kind: "visit_plan",
            id: r.id,
            name: r.name,
        });
    }
    for r in tables::VisitForecast::query()
        .filter(tables::VisitForecast::CONNECTION_ID.eq(id.to_owned()))
        .order_by(tables::VisitForecast::NAME.asc())
        .limit(1000)
        .all_async(db)
        .await
        .map_err(db_err("visit forecasts of connection"))?
    {
        out.push(Use {
            kind: "visit_forecast",
            id: r.id,
            name: r.name,
        });
    }
    for r in tables::Solution::query()
        .filter(tables::Solution::CONNECTION_ID.eq(id.to_owned()))
        .order_by(tables::Solution::NAME.asc())
        .limit(1000)
        .all_async(db)
        .await
        .map_err(db_err("solutions of connection"))?
    {
        out.push(Use {
            kind: "solution",
            id: r.id,
            name: r.name,
        });
    }
    Ok(out)
}

/// Removes a connection nothing reads through.
pub async fn delete(db: &AsyncPgDb, id: &str) -> Result<Delete, Error> {
    if !uses(db, id).await?.is_empty() {
        return Ok(Delete::InUse);
    }
    tables::Connection::query()
        .filter(tables::Connection::ID.eq(id.to_owned()))
        .delete_async(db)
        .await
        .map_err(db_err("delete connection"))?;
    Ok(Delete::Done)
}
