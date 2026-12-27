// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The account repository: internal/store's access.go and teams.go reads
//! and writes for the calls served here, on stormbreaker's async API.

use std::collections::HashMap;

use chrono::{DateTime, Duration, DurationRound, Utc};
use kakarot::Error;
use mimir_store as tables;
use stormbreaker::aio::AsyncCrud;
use stormbreaker::driver::postgres::AsyncPgDb;
use stormbreaker::prelude::*;

use crate::auth::{agent_hash, internal, Access, ApiKey, Session, User, ADMIN};

/// How long nobody may use a session before it ends, before its expiry.
pub const SESSION_IDLE: Duration = Duration::days(7);

/// How stale a session's last-seen or a key's last-used time may get:
/// they are hints, not a ledger, and writing them on every call would make
/// each read a write.
const TOUCH_EVERY: Duration = Duration::minutes(1);

/// How many rows a list reads at most, as in Go.
const LIST_LIMIT: u64 = 1000;
const GRANT_LIMIT: u64 = 100_000;

/// The settings key of the security policy.
const KEY_SECURITY: &str = "security";

/// The current time as the database keeps it: UTC, to the millisecond.
fn now() -> DateTime<Utc> {
    let t = Utc::now();
    t.duration_trunc(Duration::milliseconds(1)).unwrap_or(t)
}

fn db_err(what: &'static str) -> impl Fn(stormbreaker::Error) -> Error {
    move |e| internal(what, e)
}

fn user_of(r: tables::User) -> User {
    User {
        id: r.id,
        email: r.email,
        name: r.name,
        access: Access {
            role: r.role,
            all_models: r.all_models,
            model_ids: Vec::new(),
        },
        disabled: r.disabled,
        created: r.create_time,
        last_sign_in: r.last_sign_in,
        // Sealed or not, an empty value is the only one that means none.
        two_factor: !r.totp_secret.is_empty(),
        team_id: r.team_id.unwrap_or_default(),
    }
}

fn key_of(r: tables::ApiKey) -> ApiKey {
    ApiKey {
        id: r.id,
        user_id: r.user_id,
        name: r.name,
        prefix: r.prefix,
        access: Access {
            role: r.role,
            all_models: r.all_models,
            model_ids: Vec::new(),
        },
        created: r.create_time,
        last_used: r.last_used,
    }
}

fn session_of(r: &tables::Session) -> Session {
    Session {
        id: r.id.clone(),
        user_id: r.user_id.clone(),
        device: r.device.clone(),
        ip: r.ip.clone(),
        pending: r.pending,
        created: r.create_time,
        last_seen: r.last_seen,
        expires: r.expire_time,
    }
}

/// A user by id, with their model grants.
pub async fn user(db: &AsyncPgDb, id: &str) -> Result<Option<User>, Error> {
    let row = tables::User::query()
        .filter(tables::User::ID.eq(id.to_owned()))
        .first_async(db)
        .await
        .map_err(db_err("get user"))?;
    let Some(row) = row else {
        return Ok(None);
    };
    let mut u = user_of(row);
    // Someone who reaches every model has no grants to read.
    if !u.access.all_models {
        u.access.model_ids = user_grants(db, &[u.id.clone()])
            .await?
            .remove(&u.id)
            .unwrap_or_default();
    }
    Ok(Some(u))
}

/// The model grants of several users, by user, each sorted.
async fn user_grants(
    db: &AsyncPgDb,
    ids: &[String],
) -> Result<HashMap<String, Vec<String>>, Error> {
    let mut out: HashMap<String, Vec<String>> = HashMap::new();
    if ids.is_empty() {
        return Ok(out);
    }
    let rows = tables::UserModel::query()
        .filter(tables::UserModel::USER_ID.is_in(ids.iter().cloned()))
        .order_by(tables::UserModel::USER_ID.asc())
        .order_by(tables::UserModel::MODEL_ID.asc())
        .limit(GRANT_LIMIT)
        .all_async(db)
        .await
        .map_err(db_err("user_models"))?;
    for r in rows {
        out.entry(r.user_id).or_default().push(r.model_id);
    }
    Ok(out)
}

/// The model grants of several API keys, by key, each sorted.
async fn key_grants(db: &AsyncPgDb, ids: &[String]) -> Result<HashMap<String, Vec<String>>, Error> {
    let mut out: HashMap<String, Vec<String>> = HashMap::new();
    if ids.is_empty() {
        return Ok(out);
    }
    let rows = tables::ApiKeyModel::query()
        .filter(tables::ApiKeyModel::KEY_ID.is_in(ids.iter().cloned()))
        .order_by(tables::ApiKeyModel::KEY_ID.asc())
        .order_by(tables::ApiKeyModel::MODEL_ID.asc())
        .limit(GRANT_LIMIT)
        .all_async(db)
        .await
        .map_err(db_err("api_key_models"))?;
    for r in rows {
        out.entry(r.key_id).or_default().push(r.model_id);
    }
    Ok(out)
}

/// What a session token led to.
pub enum Lookup {
    Found(Box<(Session, User)>),
    /// No live session: unknown, expired or idle too long.
    Missing,
    /// The token came from another browser than the one that signed in;
    /// the session has been ended.
    WrongDevice,
}

/// The session a live token belongs to and its user, bumping last-seen.
/// `device` must match the one that started it.
pub async fn lookup_session(
    db: &AsyncPgDb,
    token_hash: &str,
    device: &str,
) -> Result<Lookup, Error> {
    let row = tables::Session::query()
        .filter(tables::Session::TOKEN_HASH.eq(token_hash.to_owned()))
        .first_async(db)
        .await
        .map_err(db_err("session"))?;
    let Some(mut row) = row else {
        return Ok(Lookup::Missing);
    };
    let t = Utc::now();
    if t >= row.expire_time || (!row.pending && t - row.last_seen > SESSION_IDLE) {
        // Best effort, as in Go: the session is over either way.
        if let Err(e) = row.delete_async(db).await {
            eprintln!("mimir-server-rs: end session: {e}");
        }
        return Ok(Lookup::Missing);
    }
    if row.agent_hash != agent_hash(device) {
        if let Err(e) = row.delete_async(db).await {
            eprintln!("mimir-server-rs: end session: {e}");
        }
        return Ok(Lookup::WrongDevice);
    }
    if t - row.last_seen > TOUCH_EVERY {
        row.last_seen = now();
        if let Err(e) = row
            .update_columns_async(db, &[tables::Session::LAST_SEEN.any()])
            .await
        {
            eprintln!("mimir-server-rs: session last seen: {e}");
        }
    }
    let session = session_of(&row);
    match user(db, &session.user_id).await? {
        Some(u) => Ok(Lookup::Found(Box::new((session, u)))),
        None => Ok(Lookup::Missing),
    }
}

/// The key with `secret_hash` and its owner, noting the use.
pub async fn key_user(db: &AsyncPgDb, secret_hash: &str) -> Result<Option<(ApiKey, User)>, Error> {
    let row = tables::ApiKey::query()
        .filter(tables::ApiKey::SECRET_HASH.eq(secret_hash.to_owned()))
        .first_async(db)
        .await
        .map_err(db_err("key"))?;
    let Some(mut row) = row else {
        return Ok(None);
    };
    let t = now();
    if row.last_used.is_none_or(|used| t - used >= TOUCH_EVERY) {
        row.last_used = Some(t);
        if let Err(e) = row
            .update_columns_async(db, &[tables::ApiKey::LAST_USED.any()])
            .await
        {
            eprintln!("mimir-server-rs: key last used: {e}");
        }
    }
    let mut key = key_of(row);
    if !key.access.all_models {
        key.access.model_ids = key_grants(db, &[key.id.clone()])
            .await?
            .remove(&key.id)
            .unwrap_or_default();
    }
    match user(db, &key.user_id).await? {
        Some(u) => Ok(Some((key, u))),
        None => Ok(None),
    }
}

/// Whether the security policy makes `u` set up two-step verification
/// before anything else.
pub async fn must_enroll(db: &AsyncPgDb, u: &User) -> Result<bool, Error> {
    let row = tables::Setting::query()
        .filter(tables::Setting::KEY.eq(KEY_SECURITY.to_owned()))
        .first_async(db)
        .await
        .map_err(db_err("setting"))?;
    let policy = match row {
        Some(r) if !r.value.is_empty() => two_factor_policy(&r.value)
            .ok_or_else(|| internal("security setting", "not the JSON the Go server writes"))?,
        _ => 1, // optional
    };
    Ok(match policy {
        3 => true,                   // everyone
        2 => u.access.role >= ADMIN, // admins and owners
        _ => false,
    })
}

/// The `two_factor` number of the Go server's `{"two_factor":N}`.
fn two_factor_policy(json: &str) -> Option<i64> {
    let s = json.trim();
    let inner = s.strip_prefix('{')?.strip_suffix('}')?.trim();
    if inner.is_empty() {
        return Some(0);
    }
    let mut policy = 0;
    for field in inner.split(',') {
        let (k, v) = field.split_once(':')?;
        if k.trim() == "\"two_factor\"" {
            policy = v.trim().parse().ok()?;
        }
    }
    Some(policy)
}

/// A user's live sessions, most recently used first.
pub async fn list_sessions(db: &AsyncPgDb, user_id: &str) -> Result<Vec<Session>, Error> {
    let t = Utc::now();
    let rows = tables::Session::query()
        .filter(tables::Session::USER_ID.eq(user_id.to_owned()))
        .filter(tables::Session::PENDING.eq(false))
        .filter(tables::Session::EXPIRE_TIME.gt(t))
        .filter(tables::Session::LAST_SEEN.gt(t - SESSION_IDLE))
        .order_by(tables::Session::LAST_SEEN.desc())
        .order_by(tables::Session::ID.desc())
        .limit(LIST_LIMIT)
        .all_async(db)
        .await
        .map_err(db_err("list sessions"))?;
    Ok(rows.iter().map(session_of).collect())
}

/// A team's users, or everyone's when `team` is `None`, oldest first.
pub async fn list_users(db: &AsyncPgDb, team: Option<&str>) -> Result<Vec<User>, Error> {
    let mut q = tables::User::query();
    if let Some(team) = team {
        q = q.filter(tables::User::TEAM_ID.eq(Some(team.to_owned())));
    }
    let rows = q
        .order_by(tables::User::CREATE_TIME.asc())
        .order_by(tables::User::ID.asc())
        .limit(LIST_LIMIT)
        .all_async(db)
        .await
        .map_err(db_err("list users"))?;
    let ids: Vec<String> = rows.iter().map(|r| r.id.clone()).collect();
    let mut grants = user_grants(db, &ids).await?;
    Ok(rows
        .into_iter()
        .map(|r| {
            let mut u = user_of(r);
            u.access.model_ids = grants.remove(&u.id).unwrap_or_default();
            u
        })
        .collect())
}

/// A user's API keys, newest first.
pub async fn list_api_keys(db: &AsyncPgDb, user_id: &str) -> Result<Vec<ApiKey>, Error> {
    let rows = tables::ApiKey::query()
        .filter(tables::ApiKey::USER_ID.eq(user_id.to_owned()))
        .order_by(tables::ApiKey::CREATE_TIME.desc())
        .order_by(tables::ApiKey::ID.desc())
        .limit(LIST_LIMIT)
        .all_async(db)
        .await
        .map_err(db_err("list keys"))?;
    let ids: Vec<String> = rows.iter().map(|r| r.id.clone()).collect();
    let mut grants = key_grants(db, &ids).await?;
    Ok(rows
        .into_iter()
        .map(|r| {
            let mut k = key_of(r);
            k.access.model_ids = grants.remove(&k.id).unwrap_or_default();
            k
        })
        .collect())
}

/// A team and what it holds.
#[derive(Clone, Debug)]
pub struct Team {
    pub id: String,
    pub name: String,
    pub created: DateTime<Utc>,
    pub members: i64,
    pub models: i64,
    pub datasets: i64,
}

/// A team's name, if it exists.
pub async fn team_name(db: &AsyncPgDb, id: &str) -> Result<Option<String>, Error> {
    let row = tables::Team::query()
        .filter(tables::Team::ID.eq(id.to_owned()))
        .first_async(db)
        .await
        .map_err(db_err("get team"))?;
    Ok(row.map(|t| t.name))
}

/// Every team's name, by id.
pub async fn team_names(db: &AsyncPgDb) -> Result<HashMap<String, String>, Error> {
    let rows = tables::Team::query()
        .limit(LIST_LIMIT)
        .all_async(db)
        .await
        .map_err(db_err("list teams"))?;
    Ok(rows.into_iter().map(|t| (t.id, t.name)).collect())
}

/// Every team with its counts, by name ignoring case, then id.
pub async fn list_teams(db: &AsyncPgDb) -> Result<Vec<Team>, Error> {
    let rows = tables::Team::query()
        .order_by(tables::Team::NAME.asc())
        .order_by(tables::Team::ID.asc())
        .limit(LIST_LIMIT)
        .all_async(db)
        .await
        .map_err(db_err("list teams"))?;
    let members = per_team(
        tables::User::query()
            .count_by_async(db, tables::User::TEAM_ID)
            .await,
    )?;
    let models = per_team(
        tables::MlModel::query()
            .count_by_async(db, tables::MlModel::TEAM_ID)
            .await,
    )?;
    let datasets = per_team(
        tables::Dataset::query()
            .count_by_async(db, tables::Dataset::TEAM_ID)
            .await,
    )?;
    let mut out: Vec<Team> = rows
        .into_iter()
        .map(|r| Team {
            members: members.get(&r.id).copied().unwrap_or(0),
            models: models.get(&r.id).copied().unwrap_or(0),
            datasets: datasets.get(&r.id).copied().unwrap_or(0),
            id: r.id,
            name: r.name,
            created: r.create_time,
        })
        .collect();
    // Case-insensitive, as the list always was; the database's collation
    // may order upper and lower case apart.
    out.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then_with(|| a.id.cmp(&b.id))
    });
    Ok(out)
}

fn per_team(
    counts: stormbreaker::Result<Vec<(Option<String>, i64)>>,
) -> Result<HashMap<String, i64>, Error> {
    Ok(counts
        .map_err(db_err("count per team"))?
        .into_iter()
        .filter_map(|(team, n)| Some((team?, n)))
        .collect())
}

/// One line of the record of who did what.
#[derive(Clone, Debug)]
pub struct AuditEvent {
    pub id: String,
    pub time: DateTime<Utc>,
    pub actor: String,
    pub action: String,
    pub target: String,
    pub detail: String,
    /// The team it happened in, if it still exists.
    pub team_name: String,
}

/// Audit events newest first, of one team or all, before `before` when
/// set. The log may be in a database of its own (`log`), so team names
/// come from the main one in a second query rather than a join.
pub async fn list_audit_events(
    db: &AsyncPgDb,
    log: &AsyncPgDb,
    team: Option<&str>,
    before: Option<&str>,
    limit: u64,
) -> Result<Vec<AuditEvent>, Error> {
    let mut q = tables::AuditEvent::query();
    if let Some(team) = team {
        q = q.filter(tables::AuditEvent::TEAM_ID.eq(Some(team.to_owned())));
    }
    if let Some(before) = before {
        q = q.filter(tables::AuditEvent::ID.lt(before.to_owned()));
    }
    let rows = q
        .order_by(tables::AuditEvent::ID.desc())
        .limit(limit)
        .all_async(log)
        .await
        .map_err(db_err("list audit"))?;
    let mut ids: Vec<String> = rows.iter().filter_map(|r| r.team_id.clone()).collect();
    ids.sort();
    ids.dedup();
    let names: HashMap<String, String> = if ids.is_empty() {
        HashMap::new()
    } else {
        tables::Team::query()
            .filter(tables::Team::ID.is_in(ids))
            .all_async(db)
            .await
            .map_err(db_err("audit teams"))?
            .into_iter()
            .map(|t| (t.id, t.name))
            .collect()
    };
    Ok(rows
        .into_iter()
        .map(|r| AuditEvent {
            team_name: r
                .team_id
                .as_ref()
                .and_then(|id| names.get(id).cloned())
                .unwrap_or_default(),
            id: r.id,
            time: r.time,
            actor: r.actor,
            action: r.action,
            target: r.target,
            detail: r.detail,
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::two_factor_policy;

    #[test]
    fn reads_the_security_setting() {
        assert_eq!(two_factor_policy(r#"{"two_factor":3}"#), Some(3));
        assert_eq!(two_factor_policy(r#"{ "two_factor" : 2 }"#), Some(2));
        assert_eq!(two_factor_policy("{}"), Some(0));
        assert_eq!(two_factor_policy("nope"), None);
    }
}
