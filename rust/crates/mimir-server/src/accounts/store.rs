// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The account repository.

use crate::log;
use std::collections::HashMap;

use chrono::{DateTime, Duration, DurationRound, Utc};
use kakarot::Error;
use mimir_store as tables;
use stormbreaker::aio::{AsyncCrud, AsyncDatabase, AsyncTransaction};
use stormbreaker::driver::postgres::{AsyncPgDb, AsyncPgTx};
use stormbreaker::prelude::*;
use stormbreaker::Select;

use crate::auth::{agent_hash, internal, Access, ApiKey, Hidden, Session, User, ADMIN};

/// How long nobody may use a session before it ends, before its expiry.
pub const SESSION_IDLE: Duration = Duration::days(7);

/// How stale a session's last-seen or a key's last-used time may get:
/// they are hints, not a ledger, and writing them on every call would make
/// each read a write.
const TOUCH_EVERY: Duration = Duration::minutes(1);

/// How many rows a list reads at most.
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
        password_hash: Hidden(r.password_hash),
        totp_secret: Hidden(r.totp_secret),
        totp_pending: Hidden(r.totp_pending),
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
    one_user(
        db,
        tables::User::query().filter(tables::User::ID.eq(id.to_owned())),
    )
    .await
}

/// A user by sign-in address, with their model grants.
pub async fn user_by_email(db: &AsyncPgDb, email: &str) -> Result<Option<User>, Error> {
    one_user(
        db,
        tables::User::query().filter(tables::User::EMAIL.eq(email.to_owned())),
    )
    .await
}

async fn one_user(db: &AsyncPgDb, q: Select<tables::User>) -> Result<Option<User>, Error> {
    let row = q.first_async(db).await.map_err(db_err("get user"))?;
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
        // Best effort: the session is over either way.
        if let Err(e) = row.delete_async(db).await {
            log::warn("session: end", &[("error", e.to_string().into())]);
        }
        return Ok(Lookup::Missing);
    }
    if row.agent_hash != agent_hash(device) {
        if let Err(e) = row.delete_async(db).await {
            log::warn("session: end", &[("error", e.to_string().into())]);
        }
        return Ok(Lookup::WrongDevice);
    }
    if t - row.last_seen > TOUCH_EVERY {
        row.last_seen = now();
        if let Err(e) = row
            .update_columns_async(db, &[tables::Session::LAST_SEEN.any()])
            .await
        {
            log::warn("session: last seen", &[("error", e.to_string().into())]);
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
            log::warn("API key: last used", &[("error", e.to_string().into())]);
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
    Ok(match policy(db).await? {
        3 => true,                   // everyone
        2 => u.access.role >= ADMIN, // admins and owners
        _ => false,
    })
}

/// Who must use two-step verification: 1 for nobody, 2 for admins and owners,
/// 3 for everyone.
pub async fn policy(db: &AsyncPgDb) -> Result<i32, Error> {
    let row = tables::Setting::query()
        .filter(tables::Setting::KEY.eq(KEY_SECURITY.to_owned()))
        .first_async(db)
        .await
        .map_err(db_err("setting"))?;
    match row {
        Some(r) if !r.value.is_empty() => two_factor_policy(&r.value)
            .and_then(|n| i32::try_from(n).ok())
            .ok_or_else(|| internal("security setting", "not the JSON it is kept as")),
        _ => Ok(1),
    }
}

/// The number in `{"two_factor":N}`.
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

/// A team by id with its counts.
pub async fn get_team(db: &AsyncPgDb, id: &str) -> Result<Option<Team>, Error> {
    let row = tables::Team::query()
        .filter(tables::Team::ID.eq(id.to_owned()))
        .first_async(db)
        .await
        .map_err(db_err("get team"))?;
    let Some(r) = row else {
        return Ok(None);
    };
    let team = Some(id.to_owned());
    let members = tables::User::query()
        .filter(tables::User::TEAM_ID.eq(team.clone()))
        .count_async(db)
        .await
        .map_err(db_err("count members"))?;
    let models = tables::MlModel::query()
        .filter(tables::MlModel::TEAM_ID.eq(team.clone()))
        .count_async(db)
        .await
        .map_err(db_err("count models"))?;
    let datasets = tables::Dataset::query()
        .filter(tables::Dataset::TEAM_ID.eq(team))
        .count_async(db)
        .await
        .map_err(db_err("count datasets"))?;
    Ok(Some(Team {
        id: r.id,
        name: r.name,
        created: r.create_time,
        members: count_i64(members),
        models: count_i64(models),
        datasets: count_i64(datasets),
    }))
}

fn count_i64<N: TryInto<i64>>(n: N) -> i64 {
    n.try_into().unwrap_or(i64::MAX)
}

fn is_unique(e: &stormbreaker::Error) -> bool {
    matches!(
        e,
        stormbreaker::Error::Constraint(c) if matches!(c.kind, stormbreaker::ConstraintKind::Unique)
    )
}

/// What a team write came to.
pub enum TeamWrite {
    Done(Team),
    /// Another team has that name.
    NameTaken,
    Missing,
}

/// Adds an empty team.
pub async fn create_team(db: &AsyncPgDb, name: &str) -> Result<TeamWrite, Error> {
    let mut row = tables::Team {
        id: new_id(),
        name: name.to_owned(),
        create_time: now(),
    };
    match row.insert_async(db).await {
        Ok(_) => {}
        Err(e) if is_unique(&e) => return Ok(TeamWrite::NameTaken),
        Err(e) => return Err(internal("create team", e)),
    }
    Ok(match get_team(db, &row.id).await? {
        Some(t) => TeamWrite::Done(t),
        None => TeamWrite::Missing,
    })
}

/// Changes a team's name.
pub async fn rename_team(db: &AsyncPgDb, id: &str, name: &str) -> Result<TeamWrite, Error> {
    let n = match tables::Team::query()
        .filter(tables::Team::ID.eq(id.to_owned()))
        .update_async(db, vec![tables::Team::NAME.set(name.to_owned())])
        .await
    {
        Ok(n) => n,
        Err(e) if is_unique(&e) => return Ok(TeamWrite::NameTaken),
        Err(e) => return Err(internal("rename team", e)),
    };
    if n == 0 {
        return Ok(TeamWrite::Missing);
    }
    Ok(match get_team(db, id).await? {
        Some(t) => TeamWrite::Done(t),
        None => TeamWrite::Missing,
    })
}

/// What deleting a team came to.
pub enum TeamDelete {
    Done,
    Missing,
    /// People, models, examples, training runs, visit plans or visit
    /// forecasts are left in it.
    InUse,
}

/// Removes a team with nothing left in it. Its webhooks go with it; its
/// audit events stay.
pub async fn delete_team(db: &AsyncPgDb, id: &str) -> Result<TeamDelete, Error> {
    let tx = db.begin().await.map_err(db_err("begin"))?;
    // Lock the team so nothing joins it between the counts and the delete.
    let locked = tables::Team::query()
        .filter(tables::Team::ID.eq(id.to_owned()))
        .for_update()
        .first_async(&tx)
        .await
        .map_err(db_err("delete team"))?;
    if locked.is_none() {
        tx.rollback().await.map_err(db_err("rollback"))?;
        return Ok(TeamDelete::Missing);
    }
    let team = Some(id.to_owned());
    let used = [
        tables::User::query()
            .filter(tables::User::TEAM_ID.eq(team.clone()))
            .count_async(&tx)
            .await,
        tables::MlModel::query()
            .filter(tables::MlModel::TEAM_ID.eq(team.clone()))
            .count_async(&tx)
            .await,
        tables::Dataset::query()
            .filter(tables::Dataset::TEAM_ID.eq(team.clone()))
            .count_async(&tx)
            .await,
        tables::TrainingJob::query()
            .filter(tables::TrainingJob::TEAM_ID.eq(team.clone()))
            .count_async(&tx)
            .await,
        tables::VisitPlan::query()
            .filter(tables::VisitPlan::TEAM_ID.eq(team.clone()))
            .count_async(&tx)
            .await,
        tables::VisitForecast::query()
            .filter(tables::VisitForecast::TEAM_ID.eq(team))
            .count_async(&tx)
            .await,
    ];
    for n in used {
        if n.map_err(db_err("delete team"))? > 0 {
            tx.rollback().await.map_err(db_err("rollback"))?;
            return Ok(TeamDelete::InUse);
        }
    }
    let n = tables::Team::query()
        .filter(tables::Team::ID.eq(id.to_owned()))
        .delete_async(&tx)
        .await
        .map_err(db_err("delete team"))?;
    tx.commit().await.map_err(db_err("commit"))?;
    Ok(if n == 0 {
        TeamDelete::Missing
    } else {
        TeamDelete::Done
    })
}

/// How many enabled owners there are.
pub async fn count_owners(db: &AsyncPgDb) -> Result<i64, Error> {
    let n = tables::User::query()
        .filter(tables::User::ROLE.eq(crate::auth::OWNER))
        .filter(tables::User::DISABLED.eq(false))
        .count_async(db)
        .await
        .map_err(db_err("count owners"))?;
    Ok(count_i64(n))
}

/// Puts a user in another team. Their model grants go, their API keys are
/// revoked and their sessions end except `keep_session`, since all were
/// for the old team's models.
pub async fn move_user(
    db: &AsyncPgDb,
    id: &str,
    team: &str,
    keep_session: &str,
) -> Result<(), Error> {
    let tx = db.begin().await.map_err(db_err("begin"))?;
    tables::User::query()
        .filter(tables::User::ID.eq(id.to_owned()))
        .update_async(&tx, vec![tables::User::TEAM_ID.set(Some(team.to_owned()))])
        .await
        .map_err(db_err("move user"))?;
    tables::UserModel::query()
        .filter(tables::UserModel::USER_ID.eq(id.to_owned()))
        .delete_async(&tx)
        .await
        .map_err(db_err("move user"))?;
    tables::ApiKey::query()
        .filter(tables::ApiKey::USER_ID.eq(id.to_owned()))
        .delete_async(&tx)
        .await
        .map_err(db_err("move user"))?;
    revoke_other_sessions_in(&tx, id, keep_session).await?;
    tx.commit().await.map_err(db_err("commit"))
}

/// Changes a user's name, access and disabled flag; the user as they are
/// now, or `None` when there is no such user.
pub async fn update_user(
    db: &AsyncPgDb,
    id: &str,
    name: &str,
    access: &Access,
    disabled: bool,
) -> Result<Option<User>, Error> {
    let access = normalize(access.clone());
    let tx = db.begin().await.map_err(db_err("begin"))?;
    let n = tables::User::query()
        .filter(tables::User::ID.eq(id.to_owned()))
        .update_async(
            &tx,
            vec![
                tables::User::NAME.set(name.to_owned()),
                tables::User::ROLE.set(access.role),
                tables::User::ALL_MODELS.set(access.all_models),
                tables::User::DISABLED.set(disabled),
            ],
        )
        .await
        .map_err(db_err("update user"))?;
    if n == 0 {
        tx.rollback().await.map_err(db_err("rollback"))?;
        return Ok(None);
    }
    tables::UserModel::query()
        .filter(tables::UserModel::USER_ID.eq(id.to_owned()))
        .delete_async(&tx)
        .await
        .map_err(db_err("clear user models"))?;
    for m in &access.model_ids {
        tables::UserModel {
            user_id: id.to_owned(),
            model_id: m.clone(),
        }
        .insert_async(&tx)
        .await
        .map_err(db_err("grant model"))?;
    }
    tx.commit().await.map_err(db_err("commit"))?;
    user(db, id).await
}

/// What adding a user came to.
pub enum UserWrite {
    Done(Box<User>),
    /// Someone already signs in with that address.
    EmailTaken,
}

/// Adds a user and their model grants in one transaction.
pub async fn create_user(
    db: &AsyncPgDb,
    email: &str,
    name: &str,
    password_hash: &str,
    access: &Access,
    team: &str,
) -> Result<UserWrite, Error> {
    let access = normalize(access.clone());
    let id = new_id();
    let tx = db.begin().await.map_err(db_err("begin"))?;
    let mut row = tables::User {
        id: id.clone(),
        email: email.to_owned(),
        name: name.to_owned(),
        password_hash: password_hash.to_owned(),
        role: access.role,
        all_models: access.all_models,
        disabled: false,
        create_time: now(),
        last_sign_in: None,
        totp_secret: String::new(),
        totp_pending: String::new(),
        totp_last_step: 0,
        team_id: Some(team.to_owned()),
    };
    match row.insert_async(&tx).await {
        Ok(_) => {}
        Err(e) if is_unique(&e) => {
            tx.rollback().await.map_err(db_err("rollback"))?;
            return Ok(UserWrite::EmailTaken);
        }
        Err(e) => {
            let _ = tx.rollback().await;
            return Err(internal("insert user", e));
        }
    }
    for m in &access.model_ids {
        tables::UserModel {
            user_id: id.clone(),
            model_id: m.clone(),
        }
        .insert_async(&tx)
        .await
        .map_err(db_err("grant model"))?;
    }
    tx.commit().await.map_err(db_err("commit"))?;
    user(db, &id)
        .await?
        .map(|u| UserWrite::Done(Box::new(u)))
        .ok_or_else(|| internal("create user", "gone at once"))
}

/// Removes a user; their sessions, keys and grants go with them through
/// the schema.
pub async fn delete_user(db: &AsyncPgDb, id: &str) -> Result<(), Error> {
    tables::User::query()
        .filter(tables::User::ID.eq(id.to_owned()))
        .delete_async(db)
        .await
        .map_err(db_err("delete user"))?;
    Ok(())
}

/// Signs a user out everywhere.
pub async fn end_sessions(db: &AsyncPgDb, user_id: &str) -> Result<(), Error> {
    tables::Session::query()
        .filter(tables::Session::USER_ID.eq(user_id.to_owned()))
        .delete_async(db)
        .await
        .map_err(db_err("end sessions"))?;
    Ok(())
}

/// Stores the security policy: `{"two_factor":N}`.
pub async fn set_two_factor_policy(db: &AsyncPgDb, policy: i32) -> Result<(), Error> {
    tables::Setting {
        key: KEY_SECURITY.to_owned(),
        value: format!(r#"{{"two_factor":{policy}}}"#),
    }
    .upsert_async(
        db,
        stormbreaker::OnConflict::columns([tables::Setting::KEY.any()]).update_all(),
    )
    .await
    .map_err(db_err("set security"))?;
    Ok(())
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

/// A new record id: a UUIDv7.
pub fn new_id() -> String {
    uuid::Uuid::now_v7().to_string()
}

/// A session to start.
pub struct NewSession<'a> {
    pub token_hash: &'a str,
    pub user_id: &'a str,
    pub device: &'a str,
    pub ip: &'a str,
    /// Half a sign-in: it still needs the second factor.
    pub pending: bool,
    pub expires: DateTime<Utc>,
}

/// Records a session. A full one notes the user's sign-in time.
pub async fn create_session(db: &AsyncPgDb, new: NewSession<'_>) -> Result<Session, Error> {
    let t = now();
    let mut row = tables::Session {
        id: new_id(),
        token_hash: new.token_hash.to_owned(),
        user_id: new.user_id.to_owned(),
        agent_hash: agent_hash(new.device),
        device: new.device.to_owned(),
        ip: new.ip.to_owned(),
        pending: new.pending,
        create_time: t,
        last_seen: t,
        expire_time: new
            .expires
            .duration_trunc(Duration::milliseconds(1))
            .unwrap_or(new.expires),
    };
    row.insert_async(db)
        .await
        .map_err(db_err("create session"))?;
    if !new.pending {
        tables::User::query()
            .filter(tables::User::ID.eq(new.user_id.to_owned()))
            .update_async(db, vec![tables::User::LAST_SIGN_IN.set(Some(t))])
            .await
            .map_err(db_err("last sign-in"))?;
    }
    Ok(session_of(&row))
}

/// Ends the session a token belongs to, if any.
pub async fn delete_session(db: &AsyncPgDb, token_hash: &str) -> Result<(), Error> {
    tables::Session::query()
        .filter(tables::Session::TOKEN_HASH.eq(token_hash.to_owned()))
        .delete_async(db)
        .await
        .map_err(db_err("delete session"))?;
    Ok(())
}

/// Ends one of a user's sessions by id; whether there was one.
pub async fn revoke_session(db: &AsyncPgDb, user_id: &str, id: &str) -> Result<bool, Error> {
    let n = tables::Session::query()
        .filter(tables::Session::ID.eq(id.to_owned()))
        .filter(tables::Session::USER_ID.eq(user_id.to_owned()))
        .delete_async(db)
        .await
        .map_err(db_err("revoke session"))?;
    Ok(n > 0)
}

/// Ends every session of a user but `keep`; how many.
pub async fn revoke_other_sessions(
    db: &AsyncPgDb,
    user_id: &str,
    keep: &str,
) -> Result<u64, Error> {
    tables::Session::query()
        .filter(tables::Session::USER_ID.eq(user_id.to_owned()))
        .filter(tables::Session::ID.ne(keep.to_owned()))
        .delete_async(db)
        .await
        .map_err(db_err("revoke sessions"))
}

async fn revoke_other_sessions_in(tx: &AsyncPgTx, user_id: &str, keep: &str) -> Result<u64, Error> {
    tables::Session::query()
        .filter(tables::Session::USER_ID.eq(user_id.to_owned()))
        .filter(tables::Session::ID.ne(keep.to_owned()))
        .delete_async(tx)
        .await
        .map_err(db_err("revoke sessions"))
}

/// Replaces a user's password hash and ends all their sessions; with
/// `revoke_keys`, deletes their API keys too.
pub async fn set_password(
    db: &AsyncPgDb,
    id: &str,
    hash: &str,
    revoke_keys: bool,
) -> Result<(), Error> {
    let tx = db.begin().await.map_err(db_err("begin"))?;
    tables::User::query()
        .filter(tables::User::ID.eq(id.to_owned()))
        .update_async(&tx, vec![tables::User::PASSWORD_HASH.set(hash.to_owned())])
        .await
        .map_err(db_err("set password"))?;
    tables::Session::query()
        .filter(tables::Session::USER_ID.eq(id.to_owned()))
        .delete_async(&tx)
        .await
        .map_err(db_err("end sessions"))?;
    if revoke_keys {
        tables::ApiKey::query()
            .filter(tables::ApiKey::USER_ID.eq(id.to_owned()))
            .delete_async(&tx)
            .await
            .map_err(db_err("revoke api keys"))?;
    }
    tx.commit().await.map_err(db_err("commit"))
}

/// Stores an authenticator key, sealed, that the user has been shown but
/// has not confirmed.
pub async fn set_pending_totp(db: &AsyncPgDb, user_id: &str, sealed: &str) -> Result<(), Error> {
    tables::User::query()
        .filter(tables::User::ID.eq(user_id.to_owned()))
        .update_async(db, vec![tables::User::TOTP_PENDING.set(sealed.to_owned())])
        .await
        .map_err(db_err("pending totp"))?;
    Ok(())
}

/// Promotes the pending key, stores the recovery codes' hashes and ends
/// every other session, so a hijacked one can't ride along. Both columns
/// seal with the user's one context, so the sealed value moves as it is.
pub async fn enable_totp(
    db: &AsyncPgDb,
    user_id: &str,
    keep_session: &str,
    code_hashes: &[String],
) -> Result<(), Error> {
    let tx = db.begin().await.map_err(db_err("begin"))?;
    let row = tables::User::query()
        .filter(tables::User::ID.eq(user_id.to_owned()))
        .for_update()
        .first_async(&tx)
        .await
        .map_err(db_err("enable totp"))?;
    if let Some(r) = row.filter(|r| !r.totp_pending.is_empty()) {
        tables::User::query()
            .filter(tables::User::ID.eq(user_id.to_owned()))
            .update_async(
                &tx,
                vec![
                    tables::User::TOTP_SECRET.set(r.totp_pending),
                    tables::User::TOTP_PENDING.set(String::new()),
                    tables::User::TOTP_LAST_STEP.set(0i64),
                ],
            )
            .await
            .map_err(db_err("enable totp"))?;
    }
    replace_recovery_codes(&tx, user_id, code_hashes).await?;
    revoke_other_sessions_in(&tx, user_id, keep_session).await?;
    tx.commit().await.map_err(db_err("commit"))
}

/// Turns two-step verification off and drops the recovery codes.
pub async fn disable_totp(db: &AsyncPgDb, user_id: &str) -> Result<(), Error> {
    let tx = db.begin().await.map_err(db_err("begin"))?;
    tables::User::query()
        .filter(tables::User::ID.eq(user_id.to_owned()))
        .update_async(
            &tx,
            vec![
                tables::User::TOTP_SECRET.set(String::new()),
                tables::User::TOTP_PENDING.set(String::new()),
                tables::User::TOTP_LAST_STEP.set(0i64),
            ],
        )
        .await
        .map_err(db_err("disable totp"))?;
    replace_recovery_codes(&tx, user_id, &[]).await?;
    tx.commit().await.map_err(db_err("commit"))
}

async fn replace_recovery_codes(
    tx: &AsyncPgTx,
    user_id: &str,
    hashes: &[String],
) -> Result<(), Error> {
    tables::RecoveryCode::query()
        .filter(tables::RecoveryCode::USER_ID.eq(user_id.to_owned()))
        .delete_async(tx)
        .await
        .map_err(db_err("recovery codes"))?;
    for h in hashes {
        tables::RecoveryCode {
            user_id: user_id.to_owned(),
            code_hash: h.clone(),
        }
        .insert_async(tx)
        .await
        .map_err(db_err("recovery code"))?;
    }
    Ok(())
}

/// Records that a code for `step` was accepted, refusing a replay;
/// whether the step was new. The row lock makes the check and the write
/// one step: two requests with the same code can't both see the old one.
pub async fn use_totp_step(db: &AsyncPgDb, user_id: &str, step: i64) -> Result<bool, Error> {
    let tx = db.begin().await.map_err(db_err("begin"))?;
    let row = tables::User::query()
        .filter(tables::User::ID.eq(user_id.to_owned()))
        .for_update()
        .first_async(&tx)
        .await
        .map_err(db_err("totp step"))?;
    if row.is_none_or(|r| r.totp_last_step >= step) {
        tx.rollback().await.map_err(db_err("rollback"))?;
        return Ok(false);
    }
    tables::User::query()
        .filter(tables::User::ID.eq(user_id.to_owned()))
        .update_async(&tx, vec![tables::User::TOTP_LAST_STEP.set(step)])
        .await
        .map_err(db_err("totp step"))?;
    tx.commit().await.map_err(db_err("commit"))?;
    Ok(true)
}

/// Whether a recovery code is there to be spent.
pub async fn has_recovery_code(
    db: &AsyncPgDb,
    user_id: &str,
    code_hash: &str,
) -> Result<bool, Error> {
    let there = tables::RecoveryCode::query()
        .filter(tables::RecoveryCode::USER_ID.eq(user_id.to_owned()))
        .filter(tables::RecoveryCode::CODE_HASH.eq(code_hash.to_owned()))
        .count_async(db)
        .await
        .map_err(db_err("look for recovery code"))?;
    Ok(there > 0)
}

/// Spends a recovery code: whether it was there, and how many are left.
pub async fn use_recovery_code(
    db: &AsyncPgDb,
    user_id: &str,
    code_hash: &str,
) -> Result<(bool, i64), Error> {
    let used = tables::RecoveryCode::query()
        .filter(tables::RecoveryCode::USER_ID.eq(user_id.to_owned()))
        .filter(tables::RecoveryCode::CODE_HASH.eq(code_hash.to_owned()))
        .delete_async(db)
        .await
        .map_err(db_err("use recovery code"))?
        > 0;
    let left = tables::RecoveryCode::query()
        .filter(tables::RecoveryCode::USER_ID.eq(user_id.to_owned()))
        .count_async(db)
        .await
        .map_err(db_err("count recovery codes"))?;
    Ok((used, left))
}

/// An API key to store.
pub struct NewKey<'a> {
    pub user_id: &'a str,
    pub name: &'a str,
    pub prefix: &'a str,
    pub access: &'a Access,
}

/// Stores a key whose secret hashes to `secret_hash`, with its model grants.
pub async fn create_api_key(
    db: &AsyncPgDb,
    new: NewKey<'_>,
    secret_hash: &str,
) -> Result<ApiKey, Error> {
    let access = normalize(new.access.clone());
    let mut row = tables::ApiKey {
        id: new_id(),
        user_id: new.user_id.to_owned(),
        name: new.name.to_owned(),
        prefix: new.prefix.to_owned(),
        secret_hash: secret_hash.to_owned(),
        role: access.role,
        all_models: access.all_models,
        create_time: now(),
        last_used: None,
    };
    let tx = db.begin().await.map_err(db_err("begin"))?;
    row.insert_async(&tx).await.map_err(db_err("insert key"))?;
    for m in &access.model_ids {
        tables::ApiKeyModel {
            key_id: row.id.clone(),
            model_id: m.clone(),
        }
        .insert_async(&tx)
        .await
        .map_err(db_err("grant model"))?;
    }
    tx.commit().await.map_err(db_err("commit"))?;
    let mut key = key_of(row);
    key.access = access;
    Ok(key)
}

/// Removes one of a user's keys; whether there was one.
pub async fn delete_api_key(db: &AsyncPgDb, user_id: &str, id: &str) -> Result<bool, Error> {
    let n = tables::ApiKey::query()
        .filter(tables::ApiKey::ID.eq(id.to_owned()))
        .filter(tables::ApiKey::USER_ID.eq(user_id.to_owned()))
        .delete_async(db)
        .await
        .map_err(db_err("delete key"))?;
    Ok(n > 0)
}

/// Admins and owners reach every model; whoever reaches every model has no
/// list of them.
pub fn normalize(mut a: Access) -> Access {
    if a.role >= ADMIN {
        a.all_models = true;
    }
    if a.all_models {
        a.model_ids.clear();
    }
    a
}

/// The team a model belongs to: `None` when there is no such model.
pub async fn model_team(db: &AsyncPgDb, id: &str) -> Result<Option<String>, Error> {
    let row = tables::MlModel::query()
        .filter(tables::MlModel::ID.eq(id.to_owned()))
        .first_async(db)
        .await
        .map_err(db_err("get model"))?;
    Ok(row.map(|m| m.team_id.unwrap_or_default()))
}

/// An event for the record of who did what.
pub struct NewEvent<'a> {
    pub team: &'a str,
    pub actor: &'a str,
    pub action: &'a str,
    pub target: &'a str,
    pub detail: &'a str,
}

/// Appends an event to the log database.
pub async fn audit(log: &AsyncPgDb, e: NewEvent<'_>) -> Result<(), Error> {
    tables::AuditEvent {
        id: new_id(),
        time: now(),
        actor: e.actor.to_owned(),
        action: e.action.to_owned(),
        target: e.target.to_owned(),
        detail: e.detail.to_owned(),
        team_id: (!e.team.is_empty()).then(|| e.team.to_owned()),
    }
    .insert_async(log)
    .await
    .map_err(db_err("audit"))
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
