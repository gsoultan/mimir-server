// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! `GetDatabaseInfo`: where the database is, how large, and what is in it.
//! internal/api/settings.go and internal/store's `Stats`.

use std::rc::Rc;

use chrono::{DateTime, Utc};
use kakarot::{grpcx, Ctx, Result};
use mimir_api::mimir::v1 as pb;
use mimir_store as tables;
use mimir_store::schema::SCHEMA_VERSION;
use serde::Deserialize;
use stormbreaker::driver::postgres::AsyncPgDb;
use stormbreaker::prelude::*;

use super::service::{endpoint, Settings};
use super::store;
use crate::accounts::service::{timestamp, SettingsService};
use crate::auth::internal;
use crate::background::janitor::KEY_TRIM;
use crate::db::Database;
use crate::dburl::redact;

/// The bytes in one of PostgreSQL's pages, unless it was built with others.
const PAGE: i64 = 8 << 10;

/// PostgreSQL's own list of the tables, indexes and other relations of a
/// database. Only read.
#[derive(Model, Debug, Clone)]
#[storm(table = "pg_class")]
struct PgClass {
    #[storm(primary_key)]
    relname: String,
    /// How many pages it had when it was last vacuumed or analyzed.
    relpages: i32,
    /// Whether it belongs to all databases of the server.
    relisshared: bool,
}

/// What the janitor notes after each run: Go's `TrimRecord`.
#[derive(Deserialize)]
struct Trimmed {
    /// RFC 3339.
    time: String,
    rows: i64,
}

/// When the janitor last ran and how many rows went, if `raw` says so.
fn trimmed(raw: &str) -> Option<(DateTime<Utc>, i64)> {
    let t: Trimmed = serde_json::from_str(raw).ok()?;
    let time = DateTime::parse_from_rfc3339(&t.time).ok()?;
    Some((time.to_utc(), t.rows))
}

/// Adds the call to `settings`. `log` is where the audit log is kept, the
/// main database unless it has one of its own.
pub fn add_calls(settings: &grpcx::Service<SettingsService>, s: Settings, log: Database) {
    let answer = async move |s: &Settings, _: Ctx, _: pb::GetDatabaseInfoRequest| {
        database_info(s, &log).await
    };
    settings.unary("GetDatabaseInfo", endpoint(&Rc::new(s), answer));
}

async fn database_info(s: &Settings, log: &Database) -> Result<pb::GetDatabaseInfoResponse> {
    let url = s.db.url().unwrap_or_default();
    let log_path = log.url().filter(|l| *l != url).map(redact);
    let db = s.db().await?;
    let mut res = pb::GetDatabaseInfoResponse {
        kind: "postgres".to_owned(),
        path: redact(url),
        size_bytes: size(&db).await?,
        // The server only starts on a schema that is at its version.
        schema_version: SCHEMA_VERSION,
        latest_schema_version: SCHEMA_VERSION,
        models: count::<tables::MlModel>(&db).await?,
        users: count::<tables::User>(&db).await?,
        deliveries: count::<tables::Delivery>(&db).await?,
        log_path: log_path.unwrap_or_default(),
        ..Default::default()
    };
    let raw = store::get(&db, None, KEY_TRIM).await.unwrap_or_default();
    drop(db);
    if let Some((time, rows)) = trimmed(&raw) {
        res.last_trim_time = Some(timestamp(time));
        res.last_trim_rows = rows;
    }
    let log = log.get().await.map_err(|e| internal("log database", e))?;
    res.audit_events = count::<tables::AuditEvent>(&log).await?;
    Ok(res)
}

/// About how many bytes the database takes on disk: the pages its tables
/// and indexes had when PostgreSQL last counted them. Go asks
/// `pg_database_size`, which the query builder can't say; this is a little
/// under it, and leaves out what was added since.
async fn size(db: &AsyncPgDb) -> Result<i64> {
    let pages = PgClass::query()
        .filter(PgClass::RELISSHARED.eq(false))
        .count_by_async(db, PgClass::RELPAGES)
        .await
        .map_err(|e| internal("database size", e))?;
    let pages = pages.iter().fold(0i64, |sum, (pages, relations)| {
        sum.saturating_add(i64::from(*pages).max(0).saturating_mul(*relations))
    });
    Ok(pages.saturating_mul(PAGE))
}

async fn count<M>(db: &AsyncPgDb) -> Result<i32>
where
    M: Model,
    AsyncPgDb: stormbreaker::shard::Reaches<M::Shard>,
{
    let n = M::query()
        .count_async(db)
        .await
        .map_err(|e| internal("count rows", e))?;
    Ok(i32::try_from(n).unwrap_or(i32::MAX))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn what_the_janitor_noted() {
        let (time, rows) = trimmed(r#"{"time":"2026-11-02T07:00:01.5+07:00","rows":12}"#).unwrap();
        assert_eq!(time.to_rfc3339(), "2026-11-02T00:00:01.500+00:00");
        assert_eq!(rows, 12);
        assert!(trimmed("").is_none() && trimmed("{}").is_none());
        assert!(trimmed(r#"{"time":"yesterday","rows":1}"#).is_none());
    }
}
