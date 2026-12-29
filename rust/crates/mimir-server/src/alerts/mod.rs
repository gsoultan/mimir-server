// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Tells people when something needs them, by email or Telegram, using the
//! settings kept in the database: internal/alert.

pub mod smtp;

use std::rc::Rc;
use std::time::Duration;

use kakarot::Error;
use kinetio_http::client::Proxies;
use serde_json::Value;
use stormbreaker::driver::postgres::AsyncPgDb;

use crate::auth::internal;
use crate::db::Database;
use crate::log;
use crate::outbound::http::{Client, Request, Settings};
use crate::outbound::Reach;
use crate::secret::SecretBox;
use crate::settings::{gojson::Obj, store, Email, Telegram, KEY_EMAIL, KEY_TELEGRAM};

/// How long one message to Telegram may take.
const TELEGRAM_TIMEOUT: Duration = Duration::from_secs(15);

/// Where Telegram's bots are.
const TELEGRAM: &str = "https://api.telegram.org";

/// Reads both channels' settings: Go's `alert.Load`.
pub async fn load(db: &AsyncPgDb, secrets: Option<&SecretBox>) -> Result<(Email, Telegram), Error> {
    let email = match stored(db, secrets, KEY_EMAIL).await? {
        Some(v) => Email::from_json(&v).map_err(|e| internal("email setting", e))?,
        None => Email::default(),
    };
    let telegram = match stored(db, secrets, KEY_TELEGRAM).await? {
        Some(v) => Telegram::from_json(&v).map_err(|e| internal("telegram setting", e))?,
        None => Telegram::default(),
    };
    Ok((email, telegram))
}

async fn stored(
    db: &AsyncPgDb,
    secrets: Option<&SecretBox>,
    key: &str,
) -> Result<Option<Value>, Error> {
    let raw = store::get(db, secrets, key).await?;
    if raw.is_empty() {
        return Ok(None);
    }
    serde_json::from_str(&raw)
        .map(Some)
        .map_err(|e| internal(key, e))
}

/// Sends alerts through every channel that is on.
#[derive(Clone)]
pub struct Notifier {
    db: Database,
    secrets: Option<SecretBox>,
    client: Client,
    telegram: Rc<str>,
}

impl Notifier {
    pub fn new(db: Database, secrets: Option<SecretBox>) -> Notifier {
        let mut settings = Settings::new(Reach::Anywhere, TELEGRAM_TIMEOUT);
        settings.proxies = Proxies::from_env().unwrap_or_else(|name| {
            log::warn(
                "alerts: this proxy can't be used; going direct",
                &[("variable", name.into())],
            );
            Proxies::none()
        });
        Notifier {
            db,
            secrets,
            client: Client::new(settings),
            telegram: Rc::from(TELEGRAM),
        }
    }

    /// Messages go to `address` in place of Telegram's, in tests.
    pub fn telegram_at(mut self, address: &str) -> Notifier {
        self.telegram = Rc::from(address);
        self
    }

    /// Sends subject and body everywhere that's on, logging failures
    /// rather than returning them: alerts are best effort.
    pub async fn notify(&self, subject: &str, body: &str) {
        let loaded = match self.db.get().await {
            Ok(db) => load(&db, self.secrets.as_ref())
                .await
                .map_err(|e| e.to_string()),
            Err(e) => Err(e),
        };
        let (email, telegram) = match loaded {
            Ok(both) => both,
            Err(e) => {
                return log::error("alerts: load settings", &[("error", e.to_string().into())])
            }
        };
        if email.enabled {
            if let Err(e) = send_email(&email, subject, body).await {
                log::error("alerts: email", &[("error", e.to_string().into())]);
            }
        }
        if telegram.enabled {
            let text = format!("{subject}\n\n{body}");
            if let Err(e) = self.send_telegram(&telegram, &text).await {
                log::error("alerts: telegram", &[("error", e.to_string().into())]);
            }
        }
    }

    /// Sends one message to the configured chat.
    pub async fn send_telegram(&self, t: &Telegram, text: &str) -> Result<(), String> {
        if t.bot_token.is_empty() || t.chat_id.is_empty() {
            return Err("telegram alerts need a bot token and a chat id".into());
        }
        let body = Obj::new()
            .str("chat_id", &t.chat_id)
            .str("text", text)
            .end();
        let url = format!("{}/bot{}/sendMessage", self.telegram, t.bot_token);
        let req = Request {
            method: "POST",
            url: &url,
            headers: &[("Content-Type", "application/json")],
            body: body.as_bytes(),
        };
        // Go puts the address in front of these, with the bot's token in
        // it; the token stays out of answers and logs here.
        let res = self
            .client
            .send(req, 4096)
            .await
            .map_err(|e| e.to_string())?;
        if res.status == 200 {
            return Ok(());
        }
        let said = serde_json::from_slice::<Value>(&res.body)
            .ok()
            .and_then(|v| Some(v.get("description")?.as_str()?.to_owned()))
            .filter(|d| !d.is_empty())
            .unwrap_or(res.status_line);
        Err(format!("telegram: {said}"))
    }
}

/// Sends one message through SMTP, with STARTTLS when the server offers it.
pub async fn send_email(e: &Email, subject: &str, body: &str) -> Result<(), String> {
    let to = e.to.as_deref().unwrap_or_default();
    if e.host.is_empty() || e.from.is_empty() || to.is_empty() {
        return Err(
            "email alerts need a server, a from address and at least one to address".into(),
        );
    }
    let port = if e.port == 0 { 587 } else { e.port };
    let port =
        u16::try_from(port).map_err(|_| format!("dial tcp: address {port}: invalid port"))?;
    let date = chrono::Local::now().format("%a, %d %b %Y %H:%M:%S %z");
    let message = format!(
        "From: {}\r\nTo: {}\r\nSubject: {}\r\nDate: {date}\r\nMIME-Version: 1.0\r\nContent-Type: text/plain; charset=utf-8\r\n\r\n{body}\r\n",
        e.from,
        to.join(", "),
        subject.replace('\n', " "),
    );
    let login = (!e.username.is_empty()).then_some(smtp::Login {
        user: &e.username,
        password: &e.password,
    });
    let mail = smtp::Mail {
        host: &e.host,
        port,
        login,
        from: &e.from,
        to,
        message: &message,
    };
    smtp::send(&mail, None).await
}
