// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What the pages of collections and documents read: how much each
//! collection holds, which the database adds up, and a document's passages
//! without their embeddings, which only searches use.

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, PoisonError};

use kakarot::Error;
use mimir_store as tables;
use stormbreaker::aio::AsyncExecutor;
use stormbreaker::driver::postgres::AsyncPgDb;
use stormbreaker::prelude::*;
use stormbreaker::{Col, Row, Select, Value};

use super::store::MAX_PASSAGES;
use crate::auth::internal;

type D = tables::Document;

/// How much a collection holds.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Totals {
    pub documents: i64,
    pub passages: i64,
    pub bytes: i64,
}

/// How much each of a team's collections holds, by its id. One that holds
/// nothing isn't there.
pub async fn totals(db: &AsyncPgDb, team: &str) -> Result<HashMap<String, Totals>, Error> {
    let theirs = D::query().filter(D::TEAM_ID.eq(Some(team.to_owned())));
    added_up(db, &theirs)
        .await
        .map_err(|e| internal("add up the documents", e))
}

async fn added_up(
    db: &AsyncPgDb,
    all: &Select<D>,
) -> stormbreaker::Result<HashMap<String, Totals>> {
    let mut out: HashMap<String, Totals> = HashMap::new();
    for (id, n) in all.count_by_async(db, D::COLLECTION_ID).await? {
        out.entry(id).or_default().documents = n;
    }
    for (id, n) in sums(db, all, D::PASSAGES).await? {
        out.entry(id).or_default().passages = n;
    }
    for (id, n) in sums(db, all, D::BYTES).await? {
        out.entry(id).or_default().bytes = n;
    }
    Ok(out)
}

/// What `column` adds up to in each of the documents' collections.
async fn sums(
    db: &AsyncPgDb,
    all: &Select<D>,
    column: Col<D, i64>,
) -> stormbreaker::Result<Vec<(String, i64)>> {
    let by_collection = all.clone().group_by(D::COLLECTION_ID);
    let relay = Relay::default();
    by_collection.sum(&relay, column)?;
    let Some((sql, args)) = relay.asked().take() else {
        return Ok(Vec::new());
    };
    let found = AsyncExecutor::query(db, &sql, &args).await?;
    *relay.found() = found;
    let sums = by_collection.sum(&relay, column)?;
    Ok(sums.into_iter().map(|(k, n)| (k, n.unwrap_or(0))).collect())
}

/// Stands between the query builder, whose sums by group only take a
/// connection that blocks its thread, and one that waits aside. It notes the
/// statement the builder writes, and then gives the builder the rows that
/// were found for it.
#[derive(Default)]
struct Relay {
    asked: Mutex<Option<(String, Vec<Value>)>>,
    found: Mutex<Vec<Row>>,
}

impl Relay {
    fn asked(&self) -> MutexGuard<'_, Option<(String, Vec<Value>)>> {
        self.asked.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn found(&self) -> MutexGuard<'_, Vec<Row>> {
        self.found.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Executor for Relay {
    type Dialect = Postgres;

    fn query(&self, sql: &str, args: &[Value]) -> stormbreaker::Result<Vec<Row>> {
        *self.asked() = Some((sql.to_owned(), args.to_vec()));
        Ok(std::mem::take(&mut *self.found()))
    }

    fn execute(&self, _: &str, _: &[Value]) -> stormbreaker::Result<u64> {
        let why = "sums by group only read".to_owned();
        Err(stormbreaker::Error::Unsupported(why))
    }
}

/// A passage as the page of its document shows it: its id, its number, its
/// text, and when it starts and ends in a recording.
pub type Shown = (String, i32, String, f64, f64);

/// A document's passages in order.
pub async fn passages(db: &AsyncPgDb, document: &str) -> Result<Vec<Shown>, Error> {
    type P = tables::Passage;
    let shown = (P::ID, P::NUMBER, P::TEXT, P::START_SECONDS, P::END_SECONDS);
    P::query()
        .filter(P::DOCUMENT_ID.eq(document.to_owned()))
        .order_by(P::NUMBER.asc())
        .limit(MAX_PASSAGES)
        .project_async(db, shown)
        .await
        .map_err(|e| internal("document passages", e))
}
