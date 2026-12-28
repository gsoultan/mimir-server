// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! `WebhookService`, answered as internal/api's webhooks.go answers it.

use std::rc::Rc;

use chrono::Utc;
use kakarot::grpcx::{self, Named};
use kakarot::{Code, Ctx, Endpoint, Error, Result};
use mimir_api::mimir::v1 as pb;
use stormbreaker::driver::postgres::AsyncPgDb;

use super::store::{self, Delivery, NewWebhook, Webhook};
use super::{check_url, new_event_id, payload, Json, EVENT_TYPES};
use crate::accounts::service::{clean_name, timestamp, valid_id, Recorder};
use crate::auth::{self, internal, Guard, Principal};
use crate::db::Database;
use crate::password;
use crate::secret::SecretBox;

kakarot::grpc_service!(pub WebhookService = "mimir.v1.WebhookService");

/// The longest webhook address, in bytes.
const MAX_URL: usize = 2048;

/// What the webhook calls read from.
#[derive(Clone)]
pub struct Webhooks {
    db: Database,
    record: Recorder,
    secrets: Option<SecretBox>,
    allow_private: bool,
}

impl Webhooks {
    pub fn new(
        db: Database,
        record: Recorder,
        secrets: Option<SecretBox>,
        allow_private: bool,
    ) -> Webhooks {
        Webhooks {
            db,
            record,
            secrets,
            allow_private,
        }
    }

    async fn db(&self) -> Result<AsyncPgDb> {
        self.db.get().await.map_err(|e| internal("database", e))
    }

    /// The service, behind `guard`.
    pub fn service(&self, guard: &Guard) -> grpcx::Service<WebhookService> {
        let s = Rc::new(self.clone());
        let svc = grpcx::Service::<WebhookService>::new(&[]);
        svc.intercept(guard.interceptor());
        svc.unary("ListWebhooks", endpoint(&s, Webhooks::list_webhooks));
        svc.unary("CreateWebhook", endpoint(&s, Webhooks::create_webhook));
        svc.unary("UpdateWebhook", endpoint(&s, Webhooks::update_webhook));
        svc.unary("DeleteWebhook", endpoint(&s, Webhooks::delete_webhook));
        svc.unary("SendTestEvent", endpoint(&s, Webhooks::send_test_event));
        svc.unary("ListDeliveries", endpoint(&s, Webhooks::list_deliveries));
        svc.unary("Redeliver", endpoint(&s, Webhooks::redeliver));
        svc
    }

    /// One of the caller's team's webhooks, or "No such webhook.".
    async fn owned(&self, db: &AsyncPgDb, p: &Principal, id: &str) -> Result<Webhook> {
        let missing = || Error::new(Code::NOT_FOUND, "No such webhook.");
        if !valid_id(id) {
            return Err(missing());
        }
        match store::get(db, id).await? {
            Some(w) if w.team_id == p.team() => Ok(w),
            _ => Err(missing()),
        }
    }

    fn clean(
        &self,
        name: &str,
        url: &str,
        events: &[String],
    ) -> Result<(String, String, Vec<String>)> {
        let name = clean_name("webhook", name)?;
        let url = url.trim();
        if url.len() > MAX_URL {
            return Err(invalid("That address is too long."));
        }
        check_url(url, self.allow_private).map_err(invalid)?;
        let mut out: Vec<String> = Vec::new();
        for e in events {
            if !EVENT_TYPES.contains(&e.as_str()) {
                return Err(invalid(&format!("Unknown event {}.", go_quote(e))));
            }
            if !out.contains(e) {
                out.push(e.clone());
            }
        }
        Ok((name, url.to_owned(), out))
    }

    async fn list_webhooks(
        &self,
        ctx: Ctx,
        _req: pb::ListWebhooksRequest,
    ) -> Result<pb::ListWebhooksResponse> {
        let p = caller(&ctx)?;
        let db = self.db().await?;
        let mut webhooks = Vec::new();
        for w in store::list(&db, p.team()).await? {
            let mut wp = webhook_proto(&w);
            wp.last_delivery = store::last_delivery(&db, &w.id)
                .await?
                .map(|d| delivery_proto(&d));
            webhooks.push(wp);
        }
        Ok(pb::ListWebhooksResponse {
            webhooks,
            event_types: EVENT_TYPES.iter().map(|e| (*e).to_owned()).collect(),
        })
    }

    async fn create_webhook(
        &self,
        ctx: Ctx,
        req: pb::CreateWebhookRequest,
    ) -> Result<pb::CreateWebhookResponse> {
        let p = caller(&ctx)?;
        let (name, url, events) = self.clean(&req.name, &req.url, &req.events)?;
        let box_ = self.secrets.as_ref().ok_or_else(|| {
            internal(
                "webhook secret",
                "no secret key: start the Go server once to make it",
            )
        })?;
        let (secret, _) =
            password::new_token("whsec_").ok_or_else(|| internal("webhook", "no randomness"))?;
        let db = self.db().await?;
        let w = store::create(
            &db,
            box_,
            NewWebhook {
                name: &name,
                url: &url,
                events: &events,
                team: p.team(),
            },
            &secret,
        )
        .await?;
        self.record
            .audit(p, "webhook.create", &w.name, &w.url)
            .await;
        Ok(pb::CreateWebhookResponse {
            webhook: Some(webhook_proto(&w)),
            secret,
        })
    }

    async fn update_webhook(
        &self,
        ctx: Ctx,
        req: pb::UpdateWebhookRequest,
    ) -> Result<pb::UpdateWebhookResponse> {
        let p = caller(&ctx)?;
        let db = self.db().await?;
        let w = self.owned(&db, p, &req.id).await?;
        let (name, url, events) = self.clean(&req.name, &req.url, &req.events)?;
        let w = store::update(&db, &w.id, &name, &url, &events, req.enabled)
            .await?
            .ok_or_else(|| internal("update webhook", "gone"))?;
        let note = if w.enabled { "" } else { ", disabled" };
        self.record
            .audit(p, "webhook.update", &w.name, &format!("{}{note}", w.url))
            .await;
        Ok(pb::UpdateWebhookResponse {
            webhook: Some(webhook_proto(&w)),
        })
    }

    async fn delete_webhook(
        &self,
        ctx: Ctx,
        req: pb::DeleteWebhookRequest,
    ) -> Result<pb::DeleteWebhookResponse> {
        let p = caller(&ctx)?;
        let db = self.db().await?;
        let w = self.owned(&db, p, &req.id).await?;
        store::delete(&db, &w.id).await?;
        self.record.audit(p, "webhook.delete", &w.name, "").await;
        Ok(pb::DeleteWebhookResponse {})
    }

    async fn send_test_event(
        &self,
        ctx: Ctx,
        req: pb::SendTestEventRequest,
    ) -> Result<pb::SendTestEventResponse> {
        let p = caller(&ctx)?;
        let db = self.db().await?;
        let w = self.owned(&db, p, &req.id).await?;
        let id = new_event_id();
        let body = payload(
            &id,
            "test",
            Utc::now(),
            &Json::map(vec![
                ("message", Json::str("This is a test from mimir.")),
                ("sent_by", Json::str(&p.user.email)),
            ]),
        );
        let d = store::enqueue_for(&db, &w.id, &id, "test", &body).await?;
        Ok(pb::SendTestEventResponse {
            delivery: Some(delivery_proto(&d)),
        })
    }

    async fn list_deliveries(
        &self,
        ctx: Ctx,
        req: pb::ListDeliveriesRequest,
    ) -> Result<pb::ListDeliveriesResponse> {
        let p = caller(&ctx)?;
        let db = self.db().await?;
        let w = self.owned(&db, p, &req.webhook_id).await?;
        let size = if req.page_size <= 0 || req.page_size > 200 {
            50
        } else {
            usize::try_from(req.page_size).unwrap_or(50)
        };
        let before = req.page_token;
        if !before.is_empty() && !valid_id(&before) {
            return Err(invalid("That page token isn't valid."));
        }
        let mut ds = store::list_deliveries(&db, &w.id, &before, (size + 1) as u64).await?;
        let mut next = String::new();
        if ds.len() > size {
            ds.truncate(size);
            next = ds.last().map(|d| d.id.clone()).unwrap_or_default();
        }
        Ok(pb::ListDeliveriesResponse {
            deliveries: ds.iter().map(delivery_proto).collect(),
            next_page_token: next,
        })
    }

    async fn redeliver(
        &self,
        ctx: Ctx,
        req: pb::RedeliverRequest,
    ) -> Result<pb::RedeliverResponse> {
        let p = caller(&ctx)?;
        let missing = || Error::new(Code::NOT_FOUND, "No such delivery.");
        if !valid_id(&req.id) {
            return Err(missing());
        }
        let db = self.db().await?;
        let old = store::get_delivery(&db, &req.id)
            .await?
            .ok_or_else(missing)?;
        if let Err(e) = self.owned(&db, p, &old.webhook_id).await {
            return Err(if e.is(Code::NOT_FOUND) { missing() } else { e });
        }
        let d = store::enqueue_for(
            &db,
            &old.webhook_id,
            &old.event_id,
            &old.event_type,
            &old.payload,
        )
        .await?;
        Ok(pb::RedeliverResponse {
            delivery: Some(delivery_proto(&d)),
        })
    }
}

/// Announces an event to one team's webhooks, as Go's `emitIn` does: it
/// never fails the caller, since the change already happened.
pub async fn emit_in(db: &AsyncPgDb, team: &str, event_type: &str, data: &Json) {
    if team.is_empty() {
        return;
    }
    let id = new_event_id();
    let body = payload(&id, event_type, Utc::now(), data);
    if let Err(e) = store::enqueue(db, team, &id, event_type, &body).await {
        eprintln!(
            "mimir-server-rs: webhook enqueue {event_type}: {:?}",
            e.message
        );
    }
}

/// An endpoint calling `f` on the shared state.
fn endpoint<Req, Resp, F>(s: &Rc<Webhooks>, f: F) -> Endpoint<Req, Resp>
where
    Req: 'static,
    Resp: 'static,
    F: AsyncFn(&Webhooks, Ctx, Req) -> Result<Resp> + 'static,
{
    let s = s.clone();
    let f = Rc::new(f);
    Endpoint::new(async move |ctx: Ctx, req: Req| f(&s, ctx, req).await)
}

fn caller(ctx: &Ctx) -> Result<&Principal> {
    auth::principal(ctx).ok_or_else(|| Error::new(Code::UNAUTHORIZED, "Sign in to continue."))
}

fn invalid(msg: &str) -> Error {
    Error::new(Code::INVALID, msg.to_owned())
}

/// A string as Go's `%q` writes it, for the printable text a person types.
fn go_quote(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => out.push_str(&format!("\\x{:02x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// The paths of the methods served, for the front.
pub fn paths(svc: &grpcx::Service<WebhookService>) -> Vec<String> {
    svc.methods()
        .into_iter()
        .map(|m| format!("/{}/{m}", WebhookService::NAME))
        .collect()
}

fn webhook_proto(w: &Webhook) -> pb::Webhook {
    pb::Webhook {
        id: w.id.clone(),
        name: w.name.clone(),
        url: w.url.clone(),
        events: w.events.clone(),
        enabled: w.enabled,
        create_time: Some(timestamp(w.created)),
        last_delivery: None,
    }
}

fn delivery_proto(d: &Delivery) -> pb::Delivery {
    pb::Delivery {
        id: d.id.clone(),
        webhook_id: d.webhook_id.clone(),
        event_type: d.event_type.clone(),
        event_id: d.event_id.clone(),
        // The table holds 1 to 3 only.
        status: match d.status {
            store::PENDING => pb::DeliveryStatus::Pending,
            store::DELIVERED => pb::DeliveryStatus::Delivered,
            store::FAILED => pb::DeliveryStatus::Failed,
            _ => pb::DeliveryStatus::Unspecified,
        },
        attempts: i32::try_from(d.attempts).unwrap_or(i32::MAX),
        response_code: i32::try_from(d.response_code).unwrap_or(i32::MAX),
        error: d.error.clone(),
        create_time: Some(timestamp(d.created)),
        last_attempt_time: d.last_attempt.map(timestamp),
        next_attempt_time: d.next_attempt.map(timestamp),
        payload: d.payload.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quotes_as_go_does() {
        assert_eq!(go_quote("a\"b\\c\n"), r#""a\"b\\c\n""#);
        assert_eq!(go_quote("x\u{1}"), r#""x\x01""#);
    }
}
