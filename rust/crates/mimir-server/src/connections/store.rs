// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Saved connections in the store.

use std::collections::HashMap;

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

/// What reads through a connection: datasets, scorings, visit plans, visit
/// forecasts and solutions, each by name.
pub async fn uses(db: &AsyncPgDb, id: &str) -> Result<Vec<Use>, Error> {
    let mut out = Vec::new();
    // Only what is shown of them: a plan's routes and a dataset's sample are
    // large.
    macro_rules! read_by {
        ($t:ident, $kind:literal, $what:literal) => {{
            type T = tables::$t;
            let found = T::query()
                .filter(T::CONNECTION_ID.eq(id.to_owned()))
                .order_by(T::NAME.asc())
                .limit(1000)
                .project_async(db, (T::ID, T::NAME))
                .await
                .map_err(db_err($what))?;
            out.extend(found.into_iter().map(|(id, name)| Use {
                kind: $kind,
                id,
                name,
            }));
        }};
    }
    read_by!(Dataset, "dataset", "datasets of connection");
    read_by!(Scoring, "scoring", "scorings of connection");
    read_by!(VisitPlan, "visit_plan", "visit plans of connection");
    read_by!(
        VisitForecast,
        "visit_forecast",
        "visit forecasts of connection"
    );
    read_by!(Solution, "solution", "solutions of connection");
    for (fid, name) in histories_reading(db, &[id])
        .await?
        .into_iter()
        .filter_map(|(f, n, c)| (c == id).then_some((f, n)))
    {
        if !out
            .iter()
            .any(|u| u.kind == "visit_forecast" && u.id == fid)
        {
            out.push(Use {
                kind: "visit_forecast",
                id: fid,
                name,
            });
        }
    }
    Ok(out)
}

/// The models from a history with a list that reads through one of `ids`, a
/// connection of its own that the model's row doesn't name: each model's id,
/// name and that connection, once for each.
async fn histories_reading(
    db: &AsyncPgDb,
    ids: &[&str],
) -> Result<Vec<(String, String, String)>, Error> {
    type T = tables::VisitForecast;
    let rows = T::query()
        .order_by(T::NAME.asc())
        .limit(10_000)
        .project_async(db, (T::ID, T::NAME, T::CONNECTION_ID, T::SPEC))
        .await
        .map_err(db_err("models from histories of connection"))?;
    let mut out = Vec::new();
    for (fid, name, own, spec) in rows {
        let Some(logs) = spec.get("logs").and_then(serde_json::Value::as_array) else {
            continue;
        };
        let lists = logs.iter().chain(spec.get("details"));
        let mut seen: Vec<String> = Vec::new();
        for l in lists {
            let c = l["from"]["connection_id"].as_str().unwrap_or("");
            if !c.is_empty() && c != own && ids.contains(&c) && !seen.iter().any(|s| s == c) {
                seen.push(c.to_owned());
                out.push((fid.clone(), name.clone(), c.to_owned()));
            }
        }
    }
    Ok(out)
}

/// How many things read through each of these connections. One that nothing
/// reads through isn't among them.
pub async fn counts(db: &AsyncPgDb, ids: &[&str]) -> Result<HashMap<String, usize>, Error> {
    let mut out: HashMap<String, usize> = HashMap::new();
    if ids.is_empty() {
        return Ok(out);
    }
    macro_rules! count {
        ($t:ident, $what:literal) => {{
            type T = tables::$t;
            let found = T::query()
                .filter(T::CONNECTION_ID.is_in(ids.iter().copied()))
                .count_by_async(db, T::CONNECTION_ID)
                .await
                .map_err(db_err($what))?;
            for (id, n) in found {
                *out.entry(id).or_default() += usize::try_from(n).unwrap_or(0);
            }
        }};
    }
    count!(Dataset, "datasets of connections");
    count!(Scoring, "scorings of connections");
    count!(VisitPlan, "visit plans of connections");
    count!(VisitForecast, "visit forecasts of connections");
    count!(Solution, "solutions of connections");
    for (_, _, c) in histories_reading(db, ids).await? {
        *out.entry(c).or_default() += 1;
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

/// Saves a connection, its secret sealed.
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

/// Changes a connection's name, fields and secret, and seals its new DSN into
/// every row that reads through it, each bound to its own row, in one
/// transaction. The last check is left as it was.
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
    macro_rules! seal_in {
        ($t:ident, $table:literal, $found:literal, $what:literal) => {{
            type T = tables::$t;
            let ids = T::query()
                .filter(T::CONNECTION_ID.eq(c.id.clone()))
                .pluck_async(&tx, T::ID)
                .await
                .map_err(db_err($found))?;
            for id in ids {
                let sealed = seal(&dsn, format!(concat!($table, ".dsn:{}"), id))?;
                T::query()
                    .filter(T::ID.eq(id))
                    .update_async(&tx, vec![T::DSN.set(sealed)])
                    .await
                    .map_err(db_err($what))?;
            }
        }};
    }
    seal_in!(
        Dataset,
        "datasets",
        "datasets of connection",
        "rewrite dataset connection"
    );
    seal_in!(
        Scoring,
        "scorings",
        "scorings of connection",
        "rewrite scoring connection"
    );
    seal_in!(
        VisitPlan,
        "visit_plans",
        "visit plans of connection",
        "rewrite visit plan connection"
    );
    seal_in!(
        VisitForecast,
        "visit_forecasts",
        "visit forecasts of connection",
        "rewrite forecast connection"
    );
    seal_in!(
        Solution,
        "solutions",
        "solutions of connection",
        "rewrite solution connection"
    );
    tx.commit().await.map_err(db_err("commit"))?;
    match get(db, box_, &c.id).await? {
        Some(c) => Ok(Write::Done(Box::new(c))),
        None => Err(internal("update connection", "no such connection")),
    }
}

/// Whether a worker by this id exists.
pub async fn worker_exists(db: &AsyncPgDb, id: &str) -> Result<bool, Error> {
    Ok(tables::Worker::query()
        .filter(tables::Worker::ID.eq(id.to_owned()))
        .first_async(db)
        .await
        .map_err(db_err("worker"))?
        .is_some())
}

/// Records how a test of the saved connection went; the message is kept to
/// 1,000 bytes.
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
