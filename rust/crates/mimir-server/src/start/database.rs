// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Opening the server's databases and data folder, as internal/store's
//! `Open` does: the folders, the schema, the first team, secrets still kept
//! in plain text, and typed-in connection strings moved to saved
//! connections. All of it waits on the database, so it runs before the
//! server does, or on a thread that may block.

use std::path::Path;
use std::time::{Duration, SystemTime};

use chrono::Utc;
use mimir_store::{self as tables, schema};
use stormbreaker::driver::postgres::{PgDb, PgTx};
use stormbreaker::prelude::*;

use crate::config::plain;
use crate::dburl::{redact, Target};
use crate::secret::{SecretBox, SecretError, PREFIX};
use crate::webhooks::store::DEFAULT_TEAM;

use super::adopt;

/// How long an unfinished upload stays before a start removes it: Go's
/// `staleTemp`.
const STALE: Duration = Duration::from_secs(6 * 60 * 60);

/// Who looks after the schema of a database that has one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Schema {
    /// The Go server: an existing schema is compared with this server's
    /// and left as it is. A database with none of the tables gets them.
    Check,
    /// This server: the schema is brought up to its own.
    Apply,
}

/// Who looks after the schema today. Becomes [`Schema::Apply`] when the Go
/// server is gone.
pub const SCHEMA: Schema = Schema::Check;

/// Why the store didn't open.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    /// The database holds secrets sealed with another key.
    WrongKey(String),
    Other(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::WrongKey(why) | Error::Other(why) => f.write_str(why),
        }
    }
}

/// An error of a store call, named after what it was doing.
fn failed(what: &str) -> impl Fn(stormbreaker::Error) -> Error + '_ {
    move |e| Error::Other(format!("store: {what}: {e}"))
}

/// What to open.
#[derive(Clone, Copy)]
pub struct Plan<'a> {
    pub database_url: &'a str,
    /// The audit log's own database; empty when it is the main one.
    pub log_database_url: &'a str,
    pub data: &'a str,
    pub secrets: &'a SecretBox,
    pub schema: Schema,
}

/// What opening came to.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Opened {
    /// Schema steps applied to both databases.
    pub steps: usize,
    /// Plain secrets sealed.
    pub sealed: usize,
    /// Saved connections made for typed-in ones.
    pub adopted: usize,
    /// How the schema differs from this server's, when it was only
    /// checked; empty when it doesn't.
    pub differs: String,
}

/// Opens the store once: everything Go's `Open` does before it returns.
/// The server's cores then connect on their own.
pub fn open(plan: &Plan<'_>) -> Result<Opened, Error> {
    folders(plan.data)?;
    let mut opened = Opened::default();
    let db = connect(plan.database_url).map_err(Error::Other)?;
    let result = prepare(&db, plan, &mut opened);
    db.close();
    result?;
    if separate_log(plan) {
        let log = connect(plan.log_database_url)
            .map_err(|e| Error::Other(format!("log database: {e}")))?;
        let result =
            bring_up(&log, true, plan.schema, &mut opened).map_err(failed("migrate log database"));
        log.close();
        result?;
    }
    Ok(opened)
}

fn separate_log(plan: &Plan<'_>) -> bool {
    !plan.log_database_url.is_empty() && plan.log_database_url != plan.database_url
}

fn prepare(db: &PgDb, plan: &Plan<'_>, opened: &mut Opened) -> Result<(), Error> {
    bring_up(db, false, plan.schema, opened).map_err(failed("migrate"))?;
    if !opened.differs.is_empty() {
        // The rest reads tables that may lack a column.
        return Ok(());
    }
    first_team(db).map_err(failed("first team"))?;
    opened.sealed = seal_plain(db, plan.secrets)?;
    opened.adopted = adopt::typed_sources(db, plan.secrets)?;
    Ok(())
}

/// Makes the folders models are kept in, and clears what stopped uploads
/// left there.
fn folders(data: &str) -> Result<(), Error> {
    let models = Path::new(data).join("models");
    let versions = models.join("versions");
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o750);
    builder
        .create(&versions)
        .map_err(|e| Error::Other(format!("store: create {}: {}", models.display(), plain(&e))))?;
    remove_stale(&models);
    remove_stale(&versions);
    Ok(())
}

/// Removes uploads a stopped server left half written, once old enough
/// that no other server can still be writing them.
fn remove_stale(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        if !entry.file_name().to_string_lossy().starts_with(".upload-") {
            continue;
        }
        let old = entry
            .metadata()
            .and_then(|m| m.modified())
            .is_ok_and(|t| SystemTime::now().duration_since(t).is_ok_and(|d| d > STALE));
        if old {
            // One that won't go is tried again at the next start.
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// A few connections to `url`, checked by opening one.
pub fn connect(url: &str) -> Result<PgDb, String> {
    let target = Target::parse(url).map_err(|e| format!("store: database URL: {e}"))?;
    let mut pool = target.pool.clone();
    pool.max_size = pool.max_size.min(2);
    PgDb::connect_with(&target.url, pool)
        .map_err(|e| format!("store: connect to {}: {e}", redact(url)))
}

/// Applies the schema, or compares it when another server looks after it.
fn bring_up(db: &PgDb, log: bool, owner: Schema, opened: &mut Opened) -> stormbreaker::Result<()> {
    if owner == Schema::Apply || schema::is_new(db, log)? {
        opened.steps += schema::bring_up(db, log)?.changes.len();
        return Ok(());
    }
    if !log {
        opened.differs = mimir_store::schema_plan(db)?.sql();
    }
    Ok(())
}

/// Gives an empty database the team everything belongs to by default:
/// with no team at all nothing could be made.
fn first_team(db: &PgDb) -> stormbreaker::Result<()> {
    if tables::Team::query().count(db)? > 0 {
        return Ok(());
    }
    let made = tables::Team {
        id: DEFAULT_TEAM.to_owned(),
        name: "My team".to_owned(),
        create_time: now(),
    }
    .insert(db);
    match made {
        // Another server starting now made it.
        Err(stormbreaker::Error::Constraint { .. }) => Ok(()),
        other => other.map(drop),
    }
}

/// The time to the millisecond, as Go's store writes it.
pub(crate) fn now() -> chrono::DateTime<Utc> {
    use chrono::DurationRound as _;
    let t = Utc::now();
    t.duration_trunc(chrono::Duration::milliseconds(1))
        .unwrap_or(t)
}

/// What a check of a database for first-run setup finds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    /// The server's version, as `PostgreSQL 16.4`.
    pub version: String,
    pub has_accounts: bool,
}

/// Connects without changing anything: Go's `CheckDatabase`.
pub fn check(url: &str) -> Result<Found, String> {
    let db = connect(url)?;
    let version = db
        .pool()
        .get()
        .map_err(|e| format!("store: connect: {e}"))?
        .parameter("server_version")
        .unwrap_or_default()
        .to_owned();
    // A new database has no users table yet.
    let accounts = tables::User::query().count(&db).unwrap_or(0);
    db.close();
    Ok(Found {
        version: format!("PostgreSQL {version}"),
        has_accounts: accounts > 0,
    })
}

/// How many accounts there are.
pub fn count_users(url: &str) -> Result<i64, String> {
    let db = connect(url)?;
    let n = tables::User::query().count(&db);
    db.close();
    n.map_err(|e| format!("store: count users: {e}"))
}

/// A stored setting that isn't sealed, or "" when unset.
pub fn setting(url: &str, key: &str) -> Result<String, String> {
    let db = connect(url)?;
    let row = tables::Setting::query()
        .filter(tables::Setting::KEY.eq(key.to_owned()))
        .first(&db);
    db.close();
    row.map(|r| r.map(|r| r.value).unwrap_or_default())
        .map_err(|e| format!("store: get setting: {e}"))
}

/// Seals, in one transaction, every stored secret still in plain text, and
/// proves that every sealed one opens with this key, so a server started
/// with the wrong key stops here rather than failing each webhook later.
/// Returns how many it sealed. Go's `sealLegacy`.
///
/// A row is replaced only while it still holds the text read, so servers
/// starting together seal each row once.
fn seal_plain(db: &PgDb, secrets: &SecretBox) -> Result<usize, Error> {
    let tx = db.begin().map_err(failed("seal"))?;
    let sealed = seal_all(&tx, secrets)?;
    tx.commit().map_err(failed("seal"))?;
    Ok(sealed)
}

/// Seals one column: its rows' ids and values are read, and each plain
/// value replaced. `$bound` is what the seal is bound to besides the id.
macro_rules! seal_column {
    ($tx:expr, $secrets:expr, $model:ident, $id:ident, $value:ident, $field:ident, $key:ident,
     $table:literal, $bound:literal $(, $only:expr)?) => {{
        let mut sealed = 0;
        let rows = tables::$model::query()
            .filter(tables::$model::$value.ne(String::new()))
            .all($tx)
            .map_err(failed(concat!("seal ", $bound)))?;
        for row in rows {
            $(if !$only(row.$key.as_str()) { continue; })?
            let context = format!(concat!($bound, ":{}"), row.$key);
            let Some(new) = reseal($secrets, &row.$field, &context, $table, &row.$key)? else {
                continue;
            };
            let n = tables::$model::query()
                .filter(tables::$model::$id.eq(row.$key.clone()))
                .filter(tables::$model::$value.eq(row.$field.clone()))
                .update($tx, vec![tables::$model::$value.set(new)])
                .map_err(failed(concat!("seal ", $bound)))?;
            sealed += usize::from(n > 0);
        }
        sealed
    }};
}

/// The columns that hold secrets: Go's `sealedColumns`.
fn seal_all(tx: &PgTx, secrets: &SecretBox) -> Result<usize, Error> {
    let settings = crate::settings::store::sealed;
    Ok(seal_column!(
        tx,
        secrets,
        Webhook,
        ID,
        SECRET,
        secret,
        id,
        "webhooks",
        "webhooks.secret"
    ) + seal_column!(
        tx,
        secrets,
        Dataset,
        ID,
        DSN,
        dsn,
        id,
        "datasets",
        "datasets.dsn"
    ) + seal_column!(
        tx,
        secrets,
        Scoring,
        ID,
        DSN,
        dsn,
        id,
        "scorings",
        "scorings.dsn"
    ) + seal_column!(
        tx,
        secrets,
        Setting,
        KEY,
        VALUE,
        value,
        key,
        "settings",
        "settings.value",
        settings
    ) + seal_column!(
        tx,
        secrets,
        Connection,
        ID,
        SECRET,
        secret,
        id,
        "connections",
        "connections.secret"
    ) + seal_column!(
        tx,
        secrets,
        User,
        ID,
        TOTP_SECRET,
        totp_secret,
        id,
        "users",
        "users.totp"
    ) + seal_column!(
        tx,
        secrets,
        User,
        ID,
        TOTP_PENDING,
        totp_pending,
        id,
        "users",
        "users.totp"
    ))
}

/// The sealed form of a plain value; `None` for one already sealed, once it
/// is known to open.
fn reseal(
    secrets: &SecretBox,
    value: &str,
    context: &str,
    table: &str,
    key: &str,
) -> Result<Option<String>, Error> {
    if !value.starts_with(PREFIX) {
        return secrets
            .seal(value, context)
            .map(Some)
            .map_err(|e| Error::Other(e.to_string()));
    }
    secrets
        .open(value, context)
        .map(|_| None)
        .map_err(|e| wrong(&e, format!("store: {table} {key}: {e}")))
}

pub(super) fn wrong(e: &SecretError, text: String) -> Error {
    match e {
        SecretError::WrongKey => Error::WrongKey(text),
        _ => Error::Other(text),
    }
}
