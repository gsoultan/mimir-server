// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Connection strings typed into datasets, scorings, visit plans and
//! forecasts, as servers before saved connections kept them, moved to saved
//! connections: internal/store/connections.go's `adoptConnections`.

use std::collections::{HashMap, HashSet};

use mimir_store as tables;
use serde_json::Value;
use stormbreaker::driver::postgres::{PgDb, PgTx};
use stormbreaker::prelude::*;

use super::database::{now, wrong, Error};
use crate::connections::{conns, Settings};
use crate::gourl;
use crate::secret::SecretBox;
use crate::webhooks::store::DEFAULT_TEAM;

/// Moves them all: one connection for each different string of a team.
/// Returns how many it made.
pub fn typed_sources(db: &PgDb, secrets: &SecretBox) -> Result<usize, Error> {
    match adopt(db, secrets) {
        // Another server starting now named one the same; its rows are
        // claimed, so a second look finds what is left.
        Err(Adopt::NameTaken) => adopt(db, secrets),
        other => other,
    }
    .map_err(Adopt::into_error)
}

/// Why typed-in connection strings weren't moved.
enum Adopt {
    /// A connection of that name appeared meanwhile.
    NameTaken,
    Failed(Error),
}

impl Adopt {
    fn into_error(self) -> Error {
        match self {
            Adopt::NameTaken => Error::Other(
                "store: save connections: store: a connection with that name exists".to_owned(),
            ),
            Adopt::Failed(e) => e,
        }
    }
}

impl From<stormbreaker::Error> for Adopt {
    fn from(e: stormbreaker::Error) -> Adopt {
        if matches!(&e, stormbreaker::Error::Constraint { .. }) {
            return Adopt::NameTaken;
        }
        Adopt::Failed(Error::Other(format!("store: save connections: {e}")))
    }
}

/// A row that reads through a connection string of its own.
struct Typed {
    holder: Holder,
    id: String,
    team: String,
    driver: String,
    dsn: String,
}

/// The tables such rows live in.
#[derive(Clone, Copy)]
enum Holder {
    Dataset,
    Scoring,
    VisitPlan,
    VisitForecast,
}

/// The rows of one table that hold a connection string and no connection.
macro_rules! typed_rows {
    ($tx:expr, $secrets:expr, $rows:expr, $model:ident, $context:literal) => {
        for r in tables::$model::query()
            .filter(tables::$model::CONNECTION_ID.eq(String::new()))
            .filter(tables::$model::DSN.ne(String::new()))
            .all($tx)?
        {
            let dsn = $secrets
                .open(&r.dsn, &format!(concat!($context, ".dsn:{}"), r.id))
                .map_err(|e| {
                    Adopt::Failed(wrong(
                        &e,
                        format!(
                            concat!("store: save connections: store: ", $context, ".dsn: {}"),
                            e
                        ),
                    ))
                })?;
            $rows.push(Typed {
                holder: Holder::$model,
                id: r.id,
                team: r.team_id.unwrap_or_default(),
                driver: r.driver,
                dsn,
            });
        }
    };
}

fn adopt(db: &PgDb, secrets: &SecretBox) -> Result<usize, Adopt> {
    let tx = db.begin()?;
    let mut rows: Vec<Typed> = Vec::new();
    typed_rows!(&tx, secrets, rows, Dataset, "datasets");
    typed_rows!(&tx, secrets, rows, Scoring, "scorings");
    typed_rows!(&tx, secrets, rows, VisitPlan, "visit_plans");
    typed_rows!(&tx, secrets, rows, VisitForecast, "visit_forecasts");
    if rows.is_empty() {
        return Ok(0);
    }
    let mut made = 0;
    let mut teams: HashMap<String, Saved> = HashMap::new();
    for row in rows {
        if !teams.contains_key(&row.team) {
            teams.insert(row.team.clone(), Saved::of(&tx, secrets, &row.team)?);
        }
        let Some(saved) = teams.get_mut(&row.team) else {
            continue;
        };
        let source = (row.driver.clone(), row.dsn.clone());
        let id = match saved.by_source.get(&source) {
            Some(id) => id.clone(),
            None => {
                let Ok((kind, settings, secret)) = from_source(&row.driver, &row.dsn) else {
                    continue; // a driver this server no longer reads; leave it
                };
                let name = saved.free_name(&name(&kind, &settings));
                let id = save(&tx, secrets, &row.team, &name, &kind, &settings, &secret)?;
                saved.by_source.insert(source, id.clone());
                made += 1;
                id
            }
        };
        claim(&tx, &row, &id)?;
    }
    tx.commit()?;
    Ok(made)
}

/// A team's connections while strings are moved.
struct Saved {
    names: HashSet<String>,
    /// The id of the connection for a driver and string.
    by_source: HashMap<(String, String), String>,
}

impl Saved {
    fn of(tx: &PgTx, secrets: &SecretBox, team: &str) -> Result<Saved, Adopt> {
        let mut saved = Saved {
            names: HashSet::new(),
            by_source: HashMap::new(),
        };
        for c in tables::Connection::query()
            .filter(tables::Connection::TEAM_ID.eq(Some(team.to_owned())))
            .all(tx)?
        {
            // One already saved with the same string is used again.
            if let Ok(secret) = secrets.open(&c.secret, &format!("connections.secret:{}", c.id)) {
                let source = conns::source(&c.kind, &Settings::from_json(&c.settings), &secret);
                saved.by_source.insert(source, c.id);
            }
            saved.names.insert(c.name);
        }
        Ok(saved)
    }

    /// `name`, or `name (2)` and on when the team has one, taken.
    fn free_name(&mut self, name: &str) -> String {
        let mut free = name.to_owned();
        let mut n = 2;
        while self.names.contains(&free) {
            free = format!("{name} ({n})");
            n += 1;
        }
        // Go keeps 100 bytes.
        let mut end = free.len().min(100);
        while !free.is_char_boundary(end) {
            end -= 1;
        }
        free.truncate(end);
        self.names.insert(free.clone());
        free
    }
}

fn save(
    tx: &PgTx,
    secrets: &SecretBox,
    team: &str,
    name: &str,
    kind: &str,
    settings: &Settings,
    secret: &str,
) -> Result<String, Adopt> {
    let id = crate::accounts::store::new_id();
    let sealed = secrets
        .seal(secret, &format!("connections.secret:{id}"))
        .map_err(|e| Adopt::Failed(Error::Other(e.to_string())))?;
    let team = if team.is_empty() { DEFAULT_TEAM } else { team };
    tables::Connection {
        id: id.clone(),
        create_time: now(),
        name: name.to_owned(),
        team_id: Some(team.to_owned()),
        kind: kind.to_owned(),
        settings: conns::settings_json(settings),
        secret: sealed,
        check_time: None,
        check_ok: false,
        check_message: String::new(),
        created_by: String::new(),
    }
    .insert(tx)?;
    Ok(id)
}

/// Sets a row's connection while it has none.
fn claim(tx: &PgTx, row: &Typed, connection: &str) -> Result<(), Adopt> {
    macro_rules! set {
        ($model:ident) => {
            tables::$model::query()
                .filter(tables::$model::ID.eq(row.id.clone()))
                .filter(tables::$model::CONNECTION_ID.eq(String::new()))
                .update(
                    tx,
                    vec![tables::$model::CONNECTION_ID.set(connection.to_owned())],
                )?
        };
    }
    match row.holder {
        Holder::Dataset => set!(Dataset),
        Holder::Scoring => set!(Scoring),
        Holder::VisitPlan => set!(VisitPlan),
        Holder::VisitForecast => set!(VisitForecast),
    };
    Ok(())
}

/// Reads a stored driver and string into a kind, fields and secret: Go's
/// `conns.FromSource`.
fn from_source(driver: &str, dsn: &str) -> Result<(String, Settings, String), ()> {
    match driver {
        conns::REMOTE => through_workers(dsn),
        "postgres" | "mysql" | "sqlite" => {
            let (settings, secret) = conns::parse(driver, dsn).unwrap_or_else(|_| {
                let raw = Settings {
                    raw: true,
                    ..Settings::default()
                };
                (raw, dsn.to_owned())
            });
            Ok((driver.to_owned(), settings, secret))
        }
        "s3" => {
            let v = object(dsn)?;
            let kind = match text(&v, "provider") {
                k if k.is_empty() => "s3".to_owned(),
                k => k,
            };
            let settings = Settings {
                endpoint: text(&v, "endpoint"),
                region: text(&v, "region"),
                account_id: text(&v, "account_id"),
                bucket: text(&v, "bucket"),
                access_key_id: text(&v, "access_key_id"),
                ..Settings::default()
            };
            Ok((kind, settings, text(&v, "secret_access_key")))
        }
        "webapi" => {
            let v = object(dsn)?;
            // The fields have the names the settings column gives them.
            let secret = text(&v, "secret");
            Ok(("webapi".to_owned(), Settings::from_json(&v), secret))
        }
        _ => Err(()),
    }
}

/// A database read through workers holds their ids and its own string.
fn through_workers(dsn: &str) -> Result<(String, Settings, String), ()> {
    let v = object(dsn)?;
    let driver = text(&v, "driver");
    let via = Settings::from_json(&serde_json::json!({ "via": v.get("workers") })).via;
    if via.is_empty() || !conns::remote_driver(&driver) {
        return Err(());
    }
    let (kind, settings, secret) = from_source(&driver, &text(&v, "dsn"))?;
    Ok((kind, Settings { via, ..settings }, secret))
}

fn object(json: &str) -> Result<Value, ()> {
    serde_json::from_str(json).map_err(drop)
}

fn text(v: &Value, key: &str) -> String {
    v.get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

/// Suggests a name for a connection moved over from a stored string: Go's
/// `conns.Name`.
fn name(kind: &str, s: &Settings) -> String {
    match kind {
        "postgres" | "mysql" if s.raw || s.database.is_empty() => {
            let system = if kind == "mysql" {
                "MySQL"
            } else {
                "PostgreSQL"
            };
            format!("{system} database")
        }
        "postgres" | "mysql" => format!("{} on {}", s.database, s.host),
        "sqlite" => s.path.rsplit('/').next().unwrap_or_default().to_owned(),
        "s3" | "r2" | "other" => format!("Bucket {}", s.bucket),
        "webapi" => match gourl::parse(&s.address) {
            Ok(u) if !u.host.is_empty() => u.host,
            _ => "Connection".to_owned(),
        },
        _ => "Connection".to_owned(),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn stored_strings_become_connections() {
        let (kind, s, secret) = from_source("postgres", "postgres://u:p@db:5432/shop").unwrap();
        assert_eq!((kind.as_str(), secret.as_str()), ("postgres", "p"));
        assert_eq!(name(&kind, &s), "shop on db");
        let (kind, s, secret) = from_source("mysql", "not a dsn").unwrap();
        assert!(s.raw && secret == "not a dsn");
        assert_eq!(name(&kind, &s), "MySQL database");
        let (kind, s, _) = from_source("sqlite", "/data/x/shop.db").unwrap();
        assert_eq!(name(&kind, &s), "shop.db");
        let bucket = r#"{"provider":"r2","bucket":"b1","access_key_id":"k","secret_access_key":"s","account_id":"a"}"#;
        let (kind, s, secret) = from_source("s3", bucket).unwrap();
        assert_eq!((kind.as_str(), secret.as_str()), ("r2", "s"));
        assert_eq!(name(&kind, &s), "Bucket b1");
        let remote = r#"{"workers":["w1"],"driver":"postgres","dsn":"postgres://u:p@db/shop"}"#;
        let (kind, s, _) = from_source("worker", remote).unwrap();
        assert_eq!(
            (kind.as_str(), s.via.as_slice()),
            ("postgres", &["w1".to_owned()][..])
        );
        let api = r#"{"address":"https://api.example.com/x","auth":"key","secret":"s"}"#;
        let (kind, s, secret) = from_source("webapi", api).unwrap();
        assert_eq!(secret, "s");
        assert_eq!(name(&kind, &s), "api.example.com");
        assert!(from_source("oracle", "x").is_err());
        assert!(from_source("worker", r#"{"driver":"sqlite","workers":["w"]}"#).is_err());
    }

    #[test]
    fn names_are_free_and_short() {
        let mut saved = Saved {
            names: HashSet::from(["a on b".to_owned()]),
            by_source: HashMap::new(),
        };
        assert_eq!(saved.free_name("a on b"), "a on b (2)");
        assert_eq!(saved.free_name("a on b"), "a on b (3)");
        assert_eq!(saved.free_name(&"é".repeat(80)).len(), 100);
        assert_eq!(saved.free_name(&format!("x{}", "é".repeat(80))).len(), 99);
    }
}
