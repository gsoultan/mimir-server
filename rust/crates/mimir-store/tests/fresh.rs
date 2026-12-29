// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! A database made from the models alone must be the one the Go migrations
//! make. Run with MIMIR_TEST_DATABASE_URL set to a database the Go server
//! has set up, on a server where its user may make databases, and with
//! pg_dump on PATH: it sees everything there is, also what stormbreaker
//! does not read back.

use std::collections::BTreeSet;
use std::process::Command;

use mimir_store::schema;
use stormbreaker::driver::postgres::PgDb;
use stormbreaker::Executor;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

/// What the models can't say and stormbreaker makes differently: a unique
/// column is a unique index there, a UNIQUE constraint (which is one with
/// an entry in pg_constraint) in the Go migrations.
const UNIQUE: [(&str, &str, &str); 11] = [
    ("api_keys", "uq_api_keys_secret_hash", "secret_hash"),
    ("architectures", "uq_architectures_name", "name"),
    (
        "benchmark_scores",
        "uq_benchmark_scores_benchmark_id_model_id",
        "benchmark_id, model_id",
    ),
    (
        "connections",
        "uq_connections_team_id_name",
        "team_id, name",
    ),
    ("sessions", "uq_sessions_token_hash", "token_hash"),
    (
        "sign_in_identities",
        "uq_sign_in_identities_issuer_subject",
        "issuer, subject",
    ),
    ("teams", "uq_teams_name", "name"),
    (
        "user_templates",
        "uq_user_templates_team_id_name",
        "team_id, name",
    ),
    ("users", "uq_users_email", "email"),
    (
        "visit_plan_salespersons",
        "uq_visit_plan_salespersons_plan_id_salesperson_id",
        "plan_id, salesperson_id",
    ),
    ("workers", "uq_workers_token_hash", "token_hash"),
];

/// A database of its own, dropped at the end.
struct Fresh {
    admin: PgDb,
    name: String,
    url: String,
}

impl Fresh {
    fn new(base: &str, what: &str) -> Result<Fresh> {
        let admin = PgDb::connect(base)?;
        let name = format!("mimir_infra_{what}_{}", std::process::id());
        let (server, _) = base.rsplit_once('/').ok_or("the URL names no database")?;
        admin.execute(&format!("CREATE DATABASE {name}"), &[])?;
        let url = format!("{server}/{name}");
        Ok(Fresh { admin, name, url })
    }
}

impl Drop for Fresh {
    fn drop(&mut self) {
        let drop = format!("DROP DATABASE IF EXISTS {} WITH (FORCE)", self.name);
        if let Err(e) = self.admin.execute(&drop, &[]) {
            eprintln!("{drop}: {e}");
        }
    }
}

/// Every statement of the database's schema, with the columns of a table
/// in name order: columns are added over the years by migrations, all at
/// once here, and nothing asks for them by place.
fn schema_of(url: &str) -> Result<Option<BTreeSet<String>>> {
    let out = match Command::new("pg_dump")
        .args(["--schema-only", "--no-owner", "--no-privileges", url])
        .output()
    {
        Ok(out) => out,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).into_owned().into());
    }
    let text = String::from_utf8(out.stdout)?;
    let text: Vec<&str> = text
        .lines()
        .filter(|l| !l.starts_with("--") && !l.starts_with('\\') && !l.trim().is_empty())
        .collect();
    let mut found = BTreeSet::new();
    for statement in text.join("\n").split(";\n") {
        let Some((head, body)) = statement
            .split_once(" (\n")
            .filter(|_| statement.starts_with("CREATE TABLE"))
        else {
            found.insert(statement.split_whitespace().collect::<Vec<_>>().join(" "));
            continue;
        };
        let mut columns: Vec<&str> = body
            .trim_end_matches("\n)")
            .lines()
            .map(|l| l.trim().trim_end_matches(','))
            .collect();
        columns.sort_unstable();
        found.insert(format!("{head} ({})", columns.join(", ")));
    }
    Ok(Some(found))
}

#[test]
fn a_new_database_is_the_one_the_migrations_make() -> Result<()> {
    let Ok(go) = std::env::var("MIMIR_TEST_DATABASE_URL") else {
        eprintln!("MIMIR_TEST_DATABASE_URL is not set; skipping");
        return Ok(());
    };
    let fresh = Fresh::new(&go, "fresh")?;
    let db = PgDb::connect(&fresh.url)?;
    let steps = schema::steps(&db, false)?;
    assert!(steps.len() > 40 && steps.iter().all(|s| s.refused.is_none()));
    assert_eq!(schema::bring_up(&db, false)?.changes.len(), steps.len());
    // It is up to date now, for this check and for the one an existing
    // database gets.
    assert_eq!(schema::steps(&db, false)?, []);
    assert!(mimir_store::schema_plan(&db)?.is_empty());

    let (Some(want), Some(got)) = (schema_of(&go)?, schema_of(&fresh.url)?) else {
        eprintln!("no pg_dump; the schemas are compared as stormbreaker sees them only");
        return Ok(());
    };
    let constraints: BTreeSet<String> = UNIQUE
        .iter()
        .map(|(table, name, columns)| {
            format!("ALTER TABLE ONLY public.{table} ADD CONSTRAINT {name} UNIQUE ({columns})")
        })
        .collect();
    let indexes: BTreeSet<String> = UNIQUE
        .iter()
        .map(|(table, name, columns)| {
            format!("CREATE UNIQUE INDEX {name} ON public.{table} USING btree ({columns})")
        })
        .collect();
    let missing: BTreeSet<String> = want.difference(&got).cloned().collect();
    let extra: BTreeSet<String> = got.difference(&want).cloned().collect();
    assert_eq!(missing, constraints, "what only the Go migrations make");
    assert_eq!(extra, indexes, "what only the models make");
    Ok(())
}

/// A log database of its own has its one table, without the link to teams.
#[test]
fn a_new_log_database() -> Result<()> {
    let Ok(go) = std::env::var("MIMIR_TEST_DATABASE_URL") else {
        eprintln!("MIMIR_TEST_DATABASE_URL is not set; skipping");
        return Ok(());
    };
    let fresh = Fresh::new(&go, "log")?;
    let db = PgDb::connect(&fresh.url)?;
    assert_eq!(schema::bring_up(&db, true)?.changes.len(), 4);
    assert_eq!(schema::steps(&db, true)?, []);
    // The main database's tables are not what a log database holds, so a
    // mix-up is refused rather than dropping them.
    db.execute("CREATE TABLE teams (id text PRIMARY KEY)", &[])?;
    let steps = schema::steps(&db, true)?;
    assert_eq!(steps.len(), 1);
    assert!(steps[0].refused.is_some());
    assert!(schema::bring_up(&db, true).is_err());
    Ok(())
}
