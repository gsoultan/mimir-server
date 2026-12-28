// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The templates teams make: internal/store's usertemplates.go, on
//! stormbreaker's async API.

use chrono::{DateTime, Duration, DurationRound, Utc};
use kakarot::Error;
use mimir_store as tables;
use serde_json::Value;
use stormbreaker::aio::AsyncCrud;
use stormbreaker::driver::postgres::AsyncPgDb;
use stormbreaker::prelude::*;

use crate::accounts::store::new_id;
use crate::auth::internal;
use crate::webhooks::store::DEFAULT_TEAM;

/// A template someone in a team made.
#[derive(Clone, Debug)]
pub struct UserTemplate {
    pub id: String,
    pub created: DateTime<Utc>,
    pub updated: DateTime<Utc>,
    pub name: String,
    pub team_id: String,
    /// The template itself, as Go's `templates.Template` writes it.
    pub body: Value,
    /// Shown only to the person who made it.
    pub private: bool,
    pub created_by: String,
}

/// What a write came to.
pub enum Write {
    Done(Box<UserTemplate>),
    /// The team has another template with that name.
    NameTaken,
    Missing,
}

fn db_err(what: &'static str) -> impl Fn(stormbreaker::Error) -> Error {
    move |e| internal(what, e)
}

fn is_unique(e: &stormbreaker::Error) -> bool {
    matches!(
        e,
        stormbreaker::Error::Constraint(c) if matches!(c.kind, stormbreaker::ConstraintKind::Unique)
    )
}

fn now() -> DateTime<Utc> {
    let t = Utc::now();
    t.duration_trunc(Duration::milliseconds(1)).unwrap_or(t)
}

fn of(r: tables::UserTemplate) -> UserTemplate {
    UserTemplate {
        id: r.id,
        created: r.create_time,
        updated: r.update_time,
        name: r.name,
        team_id: r.team_id.unwrap_or_default(),
        body: r.body,
        private: r.private,
        created_by: r.created_by,
    }
}

/// A team's templates that `user` may see, by name.
pub async fn list(db: &AsyncPgDb, team: &str, user: &str) -> Result<Vec<UserTemplate>, Error> {
    let rows = tables::UserTemplate::query()
        .filter(tables::UserTemplate::TEAM_ID.eq(Some(team.to_owned())))
        .filter(
            tables::UserTemplate::PRIVATE
                .eq(false)
                .or(tables::UserTemplate::CREATED_BY.eq(user.to_owned())),
        )
        .order_by(tables::UserTemplate::NAME.asc())
        .limit(1000)
        .all_async(db)
        .await
        .map_err(db_err("list templates"))?;
    Ok(rows.into_iter().map(of).collect())
}

/// One template.
pub async fn get(db: &AsyncPgDb, id: &str) -> Result<Option<UserTemplate>, Error> {
    let row = tables::UserTemplate::query()
        .filter(tables::UserTemplate::ID.eq(id.to_owned()))
        .first_async(db)
        .await
        .map_err(db_err("get template"))?;
    Ok(row.map(of))
}

/// Adds a template to a team.
pub async fn create(
    db: &AsyncPgDb,
    team: &str,
    name: &str,
    body: Value,
    private: bool,
    created_by: &str,
) -> Result<Write, Error> {
    let at = now();
    let mut row = tables::UserTemplate {
        id: new_id(),
        create_time: at,
        name: name.to_owned(),
        team_id: Some(if team.is_empty() { DEFAULT_TEAM } else { team }.to_owned()),
        body,
        private,
        created_by: created_by.to_owned(),
        update_time: at,
    };
    match row.insert_async(db).await {
        Ok(_) => Ok(Write::Done(Box::new(of(row)))),
        Err(e) if is_unique(&e) => Ok(Write::NameTaken),
        Err(e) => Err(internal("insert template", e)),
    }
}

/// Changes a template's name, body and who sees it.
pub async fn update(
    db: &AsyncPgDb,
    id: &str,
    name: &str,
    body: Value,
    private: bool,
) -> Result<Write, Error> {
    let n = match tables::UserTemplate::query()
        .filter(tables::UserTemplate::ID.eq(id.to_owned()))
        .update_async(
            db,
            vec![
                tables::UserTemplate::NAME.set(name.to_owned()),
                tables::UserTemplate::BODY.set(body),
                tables::UserTemplate::PRIVATE.set(private),
                tables::UserTemplate::UPDATE_TIME.set(now()),
            ],
        )
        .await
    {
        Ok(n) => n,
        Err(e) if is_unique(&e) => return Ok(Write::NameTaken),
        Err(e) => return Err(internal("update template", e)),
    };
    if n == 0 {
        return Ok(Write::Missing);
    }
    Ok(match get(db, id).await? {
        Some(t) => Write::Done(Box::new(t)),
        None => Write::Missing,
    })
}

/// Removes a template.
pub async fn delete(db: &AsyncPgDb, id: &str) -> Result<(), Error> {
    tables::UserTemplate::query()
        .filter(tables::UserTemplate::ID.eq(id.to_owned()))
        .delete_async(db)
        .await
        .map_err(db_err("delete template"))?;
    Ok(())
}
