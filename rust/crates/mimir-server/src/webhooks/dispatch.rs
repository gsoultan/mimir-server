// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Sends what is due in the outbox: internal/webhook's `Dispatcher`.
//!
//! Each event is signed, retried for about a day, and never sent to a
//! private address unless the server allows it. Different webhooks are sent
//! to at the same time, so a slow endpoint holds up only its own events;
//! each webhook gets its events one at a time, in order.
//!
//! Only one dispatcher may run against a database, or events go out twice:
//! the switch starts [`Dispatcher::run`] once the Go server's has stopped.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::LazyLock;
use std::time::Duration;

use chrono::{DateTime, Utc};
use hmac::{Hmac, Mac};
use sha2::Sha256;

use super::check_url;
use super::store::{self, Delivery, Outcome, Webhook, DELIVERED, FAILED, PENDING};
use crate::alerts::Notifier;
use crate::background::{self, Every, Kick, Stop};
use crate::db::Database;
use crate::log;
use crate::outbound::http::{Client, Request, Settings};
use crate::outbound::{Error, Reach};
use crate::secret::SecretBox;

/// The gaps between attempts. They add up to about a day.
const BACKOFF: [Duration; 9] = [
    Duration::from_secs(10),
    Duration::from_secs(60),
    Duration::from_secs(5 * 60),
    Duration::from_secs(15 * 60),
    Duration::from_secs(60 * 60),
    Duration::from_secs(2 * 60 * 60),
    Duration::from_secs(4 * 60 * 60),
    Duration::from_secs(8 * 60 * 60),
    Duration::from_secs(8 * 60 * 60),
];

/// How often a delivery is tried before it fails for good.
pub const MAX_ATTEMPTS: usize = BACKOFF.len() + 1;

/// How many webhooks are sent to at once unless told otherwise.
pub const DEFAULT_WORKERS: usize = 8;

/// How often the outbox is looked at.
pub const LOOK_EVERY: Duration = Duration::from_secs(5);

/// How many due deliveries one look at the outbox reads.
const DUE_BATCH: usize = 100;

/// How long one attempt may take.
const ATTEMPT: Duration = Duration::from_secs(30);

/// How much of an endpoint's answer is read.
const ANSWER: usize = 64 << 10;

/// Rung whenever this process queues a delivery.
static QUEUED: LazyLock<Kick> = LazyLock::new(Kick::default);

/// What wakes the server's own dispatcher as soon as there is something to
/// send: Go's `Service.Kick`.
pub fn queued() -> Kick {
    QUEUED.clone()
}

/// The `Mimir-Signature` header for `body` at time `at`.
pub fn sign(secret: &str, at: DateTime<Utc>, body: &str) -> String {
    let ts = at.timestamp().to_string();
    // HMAC takes a key of any length.
    let Ok(mut mac) = Hmac::<Sha256>::new_from_slice(secret.as_bytes()) else {
        return String::new();
    };
    mac.update(ts.as_bytes());
    mac.update(b".");
    mac.update(body.as_bytes());
    let mut out = format!("t={ts},v1=");
    for b in mac.finalize().into_bytes() {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

/// Sends due deliveries.
#[derive(Clone)]
pub struct Dispatcher {
    inner: Rc<Inner>,
}

struct Inner {
    db: Database,
    secrets: Option<SecretBox>,
    client: Client,
    allow_private: bool,
    workers: usize,
    /// Told when a delivery fails for good.
    notifier: Option<Notifier>,
    kick: Kick,
    /// The webhooks being sent to.
    in_flight: RefCell<HashSet<String>>,
    landed: kinetio::sync::Notify,
}

impl Dispatcher {
    /// With `allow_private`, it posts to local and private addresses. It
    /// sends to `workers` webhooks at once, [`DEFAULT_WORKERS`] for zero.
    /// `kick` wakes it when something is queued, from any core.
    pub fn new(
        db: Database,
        secrets: Option<SecretBox>,
        allow_private: bool,
        workers: usize,
        notifier: Option<Notifier>,
        kick: Kick,
    ) -> Dispatcher {
        let reach = if allow_private {
            Reach::Anywhere
        } else {
            Reach::Public
        };
        let mut settings = Settings::new(reach, ATTEMPT);
        settings.connect = Duration::from_secs(10);
        settings.keep = 10;
        Dispatcher {
            inner: Rc::new(Inner {
                db,
                secrets,
                client: Client::new(settings),
                allow_private,
                workers: if workers == 0 {
                    DEFAULT_WORKERS
                } else {
                    workers
                },
                notifier,
                kick,
                in_flight: RefCell::default(),
                landed: kinetio::sync::Notify::new(),
            }),
        }
    }

    /// Delivers due events until it is time to stop, looking every
    /// `interval` and on each kick. It ends once the deliveries in flight
    /// have stopped.
    pub async fn run(self, stop: Stop, interval: Duration) {
        let mut every = Every::new(interval);
        loop {
            self.dispatch(&stop, None).await;
            if !every.beat_or(&stop, &self.inner.kick).await {
                break;
            }
        }
        self.settle().await;
    }

    /// Sends everything that is due right now and waits for it.
    pub async fn tick(&self, stop: &Stop) {
        // Each webhook gets one turn, so a delivery that can't be recorded
        // isn't tried again and again.
        let mut seen = HashSet::new();
        while !stop.stopped() {
            let started = self.dispatch(stop, Some(&mut seen)).await;
            self.settle().await;
            if started == 0 {
                return;
            }
        }
    }

    /// Waits until nothing is being sent.
    async fn settle(&self) {
        while !self.inner.in_flight.borrow().is_empty() {
            self.inner.landed.notified().await;
        }
    }

    /// Starts sending the due deliveries of up to the free number of
    /// webhooks, each webhook's in order in a task of its own, and says how
    /// many it started. Webhooks already being sent to, and those in
    /// `seen`, are left out; started ones are added to `seen`.
    async fn dispatch(&self, stop: &Stop, mut seen: Option<&mut HashSet<String>>) -> usize {
        let (free, mut skip) = {
            let busy = self.inner.in_flight.borrow();
            let skip: Vec<String> = busy.iter().cloned().collect();
            (self.inner.workers.saturating_sub(busy.len()), skip)
        };
        if free == 0 {
            return 0;
        }
        if let Some(seen) = &seen {
            skip.extend(seen.iter().cloned());
        }
        let Some(due) = stop.or(self.due(skip)).await else {
            return 0;
        };
        let full = due.len() == DUE_BATCH;
        let mut started = 0;
        for (id, batch) in by_webhook(due) {
            if started == free {
                break;
            }
            if !self.inner.in_flight.borrow_mut().insert(id.clone()) {
                continue;
            }
            if let Some(seen) = seen.as_mut() {
                seen.insert(id.clone());
            }
            started += 1;
            kinetio::spawn(self.clone().send_batch(stop.clone(), id, batch));
        }
        if started > 0 && full {
            // The batch was full, so other webhooks may be waiting behind
            // these; look again now that these are left out.
            self.inner.kick.kick();
        }
        started
    }

    async fn due(&self, skip: Vec<String>) -> Vec<Delivery> {
        let found = match self.inner.db.get().await {
            Ok(db) => store::due(&db, DUE_BATCH as u64, skip)
                .await
                .map_err(|e| e.to_string()),
            Err(e) => Err(e),
        };
        found.unwrap_or_else(|e| {
            log::error("webhooks: list due", &[("error", e.to_string().into())]);
            Vec::new()
        })
    }

    /// Sends a webhook's deliveries, one after the other. One that breaks
    /// stops the batch until the next round, not the server.
    async fn send_batch(self, stop: Stop, id: String, batch: Vec<Delivery>) {
        let recorded = Rc::new(Cell::new(false));
        let what = format!("sending to webhook {id}");
        let (this, noted) = (self.clone(), recorded.clone());
        background::run(&what, async move {
            for delivery in batch {
                if stop.stopped() {
                    return;
                }
                if this.attempt(&stop, delivery).await {
                    noted.set(true);
                }
            }
        })
        .await;
        self.inner.in_flight.borrow_mut().remove(&id);
        self.inner.landed.notify_waiters();
        // When its deliveries got somewhere there may be more to send now;
        // otherwise the next look will do, so a delivery that can't be
        // recorded isn't tried in a tight loop.
        if recorded.get() {
            self.inner.kick.kick();
        }
    }

    /// Sends one delivery and records the outcome. Says whether that was
    /// recorded.
    async fn attempt(&self, stop: &Stop, delivery: Delivery) -> bool {
        let found = match self.inner.db.get().await {
            Ok(db) => store::with_secret(&db, self.inner.secrets.as_ref(), &delivery.webhook_id)
                .await
                .map(|w| w.map(|(w, secret)| (db, w, secret)))
                .map_err(|e| e.to_string()),
            Err(e) => Err(e),
        };
        let (db, webhook, secret) = match found {
            Ok(Some(found)) => found,
            Ok(None) => return false,
            Err(e) => {
                log::error(
                    "webhooks: load",
                    &[
                        ("delivery", (&delivery.id).into()),
                        ("error", e.to_string().into()),
                    ],
                );
                return false;
            }
        };
        // Stopping cuts an attempt short; it stays pending and is sent
        // again on the next start.
        let Some(sent) = stop.or(self.send(&webhook, &secret, &delivery)).await else {
            return false;
        };
        let attempts = delivery.attempts.saturating_add(1);
        let out = outcome(sent, delivery.attempts, Utc::now());
        // The outcome is recorded even if the server started stopping just
        // now, so a delivered event isn't sent twice.
        if let Err(e) = store::record_attempt(&db, &delivery.id, &out).await {
            log::error(
                "webhooks: record",
                &[
                    ("delivery", (&delivery.id).into()),
                    ("error", e.to_string().into()),
                ],
            );
            return false;
        }
        log::info(
            "webhook delivery",
            &[
                ("webhook", (&webhook.name).into()),
                ("event", (&delivery.event_type).into()),
                ("attempt", attempts.into()),
                ("status", out.code.into()),
                ("error", (&out.error).into()),
            ],
        );
        if out.status == FAILED {
            self.gave_up(&webhook, &delivery, attempts, &out.error)
                .await;
        }
        true
    }

    async fn gave_up(&self, w: &Webhook, d: &Delivery, attempts: i64, error: &str) {
        let Some(notifier) = &self.inner.notifier else {
            return;
        };
        let subject = format!("Webhook {} is failing", w.name);
        let body = format!(
            "mimir gave up sending a {} event to {} after {attempts} tries.\nLast error: {error}\n\nCheck the endpoint, then use Send again under Connect your apps.",
            d.event_type, w.url
        );
        notifier.notify(&subject, &body).await;
    }

    /// Makes one attempt: the endpoint's status, and what went wrong when
    /// it isn't a 2xx.
    async fn send(&self, w: &Webhook, secret: &str, d: &Delivery) -> (i64, Option<String>) {
        if let Err(why) = check_url(&w.url, self.inner.allow_private) {
            return (0, Some(why.to_owned()));
        }
        let signature = sign(secret, Utc::now(), &d.payload);
        let headers = [
            ("Content-Type", "application/json"),
            ("User-Agent", "mimir-server"),
            ("Mimir-Event", d.event_type.as_str()),
            ("Mimir-Event-Id", d.event_id.as_str()),
            ("Mimir-Delivery-Id", d.id.as_str()),
            ("Mimir-Signature", signature.as_str()),
        ];
        let req = Request {
            method: "POST",
            url: w.url.trim(),
            headers: &headers,
            body: d.payload.as_bytes(),
        };
        match self.inner.client.send(req, ANSWER).await {
            Ok(res) if (200..300).contains(&res.status) => (i64::from(res.status), None),
            Ok(res) => (
                i64::from(res.status),
                Some(format!("the endpoint answered {}", res.status)),
            ),
            Err(e) => (0, Some(format!("couldn't connect: {}", short(&e)))),
        }
    }
}

/// The last part of an error, what a person needs: Go's `shortErr`.
fn short(e: &Error) -> String {
    let s = e.to_string();
    s.rsplit_once(": ")
        .map_or(s.as_str(), |(_, last)| last)
        .to_owned()
}

/// What an attempt that ended with `sent` is recorded as, after `before`
/// attempts: delivered, or tried again after a gap that grows, or failed.
fn outcome(sent: (i64, Option<String>), before: i64, now: DateTime<Utc>) -> Outcome {
    let (code, error) = sent;
    let Some(error) = error else {
        return Outcome {
            status: DELIVERED,
            code,
            error: String::new(),
            next: None,
        };
    };
    let gap = usize::try_from(before).ok().and_then(|n| BACKOFF.get(n));
    Outcome {
        status: if gap.is_some() { PENDING } else { FAILED },
        code,
        error,
        next: gap.map(|gap| now + *gap),
    }
}

/// The deliveries by webhook, both in the outbox's order.
fn by_webhook(due: Vec<Delivery>) -> Vec<(String, Vec<Delivery>)> {
    let mut groups: Vec<(String, Vec<Delivery>)> = Vec::new();
    let mut at: HashMap<String, usize> = HashMap::new();
    for d in due {
        let i = *at.entry(d.webhook_id.clone()).or_insert_with(|| {
            groups.push((d.webhook_id.clone(), Vec::new()));
            groups.len() - 1
        });
        if let Some((_, batch)) = groups.get_mut(i) {
            batch.push(d);
        }
    }
    groups
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn signed_as_go_signs() {
        let at = DateTime::from_timestamp(1_767_323_045, 0).unwrap();
        // Printed by Go's webhook.Sign for the same secret, time and body.
        assert_eq!(
            sign("s3cret", at, r#"{"id":"1"}"#),
            "t=1767323045,v1=0a573f4ee0c95911b2d721fd80bf8d60fe05edcaffddf790ebdcf3a045fe2888"
        );
    }

    #[test]
    fn retried_for_about_a_day_and_then_given_up() {
        let now = Utc::now();
        let failed = || (500, Some("the endpoint answered 500".to_owned()));
        let first = outcome(failed(), 0, now);
        assert_eq!(first.status, PENDING);
        assert_eq!(first.next, Some(now + chrono::Duration::seconds(10)));
        let last = outcome(failed(), 8, now);
        assert_eq!(last.next, Some(now + chrono::Duration::hours(8)));
        let over = outcome(failed(), 9, now);
        assert_eq!((over.status, over.next), (FAILED, None));
        assert_eq!(outcome((204, None), 3, now).status, DELIVERED);
        let day: Duration = BACKOFF.iter().sum();
        assert!(day > Duration::from_secs(23 * 60 * 60) && day < Duration::from_secs(25 * 60 * 60));
    }

    #[test]
    fn errors_are_cut_to_their_last_part() {
        let to = "127.0.0.1:1".parse().unwrap();
        let why = std::io::Error::from_raw_os_error(111);
        assert_eq!(short(&Error::Dial { to, why }), "connection refused");
        assert_eq!(
            short(&Error::Refused {
                host: "in.example".into(),
                dialled: None
            }),
            "in.example points inside the network"
        );
    }
}
