// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Databases made from the models, and one the last Go server left behind.
//! Run with MIMIR_TEST_DATABASE_URL set to a database on a server where its
//! user may make others, and with psql and pg_dump on PATH: pg_dump sees
//! everything there is, also what stormbreaker does not read back.

use std::collections::BTreeSet;
use std::process::Command;

use chrono::DateTime;
use mimir_store::{schema, Team};
use stormbreaker::driver::postgres::PgDb;
use stormbreaker::{Crud, Executor, Model};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

/// What the models can't say and stormbreaker makes differently: a unique
/// column is a unique index there, a UNIQUE constraint (which is one with
/// an entry in pg_constraint) in what the Go server made.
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
/// in name order: columns are added over the years to a database that is
/// there, all at once to a new one, and nothing asks for them by place.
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

/// The database the tests may make others beside.
fn base() -> Option<String> {
    let url = std::env::var("MIMIR_TEST_DATABASE_URL").ok();
    if url.is_none() {
        eprintln!("MIMIR_TEST_DATABASE_URL is not set; skipping");
    }
    url
}

/// The models and their number go together: `testdata/schema.sql` is what
/// making a database takes, under the number it had then. After a change to
/// the models, raise `SCHEMA_VERSION` and run this once with
/// MIMIR_WRITE_SCHEMA=1.
#[test]
fn a_change_to_the_models_has_a_new_number() -> Result<()> {
    let Some(base) = base() else { return Ok(()) };
    let fresh = Fresh::new(&base, "number")?;
    let db = PgDb::connect(&fresh.url)?;
    let mut now = format!("-- schema {}\n", schema::SCHEMA_VERSION);
    for step in schema::steps(&db, false)? {
        assert_eq!(step.refused, None);
        now.push_str(&step.sql);
    }
    let kept = concat!(env!("CARGO_MANIFEST_DIR"), "/testdata/schema.sql");
    if std::env::var_os("MIMIR_WRITE_SCHEMA").is_some() {
        std::fs::write(kept, &now)?;
    }
    let was = std::fs::read_to_string(kept)?;
    assert!(
        was == now,
        "the models changed: raise SCHEMA_VERSION, then run this with MIMIR_WRITE_SCHEMA=1"
    );
    Ok(())
}

/// A database the last server written in Go left behind is taken over as it
/// is, with what is in it.
#[test]
fn the_go_servers_database_is_taken_over() -> Result<()> {
    let Some(base) = base() else { return Ok(()) };
    let old = Fresh::new(&base, "old")?;
    let dump = concat!(env!("CARGO_MANIFEST_DIR"), "/testdata/last-go-schema.sql");
    let restored = Command::new("psql")
        .args(["-q", "-v", "ON_ERROR_STOP=1", "-o", "/dev/null", "-f", dump])
        .arg(&old.url)
        .output();
    match restored {
        Ok(out) => assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        ),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            eprintln!("no psql; skipping");
            return Ok(());
        }
        Err(e) => return Err(e.into()),
    }
    let db = PgDb::connect(&old.url)?;
    let mut team = Team {
        id: "t1".into(),
        name: "Sales".into(),
        create_time: DateTime::UNIX_EPOCH,
    };
    team.insert(&db)?;
    let steps = schema::steps(&db, false)?;
    assert!(steps.iter().all(|s| s.refused.is_none()), "{steps:?}");
    let mut taken = schema::bring_up(&db, false)?.changes;
    assert_eq!(taken.len(), steps.len());
    // Nothing had to change for the first schema without Go, number 54.
    if schema::SCHEMA_VERSION == 54 {
        assert!(taken.is_empty(), "{taken:?}");
    }
    taken = schema::bring_up(&db, false)?.changes;
    assert!(taken.is_empty(), "{taken:?}");
    assert_eq!(Team::query().all(&db)?, [team]);

    // It is the database this version makes, but for how unique columns are
    // kept.
    let new = Fresh::new(&base, "new")?;
    let db = PgDb::connect(&new.url)?;
    schema::bring_up(&db, false)?;
    assert_eq!(schema::steps(&db, false)?, []);
    let (Some(was), Some(is)) = (schema_of(&old.url)?, schema_of(&new.url)?) else {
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
    let missing: BTreeSet<String> = was.difference(&is).cloned().collect();
    let extra: BTreeSet<String> = is.difference(&was).cloned().collect();
    assert_eq!(missing, constraints, "what only the Go server made");
    assert_eq!(extra, indexes, "what only the models make");
    Ok(())
}

/// A log database of its own has its one table, without the link to teams.
#[test]
fn a_new_log_database() -> Result<()> {
    let Some(base) = base() else { return Ok(()) };
    let fresh = Fresh::new(&base, "log")?;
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
