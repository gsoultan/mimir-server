// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Saved connections in the store: internal/store's connections.go, on
//! stormbreaker's async API.

use chrono::{DateTime, DurationRound, Utc};
use kakarot::Error;
use mimir_store as tables;
use stormbreaker::aio::{AsyncCrud, AsyncDatabase, AsyncTransaction};
use stormbreaker::driver::postgres::AsyncPgDb;
use stormbreaker::prelude::*;

use super::conns::{settings_json, source};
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

fn is_unique(e: &stormbreaker::Error) -> bool {
    matches!(
        e,
        stormbreaker::Error::Constraint(c) if matches!(c.kind, stormbreaker::ConstraintKind::Unique)
    )
}

fn now() -> DateTime<Utc> {
    let t = Utc::now();
    t.duration_trunc(chrono::Duration::milliseconds(1))
        .unwrap_or(t)
}

/// What a write came to.
pub enum Write {
    Done(Box<Connection>),
    /// The team has a connection by that name.
    NameTaken,
}

/// A connection to save.
pub struct New<'a> {
    pub name: &'a str,
    pub kind: &'a str,
    pub settings: &'a Settings,
    pub secret: &'a str,
    pub team: &'a str,
    pub created_by: &'a str,
}

/// Saves a connection, its secret sealed. Go's `CreateConnection`.
pub async fn create(db: &AsyncPgDb, box_: &SecretBox, new: New<'_>) -> Result<Write, Error> {
    let id = crate::accounts::store::new_id();
    let team = if new.team.is_empty() {
        crate::webhooks::store::DEFAULT_TEAM
    } else {
        new.team
    };
    let sealed = box_
        .seal(new.secret, &format!("connections.secret:{id}"))
        .map_err(|e| internal("seal connection secret", e))?;
    let mut row = tables::Connection {
        id,
        create_time: now(),
        name: new.name.to_owned(),
        team_id: Some(team.to_owned()),
        kind: new.kind.to_owned(),
        settings: settings_json(new.settings),
        secret: sealed,
        check_time: None,
        check_ok: false,
        check_message: String::new(),
        created_by: new.created_by.to_owned(),
    };
    match row.insert_async(db).await {
        Ok(_) => {}
        Err(e) if is_unique(&e) => return Ok(Write::NameTaken),
        Err(e) => return Err(internal("insert connection", e)),
    }
    Ok(Write::Done(Box::new(Connection {
        id: row.id,
        name: row.name,
        kind: row.kind,
        settings: new.settings.clone(),
        secret: new.secret.to_owned(),
        check_time: None,
        check_ok: false,
        check_message: String::new(),
        created_by: row.created_by,
        created: row.create_time,
        team_id: team.to_owned(),
    })))
}

/// Changes a connection's name, fields and secret, and seals its new DSN
/// into every row that reads through it, each bound to its own row, in one
/// transaction. Go's `UpdateConnection`: the last check is left as it was.
pub async fn update(db: &AsyncPgDb, box_: &SecretBox, c: &Connection) -> Result<Write, Error> {
    let seal = |plain: &str, context: String| {
        box_.seal(plain, &context)
            .map_err(|e| internal("seal connection", e))
    };
    let tx = db.begin().await.map_err(db_err("begin"))?;
    let changed = tables::Connection::query()
        .filter(tables::Connection::ID.eq(c.id.clone()))
        .update_async(
            &tx,
            vec![
                tables::Connection::NAME.set(c.name.clone()),
                tables::Connection::SETTINGS.set(settings_json(&c.settings)),
                tables::Connection::SECRET
                    .set(seal(&c.secret, format!("connections.secret:{}", c.id))?),
            ],
        )
        .await;
    match changed {
        Ok(0) => {
            tx.rollback().await.map_err(db_err("rollback"))?;
            return Err(internal("update connection", "no such connection"));
        }
        Ok(_) => {}
        Err(e) if is_unique(&e) => {
            tx.rollback().await.map_err(db_err("rollback"))?;
            return Ok(Write::NameTaken);
        }
        Err(e) => return Err(internal("update connection", e)),
    }
    let (_, dsn) = source(&c.kind, &c.settings, &c.secret);
    let id = c.id.clone();
    for r in tables::Dataset::query()
        .filter(tables::Dataset::CONNECTION_ID.eq(id.clone()))
        .all_async(&tx)
        .await
        .map_err(db_err("datasets of connection"))?
    {
        tables::Dataset::query()
            .filter(tables::Dataset::ID.eq(r.id.clone()))
            .update_async(
                &tx,
                vec![tables::Dataset::DSN.set(seal(&dsn, format!("datasets.dsn:{}", r.id))?)],
            )
            .await
            .map_err(db_err("rewrite dataset connection"))?;
    }
    for r in tables::Scoring::query()
        .filter(tables::Scoring::CONNECTION_ID.eq(id.clone()))
        .all_async(&tx)
        .await
        .map_err(db_err("scorings of connection"))?
    {
        tables::Scoring::query()
            .filter(tables::Scoring::ID.eq(r.id.clone()))
            .update_async(
                &tx,
                vec![tables::Scoring::DSN.set(seal(&dsn, format!("scorings.dsn:{}", r.id))?)],
            )
            .await
            .map_err(db_err("rewrite scoring connection"))?;
    }
    for r in tables::VisitPlan::query()
        .filter(tables::VisitPlan::CONNECTION_ID.eq(id.clone()))
        .all_async(&tx)
        .await
        .map_err(db_err("visit plans of connection"))?
    {
        tables::VisitPlan::query()
            .filter(tables::VisitPlan::ID.eq(r.id.clone()))
            .update_async(
                &tx,
                vec![tables::VisitPlan::DSN.set(seal(&dsn, format!("visit_plans.dsn:{}", r.id))?)],
            )
            .await
            .map_err(db_err("rewrite visit plan connection"))?;
    }
    for r in tables::VisitForecast::query()
        .filter(tables::VisitForecast::CONNECTION_ID.eq(id.clone()))
        .all_async(&tx)
        .await
        .map_err(db_err("visit forecasts of connection"))?
    {
        tables::VisitForecast::query()
            .filter(tables::VisitForecast::ID.eq(r.id.clone()))
            .update_async(
                &tx,
                vec![tables::VisitForecast::DSN
                    .set(seal(&dsn, format!("visit_forecasts.dsn:{}", r.id))?)],
            )
            .await
            .map_err(db_err("rewrite forecast connection"))?;
    }
    for r in tables::Solution::query()
        .filter(tables::Solution::CONNECTION_ID.eq(id.clone()))
        .all_async(&tx)
        .await
        .map_err(db_err("solutions of connection"))?
    {
        tables::Solution::query()
            .filter(tables::Solution::ID.eq(r.id.clone()))
            .update_async(
                &tx,
                vec![tables::Solution::DSN.set(seal(&dsn, format!("solutions.dsn:{}", r.id))?)],
            )
            .await
            .map_err(db_err("rewrite solution connection"))?;
    }
    tx.commit().await.map_err(db_err("commit"))?;
    match get(db, box_, &c.id).await? {
        Some(c) => Ok(Write::Done(Box::new(c))),
        None => Err(internal("update connection", "no such connection")),
    }
}

/// Whether a worker by this id exists. Go's `GetWorker`, as `checkVia`
/// asks it.
pub async fn worker_exists(db: &AsyncPgDb, id: &str) -> Result<bool, Error> {
    Ok(tables::Worker::query()
        .filter(tables::Worker::ID.eq(id.to_owned()))
        .first_async(db)
        .await
        .map_err(db_err("worker"))?
        .is_some())
}

/// Records how a test of the saved connection went (Go's
/// `SetConnectionCheck`); the message is kept to 1,000 bytes.
pub async fn set_check(db: &AsyncPgDb, id: &str, ok: bool, msg: &str) -> Result<(), Error> {
    let mut end = msg.len().min(1000);
    while !msg.is_char_boundary(end) {
        end -= 1;
    }
    let msg = msg.get(..end).unwrap_or_default();
    tables::Connection::query()
        .filter(tables::Connection::ID.eq(id.to_owned()))
        .update_async(
            db,
            vec![
                tables::Connection::CHECK_TIME.set(Some(Utc::now())),
                tables::Connection::CHECK_OK.set(ok),
                tables::Connection::CHECK_MESSAGE.set(msg.to_owned()),
            ],
        )
        .await
        .map_err(db_err("set connection check"))?;
    Ok(())
}
