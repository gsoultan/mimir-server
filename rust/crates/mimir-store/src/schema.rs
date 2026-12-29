// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Bringing a database to this version's schema, as the Go store does when
//! it opens one (internal/store/store.go, `migrate` and `openLog`). The
//! schema comes from the models alone. While the Go server still owns an
//! installation's schema this one only reads it; see
//! [`schema_plan`](crate::schema_plan).

use chrono::{DateTime, Utc};
use stormbreaker::driver::postgres::PgDb;
use stormbreaker::migrate::{self, AutoOptions, Change, ChangeKind, Object, Plan};
use stormbreaker::prelude::*;
use stormbreaker::schema::TableDef;

/// The number of the newest migration the Go server ships with this
/// schema: internal/store/migrations. Backups and the About page name it.
pub const SCHEMA_VERSION: i32 = 54;

/// The `audit_events` table as a separate log database keeps it: the same
/// columns and indexes as [`AuditEvent`](crate::AuditEvent), with the team
/// as a plain id, since the teams it names live in the main database. Go:
/// `tables.LogAuditEvent`.
#[derive(Model, Debug, Clone, PartialEq)]
#[storm(
    table = "audit_events",
    index(
        name = "ix_audit_events_target_time_id",
        columns("target", "time DESC", "id DESC")
    ),
    index(name = "ix_audit_events_team_id_id", columns("team_id", "id DESC")),
    index(name = "ix_audit_events_time", columns("time"), using = "brin")
)]
pub struct LogAuditEvent {
    #[storm(primary_key)]
    pub id: String,
    pub time: DateTime<Utc>,
    pub actor: String,
    pub action: String,
    #[storm(default = "''::text")]
    pub target: String,
    #[storm(default = "''::text")]
    pub detail: String,
    pub team_id: Option<String>,
}

/// Every table of a separate log database.
pub fn log_tables() -> [&'static TableDef; 1] {
    [LogAuditEvent::TABLE]
}

/// What may be replaced without asking: neither an index nor a check holds
/// data. A dropped table or column is refused.
fn replaceable(change: &Change) -> bool {
    matches!(change.object, Object::Index | Object::Check)
}

fn options() -> AutoOptions {
    AutoOptions::default().accept(replaceable)
}

fn wanted(log: bool) -> Vec<&'static TableDef> {
    if log {
        log_tables().to_vec()
    } else {
        crate::tables().to_vec()
    }
}

/// Brings the main database, or with `log` the audit log's own, to this
/// version's schema, in one transaction. Returns the steps it took. One
/// that could lose data is refused, and then nothing is changed: the
/// database is most likely a newer version's.
pub fn bring_up(db: &PgDb, log: bool) -> stormbreaker::Result<Plan> {
    migrate::auto(db, &wanted(log), options())
}

/// Whether the database has none of this server's tables, so that making
/// them can't touch anything another server looks after.
pub fn is_new(db: &PgDb, log: bool) -> stormbreaker::Result<bool> {
    let wanted = wanted(log);
    let plan = migrate::plan(db, &wanted, &options().declared_only())?;
    let missing = plan
        .changes
        .iter()
        .filter(|c| c.kind == ChangeKind::CreateTable)
        .count();
    Ok(missing == wanted.len())
}

/// Whether the database has no tables at all yet, so that a backup can go
/// into it without replacing anything.
pub fn is_empty(db: &PgDb) -> stormbreaker::Result<bool> {
    let plan = migrate::plan(db, &[], &options())?;
    Ok(!plan.changes.iter().any(|c| c.kind == ChangeKind::DropTable))
}

/// One change [`bring_up`] would make.
#[derive(Clone, Debug, PartialEq)]
pub struct Step {
    pub sql: String,
    /// Whether it would be refused because it could lose data, and why.
    pub refused: Option<String>,
}

/// What [`bring_up`] would change, without changing it. Unlike
/// [`schema_plan`](crate::schema_plan) it looks at every table there is,
/// so what only a newer version has shows as refused.
pub fn steps(db: &PgDb, log: bool) -> stormbreaker::Result<Vec<Step>> {
    let plan = migrate::plan(db, &wanted(log), &options())?;
    Ok(plan
        .changes
        .into_iter()
        .map(|c| Step {
            refused: (c.destructive && !replaceable(&c)).then(|| {
                let why = c.why.clone().unwrap_or_else(|| "destructive".to_owned());
                format!("{}.{}: {why}", c.table, c.name)
            }),
            sql: c.statements.iter().map(|s| format!("{s};\n")).collect(),
        })
        .collect())
}
