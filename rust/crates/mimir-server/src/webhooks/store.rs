// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The webhook repository: internal/store's webhooks.go, on stormbreaker's
//! async API.

use chrono::{DateTime, Duration, DurationRound, Utc};
use kakarot::Error;
use mimir_store as tables;
use stormbreaker::aio::{AsyncCrud, AsyncDatabase, AsyncTransaction};
use stormbreaker::driver::postgres::AsyncPgDb;
use stormbreaker::prelude::*;

use crate::accounts::store::new_id;
use crate::auth::internal;
use crate::secret::SecretBox;

/// The team rows from before teams belong to.
pub const DEFAULT_TEAM: &str = "01900000-0000-7000-8000-000000000001";

/// Where a delivery is in its life, as the table keeps it.
pub const PENDING: i32 = 1;
pub const DELIVERED: i32 = 2;
pub const FAILED: i32 = 3;

/// An endpoint that gets told about events. The secret is read only by
/// [`with_secret`], for the dispatcher that signs with it.
#[derive(Clone, Debug)]
pub struct Webhook {
    pub id: String,
    pub name: String,
    pub url: String,
    /// Empty means every event.
    pub events: Vec<String>,
    pub enabled: bool,
    pub created: DateTime<Utc>,
    pub team_id: String,
}

impl Webhook {
    /// Whether the webhook subscribes to `event_type`.
    pub fn wants(&self, event_type: &str) -> bool {
        self.events.is_empty() || self.events.iter().any(|e| e == event_type)
    }
}

/// One event on its way to one webhook, and the record of it afterwards.
#[derive(Clone, Debug)]
pub struct Delivery {
    pub id: String,
    pub webhook_id: String,
    pub event_id: String,
    pub event_type: String,
    pub payload: String,
    pub status: i32,
    pub attempts: i64,
    pub response_code: i64,
    pub error: String,
    pub created: DateTime<Utc>,
    pub last_attempt: Option<DateTime<Utc>>,
    pub next_attempt: Option<DateTime<Utc>>,
}

fn db_err(what: &'static str) -> impl Fn(stormbreaker::Error) -> Error {
    move |e| internal(what, e)
}

/// To the millisecond, as the database keeps times.
fn ms(t: DateTime<Utc>) -> DateTime<Utc> {
    t.duration_trunc(Duration::milliseconds(1)).unwrap_or(t)
}

fn webhook_of(r: tables::Webhook) -> Webhook {
    Webhook {
        id: r.id,
        name: r.name,
        url: r.url,
        events: r.events,
        enabled: r.enabled,
        created: r.create_time,
        team_id: r.team_id.unwrap_or_default(),
    }
}

fn delivery_of(r: tables::Delivery) -> Delivery {
    Delivery {
        id: r.id,
        webhook_id: r.webhook_id,
        event_id: r.event_id,
        event_type: r.event_type,
        payload: r.payload,
        status: r.status,
        attempts: r.attempts,
        response_code: r.response_code,
        error: r.error,
        created: r.create_time,
        last_attempt: r.last_attempt,
        next_attempt: r.next_attempt,
    }
}

/// A team's webhooks, oldest first.
pub async fn list(db: &AsyncPgDb, team: &str) -> Result<Vec<Webhook>, Error> {
    let rows = tables::Webhook::query()
        .filter(tables::Webhook::TEAM_ID.eq(Some(team.to_owned())))
        .order_by(tables::Webhook::CREATE_TIME.asc())
        .order_by(tables::Webhook::ID.asc())
        .limit(1000)
        .all_async(db)
        .await
        .map_err(db_err("list webhooks"))?;
    Ok(rows.into_iter().map(webhook_of).collect())
}

/// One webhook.
pub async fn get(db: &AsyncPgDb, id: &str) -> Result<Option<Webhook>, Error> {
    let row = tables::Webhook::query()
        .filter(tables::Webhook::ID.eq(id.to_owned()))
        .first_async(db)
        .await
        .map_err(db_err("get webhook"))?;
    Ok(row.map(webhook_of))
}

/// One webhook and the secret its deliveries are signed with, for the
/// dispatcher.
pub async fn with_secret(
    db: &AsyncPgDb,
    box_: Option<&SecretBox>,
    id: &str,
) -> Result<Option<(Webhook, String)>, Error> {
    let row = tables::Webhook::query()
        .filter(tables::Webhook::ID.eq(id.to_owned()))
        .first_async(db)
        .await
        .map_err(db_err("get webhook"))?;
    let Some(row) = row else { return Ok(None) };
    let secret = match box_ {
        Some(b) => b
            .open(&row.secret, &format!("webhooks.secret:{id}"))
            .map_err(|e| internal("open webhook secret", e))?,
        // Plaintext from before sealing reads as it is.
        None if !row.secret.starts_with(crate::secret::PREFIX) => row.secret.clone(),
        None => return Err(internal("webhook secret", "no secret key yet")),
    };
    Ok(Some((webhook_of(row), secret)))
}

/// What a new webhook is made of.
pub struct NewWebhook<'a> {
    pub name: &'a str,
    pub url: &'a str,
    pub events: &'a [String],
    pub team: &'a str,
}

/// Adds an enabled webhook, its secret sealed as the Go server seals it.
pub async fn create(
    db: &AsyncPgDb,
    box_: &SecretBox,
    new: NewWebhook<'_>,
    secret: &str,
) -> Result<Webhook, Error> {
    let id = new_id();
    let sealed = box_
        .seal(secret, &format!("webhooks.secret:{id}"))
        .map_err(|e| internal("seal webhook secret", e))?;
    let team = if new.team.is_empty() {
        DEFAULT_TEAM
    } else {
        new.team
    };
    let mut row = tables::Webhook {
        id,
        name: new.name.to_owned(),
        url: new.url.to_owned(),
        secret: sealed,
        events: new.events.to_vec(),
        enabled: true,
        create_time: ms(Utc::now()),
        team_id: Some(team.to_owned()),
    };
    row.insert_async(db)
        .await
        .map_err(db_err("insert webhook"))?;
    Ok(webhook_of(row))
}

/// Changes a webhook's name, address, events and enabled flag.
pub async fn update(
    db: &AsyncPgDb,
    id: &str,
    name: &str,
    url: &str,
    events: &[String],
    enabled: bool,
) -> Result<Option<Webhook>, Error> {
    tables::Webhook::query()
        .filter(tables::Webhook::ID.eq(id.to_owned()))
        .update_async(
            db,
            vec![
                tables::Webhook::NAME.set(name.to_owned()),
                tables::Webhook::URL.set(url.to_owned()),
                tables::Webhook::EVENTS.set(events.to_vec()),
                tables::Webhook::ENABLED.set(enabled),
            ],
        )
        .await
        .map_err(db_err("update webhook"))?;
    get(db, id).await
}

/// Removes a webhook and, through the schema, its deliveries.
pub async fn delete(db: &AsyncPgDb, id: &str) -> Result<(), Error> {
    tables::Webhook::query()
        .filter(tables::Webhook::ID.eq(id.to_owned()))
        .delete_async(db)
        .await
        .map_err(db_err("delete webhook"))?;
    Ok(())
}

/// Adds one pending delivery to a webhook, due at once.
pub async fn enqueue_for(
    db: &AsyncPgDb,
    webhook_id: &str,
    event_id: &str,
    event_type: &str,
    payload: &str,
) -> Result<Delivery, Error> {
    let at = ms(Utc::now());
    let mut row = tables::Delivery {
        id: new_id(),
        webhook_id: webhook_id.to_owned(),
        event_id: event_id.to_owned(),
        event_type: event_type.to_owned(),
        payload: payload.to_owned(),
        status: PENDING,
        attempts: 0,
        response_code: 0,
        error: String::new(),
        create_time: at,
        last_attempt: None,
        next_attempt: Some(at),
    };
    row.insert_async(db).await.map_err(db_err("enqueue"))?;
    super::dispatch::queued().kick();
    Ok(delivery_of(row))
}

/// One pending delivery per enabled webhook of the team that wants the
/// event; how many there were.
pub async fn enqueue(
    db: &AsyncPgDb,
    team: &str,
    event_id: &str,
    event_type: &str,
    payload: &str,
) -> Result<usize, Error> {
    let mut n = 0;
    for w in list(db, team).await? {
        if w.enabled && w.wants(event_type) {
            enqueue_for(db, &w.id, event_id, event_type, payload).await?;
            n += 1;
        }
    }
    Ok(n)
}

/// Up to `limit` pending deliveries whose time has come, oldest first,
/// leaving out those of the webhooks in `skip`: Go's `DueDeliveries`.
pub async fn due(
    db: &AsyncPgDb,
    limit: u64,
    skip: impl IntoIterator<Item = String>,
) -> Result<Vec<Delivery>, Error> {
    let rows = tables::Delivery::query()
        .filter(tables::Delivery::STATUS.eq(PENDING))
        .filter(tables::Delivery::NEXT_ATTEMPT.le(Some(Utc::now())))
        .filter(tables::Delivery::WEBHOOK_ID.not_in(skip))
        .order_by(tables::Delivery::NEXT_ATTEMPT.asc())
        .order_by(tables::Delivery::ID.asc())
        .limit(limit)
        .all_async(db)
        .await
        .map_err(db_err("due deliveries"))?;
    Ok(rows.into_iter().map(delivery_of).collect())
}

/// How one attempt at a delivery went.
#[derive(Clone, Debug, PartialEq)]
pub struct Outcome {
    pub status: i32,
    pub code: i64,
    pub error: String,
    /// When to try again, for one still pending.
    pub next: Option<DateTime<Utc>>,
}

/// Stores the outcome of one attempt and counts it: Go's `RecordAttempt`.
/// The row is held while it is counted, so no attempt is lost.
pub async fn record_attempt(db: &AsyncPgDb, id: &str, out: &Outcome) -> Result<(), Error> {
    let failed = db_err("record attempt");
    let tx = db.begin().await.map_err(&failed)?;
    let row = tables::Delivery::query()
        .filter(tables::Delivery::ID.eq(id.to_owned()))
        .for_update()
        .first_async(&tx)
        .await
        .map_err(&failed)?;
    // One deleted meanwhile, with its webhook, has nothing to record.
    let Some(row) = row else {
        return tx.rollback().await.map_err(&failed);
    };
    tables::Delivery::query()
        .filter(tables::Delivery::ID.eq(id.to_owned()))
        .update_async(
            &tx,
            vec![
                tables::Delivery::STATUS.set(out.status),
                tables::Delivery::ATTEMPTS.set(row.attempts.saturating_add(1)),
                tables::Delivery::RESPONSE_CODE.set(out.code),
                tables::Delivery::ERROR.set(out.error.clone()),
                tables::Delivery::LAST_ATTEMPT.set(Some(ms(Utc::now()))),
                tables::Delivery::NEXT_ATTEMPT.set(out.next.map(ms)),
            ],
        )
        .await
        .map_err(&failed)?;
    tx.commit().await.map_err(&failed)
}

/// One delivery.
pub async fn get_delivery(db: &AsyncPgDb, id: &str) -> Result<Option<Delivery>, Error> {
    let row = tables::Delivery::query()
        .filter(tables::Delivery::ID.eq(id.to_owned()))
        .first_async(db)
        .await
        .map_err(db_err("get delivery"))?;
    Ok(row.map(delivery_of))
}

/// A webhook's deliveries newest first, up to `limit`, older than
/// `before` when set.
pub async fn list_deliveries(
    db: &AsyncPgDb,
    webhook_id: &str,
    before: &str,
    limit: u64,
) -> Result<Vec<Delivery>, Error> {
    let mut q =
        tables::Delivery::query().filter(tables::Delivery::WEBHOOK_ID.eq(webhook_id.to_owned()));
    if !before.is_empty() {
        q = q.filter(tables::Delivery::ID.lt(before.to_owned()));
    }
    let rows = q
        .order_by(tables::Delivery::ID.desc())
        .limit(limit)
        .all_async(db)
        .await
        .map_err(db_err("list deliveries"))?;
    Ok(rows.into_iter().map(delivery_of).collect())
}

/// A webhook's most recent delivery.
pub async fn last_delivery(db: &AsyncPgDb, webhook_id: &str) -> Result<Option<Delivery>, Error> {
    Ok(list_deliveries(db, webhook_id, "", 1).await?.pop())
}
