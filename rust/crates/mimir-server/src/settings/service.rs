// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The `SettingsService` and `AuthService` calls served here, answered as
//! internal/api's settings.go, companydaysoff.go and access.go answer
//! them, and `SignInService` (see [`super::signin`]).
//!
//! Served: `UpdateAlerts`, `SendTestAlert`, `UpdateRetention`, `GetCompanyDaysOff`,
//! `UpdateCompanyDaysOff`, `GetSetupState`, `CheckDatabase` and, once the
//! server has its owner, `Setup`; on a server that stands alone also the
//! update calls ([`super::updates`]) and `GetAbout` ([`super::about`]). The
//! rest of `SettingsService` stays with the Go server, which keeps what it
//! reads in its memory or reads what the query builder can't say;
//! docs/rust-port.md says call by call.

use std::rc::Rc;
use std::sync::Arc;

use kakarot::grpcx::{self, Named};
use kakarot::{Code, Ctx, Endpoint, Error, Result};
use mimir_api::mimir::v1 as pb;
use stormbreaker::driver::postgres::AsyncPgDb;

use super::about::{self, WorkerVersions};
use super::daysoff::{self, DayOff};
use super::updates::{self, Upkeep};
use super::{
    store, CompanyDaysOff, Email, Retention, Telegram, DAYS_OFF_NONE, DAYS_OFF_QUERY,
    DAYS_OFF_UPLOAD, DEFAULT_RETENTION, KEY_COMPANY_DAYS_OFF, KEY_EMAIL, KEY_RETENTION,
    KEY_TELEGRAM,
};
use crate::accounts::service::{
    plain_address, Accounts, AuthService, Recorder, Services, SettingsService,
};
use crate::alerts::{self, Notifier};
use crate::auth::{self, internal, Guard, Principal, SETTINGS_MANAGE};
use crate::connections::service::Connections;
use crate::connections::store as saved;
use crate::connections::{conns, fetch, own, source};
use crate::csv;
use crate::db::Database;
use crate::front::pass_to_go;
use crate::secret::SecretBox;
use crate::sso::client::Client;
use crate::start::owner::{self, Opening};
use crate::text::go_quote;

/// The most a file of the company's days off may hold.
const MAX_DAYS_OFF_FILE: usize = 512 << 10;

/// How long a query for the days off may take: Go's `dbsource.Timeout`.
const FETCH_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5 * 60);

/// How long a test alert may take.
const TEST_ALERT: std::time::Duration = std::time::Duration::from_secs(20);

/// What the settings calls read from.
#[derive(Clone)]
pub struct Settings {
    pub(super) db: Database,
    pub(crate) record: Recorder,
    pub(super) secrets: Option<SecretBox>,
    /// The saved connections, for the company's days off read by a query.
    conns: Connections,
    /// What makes the first owner, on a server that stands alone.
    first: Option<(Accounts, Opening)>,
    /// The sign-in providers, as this core knows them.
    pub(crate) sso: Client,
    /// The server's own updates, on one that stands alone.
    pub(super) upkeep: Option<Arc<Upkeep>>,
    /// The connected workers' versions, for `GetAbout`.
    workers: Option<WorkerVersions>,
    /// Sends the test alerts, as real ones are sent.
    pub(super) notifier: Notifier,
}

impl Settings {
    /// `data` is the Go server's data directory (`-data`).
    pub fn new(
        db: Database,
        record: Recorder,
        secrets: Option<SecretBox>,
        data: String,
    ) -> Settings {
        let conns = Connections::new(db.clone(), record.clone(), secrets.clone(), data);
        let notifier = Notifier::new(db.clone(), secrets.clone());
        Settings {
            db,
            record,
            secrets,
            conns,
            first: None,
            sso: Client::new(),
            notifier,
            upkeep: None,
            workers: None,
        }
    }

    /// The same calls and those of a server that looks after itself: its
    /// updates and what it is built on.
    pub fn upkeep(self, upkeep: Option<Arc<Upkeep>>) -> Settings {
        Settings { upkeep, ..self }
    }

    /// Who knows the connected workers' versions.
    pub fn worker_versions(self, workers: WorkerVersions) -> Settings {
        Settings {
            workers: Some(workers),
            ..self
        }
    }

    /// The same calls on a server that makes its own first owner, for
    /// whoever knows the token `opening` holds.
    pub fn first_owner(self, accounts: Accounts, opening: Opening) -> Settings {
        Settings {
            first: Some((accounts, opening)),
            ..self
        }
    }

    pub(crate) async fn db(&self) -> Result<AsyncPgDb> {
        self.db.get().await.map_err(|e| internal("database", e))
    }

    /// Adds the calls served here to the account services' `AuthService`
    /// and `SettingsService`, and returns `SignInService`, behind `guard`.
    pub fn services(
        &self,
        guard: &Guard,
        accounts: &Services,
    ) -> grpcx::Service<super::signin::SignInService> {
        let s = Rc::new(self.clone());
        let auth = &accounts.auth;
        auth.unary("GetSetupState", endpoint(&s, Settings::get_setup_state));
        auth.unary("CheckDatabase", endpoint(&s, Settings::check_database));
        auth.unary("Setup", endpoint(&s, Settings::setup));
        let settings = &accounts.settings;
        settings.unary("UpdateAlerts", endpoint(&s, Settings::update_alerts));
        settings.unary("SendTestAlert", endpoint(&s, Settings::send_test_alert));
        settings.unary("UpdateRetention", endpoint(&s, Settings::update_retention));
        settings.unary(
            "GetCompanyDaysOff",
            endpoint(&s, Settings::get_company_days_off),
        );
        settings.unary(
            "UpdateCompanyDaysOff",
            endpoint(&s, Settings::update_company_days_off),
        );
        if let Some(upkeep) = &self.upkeep {
            updates::serve(&s, upkeep, settings);
            about::serve(&s, self.workers.clone(), settings);
        }
        super::signin::service(&s, guard)
    }

    async fn load_alerts(&self, db: &AsyncPgDb) -> Result<(Email, Telegram)> {
        alerts::load(db, self.secrets.as_ref()).await
    }

    /// Go's `UpdateAlerts`: both channels checked and stored, an empty
    /// password or bot token keeping the stored one. An address only
    /// net/mail's full parser can judge (a name, quotes, comments) is
    /// passed to the Go server.
    async fn update_alerts(
        &self,
        ctx: Ctx,
        req: pb::UpdateAlertsRequest,
    ) -> Result<pb::UpdateAlertsResponse> {
        let p = caller(&ctx)?;
        let db = self.db().await?;
        let (cur, cur_t) = self.load_alerts(&db).await?;
        let em = req.email.unwrap_or_default();
        let mut e = Email {
            enabled: em.enabled,
            host: em.host.trim().to_owned(),
            port: i64::from(em.port),
            username: em.username.trim().to_owned(),
            password: em.password,
            from: em.from.trim().to_owned(),
            to: None,
        };
        if e.password.is_empty() {
            e.password = cur.password; // empty keeps the stored one
        }
        for to in &em.to {
            let to = to.trim();
            if to.is_empty() {
                continue;
            }
            if !to.contains('@') {
                return Err(invalid(&format!(
                    "{} doesn't look like an email address.",
                    go_quote(to)
                )));
            }
            if !plain_address(to) {
                return Err(pass_to_go(
                    &ctx,
                    "An address with a name, quotes or comments is read by the Go server.",
                ));
            }
            e.to.get_or_insert_with(Vec::new).push(to.to_owned());
        }
        if e.enabled {
            if e.host.is_empty() || e.from.is_empty() || e.to.is_none() {
                return Err(invalid(
                    "Email alerts need a mail server, a from address and at least one to address.",
                ));
            }
            if !(0..=65535).contains(&e.port) {
                return Err(invalid("The port must be between 1 and 65535."));
            }
        }
        let tg = req.telegram.unwrap_or_default();
        let mut t = Telegram {
            enabled: tg.enabled,
            bot_token: tg.bot_token.trim().to_owned(),
            chat_id: tg.chat_id.trim().to_owned(),
        };
        if t.bot_token.is_empty() {
            t.bot_token = cur_t.bot_token;
        }
        if t.enabled && (t.bot_token.is_empty() || t.chat_id.is_empty()) {
            return Err(invalid("Telegram alerts need a bot token and a chat id."));
        }
        let secrets = self.secrets.as_ref();
        store::set(&db, secrets, KEY_EMAIL, &e.to_json()).await?;
        store::set(&db, secrets, KEY_TELEGRAM, &t.to_json()).await?;
        drop(db);
        self.record
            .audit(
                p,
                "settings.alerts",
                "",
                &format!(
                    "email {}, telegram {}",
                    on_off(e.enabled),
                    on_off(t.enabled)
                ),
            )
            .await;
        Ok(pb::UpdateAlertsResponse {
            email: Some(email_proto(&e)),
            telegram: Some(telegram_proto(&t)),
        })
    }

    /// Go's `SendTestAlert`: one message through the channel picked, by the
    /// settings as they are kept, even when alerts are off.
    async fn send_test_alert(
        &self,
        ctx: Ctx,
        req: pb::SendTestAlertRequest,
    ) -> Result<pb::SendTestAlertResponse> {
        let p = caller(&ctx)?;
        let db = self.db().await?;
        let (e, t) = self.load_alerts(&db).await?;
        drop(db);
        let subject = "Test alert from mimir";
        let body = format!(
            "This is a test, sent by {}. If you can read it, alerts work.",
            p.user.email
        );
        let sent = match req.channel.as_str() {
            "email" => {
                kinetio::time::timeout(TEST_ALERT, alerts::send_email(&e, subject, &body)).await
            }
            "telegram" => {
                let text = format!("{subject}\n\n{body}");
                kinetio::time::timeout(TEST_ALERT, self.notifier.send_telegram(&t, &text)).await
            }
            _ => return Err(invalid("Pick email or telegram.")),
        };
        match sent.unwrap_or_else(|_| Err("context deadline exceeded".to_owned())) {
            Ok(()) => Ok(pb::SendTestAlertResponse::default()),
            Err(e) => Err(Error::new(
                Code::UNAVAILABLE,
                format!("Couldn't send it: {e}"),
            )),
        }
    }

    pub(crate) async fn load_retention(&self, db: &AsyncPgDb) -> Result<Retention> {
        let raw = store::get(db, None, KEY_RETENTION).await?;
        if raw.is_empty() {
            return Ok(DEFAULT_RETENTION);
        }
        Retention::from_json(&parse(&raw)?).map_err(|e| internal("retention setting", e))
    }

    /// Go's `UpdateRetention`.
    async fn update_retention(
        &self,
        ctx: Ctx,
        req: pb::UpdateRetentionRequest,
    ) -> Result<pb::UpdateRetentionResponse> {
        let p = caller(&ctx)?;
        let r = req.retention.unwrap_or_default();
        let r = Retention::check(i64::from(r.audit_days), i64::from(r.delivery_days))
            .map_err(invalid)?;
        let json = r.to_json();
        let db = self.db().await?;
        store::set(&db, None, KEY_RETENTION, &json).await?;
        drop(db);
        self.record.audit(p, "settings.retention", "", &json).await;
        Ok(pb::UpdateRetentionResponse {
            retention: Some(retention_proto(r)),
        })
    }

    /// Go's `GetSetupState`. A server with no database yet is the Go
    /// server's first-run setup's to answer.
    async fn get_setup_state(
        &self,
        ctx: Ctx,
        _req: pb::GetSetupStateRequest,
    ) -> Result<pb::GetSetupStateResponse> {
        if !self.db.configured() {
            return Err(pass_to_go(
                &ctx,
                "A server without a database is set up by the Go server.",
            ));
        }
        let db = self.db().await?;
        let n = store::count_users(&db).await?;
        let mut res = pb::GetSetupStateResponse {
            needs_setup: n == 0,
            ..Default::default()
        };
        if n == 0 {
            res.retention = Some(retention_proto(self.load_retention(&db).await?));
        }
        Ok(res)
    }

    /// Go's `CheckDatabase`, which is for a server that has no database yet.
    async fn check_database(
        &self,
        ctx: Ctx,
        _req: pb::CheckDatabaseRequest,
    ) -> Result<pb::CheckDatabaseResponse> {
        if !self.db.configured() {
            return Err(pass_to_go(
                &ctx,
                "A server without a database is set up by the Go server.",
            ));
        }
        Err(Error::new(
            auth::failed_precondition(),
            "This server already has its database.",
        ))
    }

    /// Go's `Setup`. Making the first owner needs the one-time setup token,
    /// which the server that made it at its start keeps in memory: this one
    /// when it stands alone, else the Go server, which the call is passed
    /// to.
    async fn setup(&self, ctx: Ctx, req: pb::SetupRequest) -> Result<pb::SetupResponse> {
        if !self.db.configured() {
            return Err(pass_to_go(
                &ctx,
                "A server without a database is set up by the Go server.",
            ));
        }
        let db = self.db().await?;
        if store::count_users(&db).await? > 0 {
            return Err(Error::new(
                auth::failed_precondition(),
                "This server is already set up. Sign in instead.",
            ));
        }
        drop(db);
        match &self.first {
            Some((accounts, opening)) => owner::make(accounts, opening, &ctx, req).await,
            None => Err(pass_to_go(
                &ctx,
                "The first owner is made by the Go server, which holds the setup token.",
            )),
        }
    }

    async fn load_company_days_off(&self, db: &AsyncPgDb) -> Result<CompanyDaysOff> {
        let raw = store::get(db, None, KEY_COMPANY_DAYS_OFF).await?;
        if raw.is_empty() {
            return Ok(CompanyDaysOff::default());
        }
        CompanyDaysOff::from_json(&parse(&raw)?).map_err(|e| internal("days off setting", e))
    }

    /// Go's `readCompanyDaysOff`: the days off now, or why, for people,
    /// they can't be read. A query on a database dbio's drivers don't
    /// read is passed to the Go server.
    async fn read_company_days_off(
        &self,
        ctx: &Ctx,
        c: &CompanyDaysOff,
    ) -> Result<(Vec<DayOff>, String)> {
        let b = match c.source.as_str() {
            DAYS_OFF_UPLOAD => c.csv.clone().into_bytes(),
            DAYS_OFF_QUERY => {
                let gone = || {
                    (
                        Vec::new(),
                        "The connection the company's days off are read through is gone. Pick another one in Settings."
                            .to_owned(),
                    )
                };
                let db = self.db().await?;
                let secrets = self.secrets.as_ref().ok_or_else(|| {
                    internal("connections", "no secret key yet: the Go server makes it")
                })?;
                let conn = match saved::get(&db, secrets, &c.connection_id).await? {
                    Some(conn) if conns::is_database(&conn.kind) => conn,
                    _ => return Ok(gone()),
                };
                drop(db);
                let (driver, dsn) = conns::source(&conn.kind, &conn.settings, &conn.secret);
                if driver != "postgres" && driver != "mysql" {
                    return Err(pass_to_go(
                        ctx,
                        "Reading this kind of database isn't served here yet.",
                    ));
                }
                let ours = self.db.url().and_then(own::OwnDatabase::new);
                let r = fetch::run(
                    &driver,
                    &dsn,
                    ours.as_ref(),
                    &c.query,
                    daysoff::MAX_DAYS_OFF,
                    2,
                    FETCH_TIMEOUT,
                )
                .await;
                match r {
                    Ok(r) => csv::write_all(&r.columns, &r.rows).into_bytes(),
                    Err(source::Failure::Bad(msg)) => {
                        return Ok((
                            Vec::new(),
                            format!("The company's days off query didn't give rows: {msg}"),
                        ))
                    }
                    Err(source::Failure::TimedOut) => return Ok((
                        Vec::new(),
                        "The company's days off query didn't give rows: context deadline exceeded"
                            .to_owned(),
                    )),
                    Err(source::Failure::NotHere(why)) => {
                        return Err(pass_to_go(
                            ctx,
                            &format!("Reading this database isn't served here yet ({why})."),
                        ))
                    }
                }
            }
            _ => return Ok((Vec::new(), String::new())),
        };
        match daysoff::read(&b) {
            Ok(days) => Ok((days, String::new())),
            Err(e) => Ok((Vec::new(), format!("The company's days off: {e}."))),
        }
    }

    /// Go's `GetCompanyDaysOff`: where they come from and the days now.
    /// Only people who manage settings see the file and the query.
    async fn get_company_days_off(
        &self,
        ctx: Ctx,
        _req: pb::GetCompanyDaysOffRequest,
    ) -> Result<pb::GetCompanyDaysOffResponse> {
        let p = caller(&ctx)?;
        let db = self.db().await?;
        let mut c = self.load_company_days_off(&db).await?;
        drop(db);
        let (days, problem) = self.read_company_days_off(&ctx, &c).await?;
        if !p.can(SETTINGS_MANAGE) {
            c = CompanyDaysOff {
                source: c.source,
                ..Default::default()
            };
        }
        Ok(pb::GetCompanyDaysOffResponse {
            days_off: Some(days_off_proto(&c)),
            days: days.iter().map(day_off_proto).collect(),
            problem,
        })
    }

    /// Go's `UpdateCompanyDaysOff`: the new source checked and read before
    /// it is kept.
    async fn update_company_days_off(
        &self,
        ctx: Ctx,
        req: pb::UpdateCompanyDaysOffRequest,
    ) -> Result<pb::UpdateCompanyDaysOffResponse> {
        let p = caller(&ctx)?;
        let input = req.days_off.unwrap_or_default();
        let mut c = CompanyDaysOff {
            source: input.source.trim().to_owned(),
            ..Default::default()
        };
        match c.source.as_str() {
            DAYS_OFF_NONE => {}
            DAYS_OFF_UPLOAD => {
                if input.csv.is_empty() {
                    return Err(invalid("Choose a file of days off."));
                }
                if input.csv.len() > MAX_DAYS_OFF_FILE {
                    return Err(invalid(&format!(
                        "The file of days off is over {} KB.",
                        MAX_DAYS_OFF_FILE >> 10
                    )));
                }
                let Ok(csv) = String::from_utf8(input.csv) else {
                    // Go answers with the bytes as sent but keeps them with
                    // U+FFFD in their place; it is left to Go to say so.
                    return Err(pass_to_go(
                        &ctx,
                        "A file of days off that isn't UTF-8 is read by the Go server.",
                    ));
                };
                c.csv = csv;
            }
            DAYS_OFF_QUERY => {
                c.connection_id = input.connection_id.trim().to_owned();
                c.query = input.query.trim().to_owned();
                if c.query.is_empty() {
                    return Err(invalid("Write the query that reads the days off."));
                }
                self.conns.database_source(&ctx, &c.connection_id).await?;
            }
            _ => return Err(invalid("Take the days off from a file, a query, or none.")),
        }
        let (days, problem) = self.read_company_days_off(&ctx, &c).await?;
        if !problem.is_empty() {
            return Err(invalid(&problem));
        }
        let db = self.db().await?;
        store::set(&db, None, KEY_COMPANY_DAYS_OFF, &c.to_json()).await?;
        drop(db);
        self.record
            .audit(
                p,
                "settings.days_off",
                "",
                &format!(
                    r#"{{"source":{},"days":{}}}"#,
                    go_quote(&c.source),
                    days.len()
                ),
            )
            .await;
        Ok(pb::UpdateCompanyDaysOffResponse {
            days_off: Some(days_off_proto(&c)),
            days: days.iter().map(day_off_proto).collect(),
        })
    }
}

fn parse(raw: &str) -> Result<serde_json::Value> {
    serde_json::from_str(raw).map_err(|e| internal("setting", e))
}

pub(crate) fn caller(ctx: &Ctx) -> Result<&Principal> {
    auth::principal(ctx).ok_or_else(|| Error::new(Code::UNAUTHORIZED, "Sign in to continue."))
}

pub(crate) fn invalid(msg: &str) -> Error {
    Error::new(Code::INVALID, msg.to_owned())
}

pub(super) fn on_off(b: bool) -> &'static str {
    if b {
        "on"
    } else {
        "off"
    }
}

pub(crate) fn email_proto(e: &Email) -> pb::EmailAlerts {
    pb::EmailAlerts {
        enabled: e.enabled,
        host: e.host.clone(),
        port: e.port as i32,
        username: e.username.clone(),
        password: String::new(),
        password_set: !e.password.is_empty(),
        from: e.from.clone(),
        to: e.to.clone().unwrap_or_default(),
    }
}

pub(crate) fn telegram_proto(t: &Telegram) -> pb::TelegramAlerts {
    pb::TelegramAlerts {
        enabled: t.enabled,
        bot_token: String::new(),
        token_set: !t.bot_token.is_empty(),
        chat_id: t.chat_id.clone(),
    }
}

pub(crate) fn retention_proto(r: Retention) -> pb::Retention {
    pb::Retention {
        audit_days: r.audit_days as i32,
        delivery_days: r.delivery_days as i32,
    }
}

fn days_off_proto(c: &CompanyDaysOff) -> pb::CompanyDaysOff {
    pb::CompanyDaysOff {
        source: c.source.clone(),
        csv: c.csv.clone().into_bytes(),
        connection_id: c.connection_id.clone(),
        query: c.query.clone(),
    }
}

fn day_off_proto(d: &DayOff) -> pb::DayOff {
    pb::DayOff {
        date: daysoff::date(d.start),
        end_date: if d.end != d.start {
            daysoff::date(d.end)
        } else {
            String::new()
        },
        salesperson_id: d.salesperson.clone(),
        name: d.name.clone(),
    }
}

/// The paths of the `AuthService` and `SettingsService` methods served
/// here for some requests only (see [`crate::front::Front::partly`]).
pub fn partly() -> Vec<String> {
    let auth = ["GetSetupState", "CheckDatabase", "Setup"]
        .iter()
        .map(|m| format!("/{}/{m}", AuthService::NAME));
    let settings = ["UpdateAlerts", "GetCompanyDaysOff", "UpdateCompanyDaysOff"]
        .iter()
        .map(|m| format!("/{}/{m}", SettingsService::NAME));
    auth.chain(settings).collect()
}

pub(super) fn endpoint<Req, Resp, F>(s: &Rc<Settings>, f: F) -> Endpoint<Req, Resp>
where
    Req: 'static,
    Resp: 'static,
    F: AsyncFn(&Settings, Ctx, Req) -> Result<Resp> + 'static,
{
    let s = s.clone();
    let f = Rc::new(f);
    Endpoint::new(async move |ctx: Ctx, req: Req| f(&s, ctx, req).await)
}
