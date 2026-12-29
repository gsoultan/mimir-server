// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The usage counters and the runs a person has going: internal/store's
//! usage.go.

use std::collections::{HashMap, HashSet};

use kakarot::Error;
use mimir_store as tables;
use stormbreaker::aio::{AsyncCrud, AsyncDatabase, AsyncTransaction};
use stormbreaker::driver::postgres::{AsyncPgDb, AsyncPgTx};
use stormbreaker::prelude::*;

use super::Counter;
use crate::auth::internal;
use crate::models::store::{JOB_QUEUED, JOB_RUNNING};

fn failed(what: &'static str) -> impl Fn(stormbreaker::Error) -> Error {
    move |e| internal(what, e)
}

/// Adds counts in one transaction, each counter made at its first
/// prediction. The people counted are locked first, in one order: no
/// other server can make a counter of theirs until this one is done, and
/// two servers never wait on each other. Counts of someone deleted since
/// are let go: their counters went with them.
pub async fn add_usage(db: &AsyncPgDb, counts: &HashMap<Counter, i64>) -> Result<(), Error> {
    let mut counts: Vec<(&Counter, i64)> = counts.iter().map(|(k, n)| (k, *n)).collect();
    counts.sort_by(|a, b| (&a.0.user, a.0).cmp(&(&b.0.user, b.0)));
    let tx = db.begin().await.map_err(failed("begin"))?;
    match add_all(&tx, &counts).await {
        Ok(()) => tx.commit().await.map_err(failed("add usage")),
        Err(e) => {
            let _ = tx.rollback().await;
            Err(internal("add usage", e))
        }
    }
}

async fn add_all(tx: &AsyncPgTx, counts: &[(&Counter, i64)]) -> stormbreaker::Result<()> {
    let mut people: Vec<String> = counts.iter().map(|(k, _)| k.user.clone()).collect();
    people.dedup();
    let mut there: HashSet<String> = HashSet::new();
    for part in people.chunks(1000) {
        let locked = tables::User::query()
            .filter(tables::User::ID.is_in(part.to_vec()))
            .order_by(tables::User::ID.asc())
            .for_update()
            .pluck_async(tx, tables::User::ID)
            .await?;
        there.extend(locked);
    }
    for (k, n) in counts.iter().filter(|(k, _)| there.contains(&k.user)) {
        add_one(tx, k, *n).await?;
    }
    Ok(())
}

/// Adds `n` to one counter of a person whose row is locked.
async fn add_one(tx: &AsyncPgTx, k: &Counter, n: i64) -> stormbreaker::Result<()> {
    type U = tables::Usage;
    let row = || {
        U::query()
            .filter(U::MONTH.eq(k.month.to_string()))
            .filter(U::USER_ID.eq(k.user.clone()))
            .filter(U::KEY_ID.eq(k.key.clone()))
    };
    let Some(had) = row().for_update().first_async(tx).await? else {
        return U {
            month: k.month.to_string(),
            user_id: k.user.clone(),
            key_id: k.key.clone(),
            key_name: k.key_name.clone(),
            predictions: n,
        }
        .insert_async(tx)
        .await;
    };
    row()
        .update_async(
            tx,
            vec![U::PREDICTIONS.set(had.predictions.saturating_add(n))],
        )
        .await?;
    Ok(())
}

/// A person's predictions in a month, their keys' included.
pub async fn user_usage(db: &AsyncPgDb, month: &str, user: &str) -> Result<i64, Error> {
    let rows = tables::Usage::query()
        .filter(tables::Usage::MONTH.eq(month.to_owned()))
        .filter(tables::Usage::USER_ID.eq(user.to_owned()))
        .limit(100_000)
        .pluck_async(db, tables::Usage::PREDICTIONS)
        .await
        .map_err(failed("user usage"))?;
    Ok(rows.into_iter().fold(0, i64::saturating_add))
}

/// A counter with its owner's name.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub usage: tables::Usage,
    pub user_name: String,
    pub email: String,
}

/// Whose counters to list.
#[derive(Clone, Copy, Debug)]
pub enum Whose<'a> {
    Everyone,
    Team(&'a str),
    Person(&'a str),
}

/// A month's counters, busiest first, at most 1000.
pub async fn list(db: &AsyncPgDb, month: &str, whose: Whose<'_>) -> Result<Vec<Row>, Error> {
    type U = tables::Usage;
    let mut q = U::query().filter(U::MONTH.eq(month.to_owned()));
    match whose {
        Whose::Everyone => {}
        Whose::Person(id) => q = q.filter(U::USER_ID.eq(id.to_owned())),
        Whose::Team(team) => {
            let people = tables::User::query()
                .filter(tables::User::TEAM_ID.eq(team.to_owned()))
                .limit(100_000)
                .pluck_async(db, tables::User::ID)
                .await
                .map_err(failed("list usage"))?;
            if people.is_empty() {
                return Ok(Vec::new());
            }
            q = q.filter(U::USER_ID.is_in(people));
        }
    }
    let rows = q
        .order_by(U::PREDICTIONS.desc())
        .order_by(U::USER_ID.asc())
        .order_by(U::KEY_ID.asc())
        .limit(1000)
        .all_async(db)
        .await
        .map_err(failed("list usage"))?;
    let names = names(db, &rows).await?;
    let mut out: Vec<Row> = rows
        .into_iter()
        .filter_map(|usage| {
            let (user_name, email) = names.get(&usage.user_id)?.clone();
            Some(Row {
                usage,
                user_name,
                email,
            })
        })
        .collect();
    out.sort_by(|a, b| {
        (b.usage.predictions.cmp(&a.usage.predictions)).then_with(|| a.email.cmp(&b.email))
    });
    Ok(out)
}

/// The names and emails of the people `rows` count, by id.
async fn names(
    db: &AsyncPgDb,
    rows: &[tables::Usage],
) -> Result<HashMap<String, (String, String)>, Error> {
    let ids: HashSet<&String> = rows.iter().map(|r| &r.user_id).collect();
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    let people = tables::User::query()
        .filter(tables::User::ID.is_in(ids.into_iter().cloned().collect::<Vec<_>>()))
        .project_async(
            db,
            (tables::User::ID, tables::User::NAME, tables::User::EMAIL),
        )
        .await
        .map_err(failed("list usage"))?;
    Ok(people
        .into_iter()
        .map(|(id, name, email)| (id, (name, email)))
        .collect())
}

/// How many training runs a person has waiting or learning, whether they
/// started them on the web or with one of their keys, whose runs name
/// their owner as "key (email)".
pub async fn active_jobs(db: &AsyncPgDb, email: &str) -> Result<i64, Error> {
    type J = tables::TrainingJob;
    let via_key = format!("_%{}", like_escape(&format!(" ({email})")));
    J::query()
        .filter(J::STATUS.is_in([JOB_QUEUED, JOB_RUNNING]))
        .filter(
            J::CREATED_BY
                .eq(email.to_owned())
                .or(J::CREATED_BY.like(via_key)),
        )
        .count_async(db)
        .await
        .map_err(failed("active jobs"))
}

/// `s` as a LIKE pattern that matches only itself.
pub fn like_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if matches!(c, '\\' | '%' | '_') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}
