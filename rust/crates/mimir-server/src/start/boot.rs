// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What a console does from its settings to its first request, in the order
//! of cmd/mimir-server/main.go's `run`: TLS, first-run setup when there is
//! no database yet, the secret key, the database, and the token its first
//! owner needs. In front of the Go server (`--upstream`) all of that is the
//! Go server's, and this one only reads what it needs.

use kinetio_http::Server;
use stormbreaker::driver::postgres::PgDb;

use super::database::{self, Opened, SCHEMA};
use super::owner::{setup_token, Opening, TOKEN_ENV};
use super::setup::find_key;
use super::setup_server::{self, redact_or_none, Console, Outcome, Waiting};
use crate::config::{plain, Config};
use crate::config_file::File;
use crate::dburl::{redact, Target};
use crate::log;
use crate::memguard;
use crate::proxies::Proxies;
use crate::secret::{self, SecretBox};
use crate::settings::updates;
use crate::tls::{self, Tls};

/// What the console serves with, once everything before it is done.
pub struct Ready {
    pub cfg: Config,
    /// The proxies believed, which know whether TLS is served here.
    pub proxies: Proxies,
    /// `None` only in front of a Go server that hasn't made its key yet.
    pub secrets: Option<SecretBox>,
    pub tls: Option<Tls>,
    /// Lets the first owner in while there are no accounts.
    pub opening: Opening,
    /// The memory this process keeps itself within.
    pub memory: memguard::Guard,
    /// Whether new versions are installed as they come out.
    pub auto_updates: bool,
    waiting: Option<Waiting>,
}

/// Gets the console ready to serve. `None` when it was told to stop while
/// it waited for its setup.
pub fn console(mut cfg: Config) -> Result<Option<Ready>, String> {
    if cfg.alone() {
        cfg.load_file()?;
    }
    let mut proxies = parse_proxies(&cfg)?;
    let tls = tls::load(&cfg.tls_cert, &cfg.tls_key, cfg.tls_auto, &cfg.data)?;
    let mut waiting = None;
    if cfg.alone() && cfg.database_url.is_none() {
        let Some((file, server)) = first_run(&cfg, &proxies, tls.as_ref())? else {
            return Ok(None);
        };
        waiting = match take_setup(&mut cfg, &file, server) {
            Next::Go(waiting) => waiting,
            Next::Stop => return Ok(None),
        };
        proxies = parse_proxies(&cfg)?;
    }
    let mut auto_updates = false;
    let opening;
    let secrets = if cfg.alone() {
        let secrets = own_key(&cfg)?;
        open_store(&mut cfg, &secrets)?;
        auto_updates = automatic(&cfg).map_err(|e| format!("update setting: {e}"))?;
        opening = first_owner(&cfg)?;
        Some(secrets)
    } else {
        opening = Opening::default();
        check_upstream_store(&cfg);
        go_servers_key(&cfg)?
    };
    if proxies.any() {
        log::info(
            "trusting forwarded headers",
            &[("proxies", proxies.to_string().into())],
        );
    }
    let memory = memguard::Guard::new(cfg.memory_limit, "console");
    Ok(Some(Ready {
        proxies: proxies.with_tls(tls.is_some()),
        cfg,
        secrets,
        tls,
        opening,
        memory,
        auto_updates,
        waiting,
    }))
}

impl Ready {
    /// The socket the console serves on, taken over from the setup server
    /// if one still answers there. `None` when the server was told to stop
    /// meanwhile.
    pub fn listen(&mut self) -> Result<Option<Server>, String> {
        let cfg = &self.cfg;
        let server = Server::bind(cfg.addr.as_str())
            .map_err(|e| format!("listen tcp {}: {}", cfg.listen, plain(&e)))?;
        if self.waiting.take().is_some_and(Waiting::stop) {
            return Ok(None);
        }
        if cfg.metrics_token.is_empty() && cfg.alone() && !cfg.loopback_only() {
            log::warn(
                "/metrics is open to anyone who can reach this address; set -metrics-token ($MIMIR_METRICS_TOKEN) to require a token",
                &[("addr", cfg.listen.as_str().into())],
            );
        }
        log::info(
            "listening",
            &[
                ("addr", cfg.listen.as_str().into()),
                ("data", cfg.data.as_str().into()),
                ("role", cfg.role.as_str().into()),
                ("tls", self.tls.is_some().into()),
                ("version", crate::VERSION.into()),
            ],
        );
        Ok(Some(match &self.tls {
            Some(tls) => server.with_tls(tls.config.clone()),
            None => server,
        }))
    }
}

fn parse_proxies(cfg: &Config) -> Result<Proxies, String> {
    Proxies::parse(&cfg.trusted_proxies).map_err(|e| format!("-trusted-proxies: {e}"))
}

/// Serves first-run setup until it is done, and gives the configuration it
/// wrote and the server still waiting. `None` when it was stopped first.
fn first_run(
    cfg: &Config,
    proxies: &Proxies,
    tls: Option<&Tls>,
) -> Result<Option<(File, Waiting)>, String> {
    let key = find_key(
        std::env::var(secret::ENV).ok().as_deref(),
        cfg.secret_key_file.as_deref(),
        &cfg.data,
    )?;
    let (token, preset) = setup_token(std::env::var(TOKEN_ENV).ok().as_deref())?;
    let config_path = cfg.config_path();
    if preset {
        log::info(
            "no configuration yet: open the console to set it up, with the token in $MIMIR_SETUP_TOKEN, or run `mimir-server setup`",
            &[("config", config_path.as_str().into())],
        );
    } else {
        log::info(
            "no configuration yet: open the console to set it up, with this one-time setup token, or run `mimir-server setup`",
            &[
                ("config", config_path.as_str().into()),
                ("setup_token", token.as_str().into()),
            ],
        );
    }
    let outcome = setup_server::serve(Console {
        addr: cfg.addr.clone(),
        listen: cfg.listen.clone(),
        listen_fixed: cfg.addr_fixed,
        data: cfg.data.clone(),
        config_path,
        web_dir: cfg.web_dir.clone(),
        key,
        proxies: proxies.clone(),
        token,
        tls: tls.map(|t| t.config.clone()),
    })?;
    Ok(match outcome {
        Outcome::Done(file, waiting) => Some((*file, waiting)),
        Outcome::Stopped => None,
    })
}

/// What follows first-run setup.
enum Next {
    /// The console, whose place the setup server keeps until then.
    Go(Option<Waiting>),
    /// Nothing: the server was told to stop.
    Stop,
}

/// Takes what setup saved. When setup moved the console, the setup server
/// ends now and the console starts at the new address; otherwise it answers
/// until the console does.
fn take_setup(cfg: &mut Config, file: &File, waiting: Waiting) -> Next {
    let from = cfg.listen.clone();
    cfg.take_file(file);
    if cfg.listen == from {
        return Next::Go(Some(waiting));
    }
    log::info(
        "setup: moving to the new listen address",
        &[("from", from.into()), ("to", cfg.listen.as_str().into())],
    );
    if waiting.stop() {
        return Next::Stop;
    }
    Next::Go(None)
}

/// The key stored secrets are sealed with, made when there is none.
fn own_key(cfg: &Config) -> Result<SecretBox, String> {
    let (key, source) = secret::load_or_make(
        std::env::var(secret::ENV).ok().as_deref(),
        cfg.secret_key_file.as_deref(),
        &cfg.data,
    )?;
    if source.generated {
        log::warn(
            "secret key: made a new key for encrypting stored secrets; back it up with the database, which cannot be read without it",
            &[("path", source.place.into())],
        );
    } else {
        log::info("secret key: loaded", &[("from", source.place.into())]);
    }
    Ok(SecretBox::new(&key))
}

/// Opens the databases' addresses, sealed in the configuration file, and
/// the store behind them.
fn open_store(cfg: &mut Config, secrets: &SecretBox) -> Result<(), String> {
    let file = File {
        database_url: cfg.database_url.take().unwrap_or_default(),
        log_database_url: cfg.log_database_url.take().unwrap_or_default(),
        ..File::default()
    }
    .open(Some(secrets))?;
    let opened = database::open(&database::Plan {
        database_url: &file.database_url,
        log_database_url: &file.log_database_url,
        data: &cfg.data,
        secrets,
        schema: SCHEMA,
    })
    .map_err(|e| e.to_string())?;
    let log_url = if file.log_database_url == file.database_url {
        ""
    } else {
        &file.log_database_url
    };
    tell(&opened, &file.database_url, log_url);
    cfg.log_database_url = (!log_url.is_empty()).then(|| log_url.to_owned());
    cfg.database_url = Some(file.database_url);
    Ok(())
}

fn tell(opened: &Opened, url: &str, log_url: &str) {
    if !opened.differs.is_empty() {
        warn_schema(&opened.differs);
    }
    log::info(
        "database ready",
        &[
            ("database", redact(url).into()),
            ("log_database", redact_or_none(log_url).into()),
            ("migration_steps", opened.steps.into()),
            ("secrets_encrypted", opened.sealed.into()),
        ],
    );
}

fn warn_schema(sql: &str) {
    log::warn(
        "the database schema differs from this server's; start the Go server once to bring it up to date",
        &[("it_would_take", sql.into())],
    );
}

/// Whether automatic updates are on.
fn automatic(cfg: &Config) -> Result<bool, String> {
    let url = cfg.database_url.as_deref().unwrap_or_default();
    updates::read(&database::setting(url, updates::KEY_UPDATES)?)
}

/// Opens setup to whoever knows its token, when there are no accounts.
fn first_owner(cfg: &Config) -> Result<Opening, String> {
    let url = cfg.database_url.as_deref().unwrap_or_default();
    if database::count_users(url)? > 0 {
        return Ok(Opening::default());
    }
    let (token, preset) = setup_token(std::env::var(TOKEN_ENV).ok().as_deref())?;
    if preset {
        log::info(
            "no accounts yet: open the console and set it up with the token in $MIMIR_SETUP_TOKEN",
            &[],
        );
    } else {
        log::info(
            "no accounts yet: open the console and set it up with this one-time setup token",
            &[("setup_token", token.as_str().into())],
        );
    }
    Ok(Opening::new(token))
}

/// The Go server's key, which only it makes.
fn go_servers_key(cfg: &Config) -> Result<Option<SecretBox>, String> {
    let key = secret::load(
        std::env::var(secret::ENV).ok().as_deref(),
        cfg.secret_key_file.as_deref(),
        &cfg.data,
    )?;
    if key.is_none() {
        log::warn(
            "no secret key yet: two-step verification answers an error until the Go server has made it",
            &[("data", cfg.data.as_str().into())],
        );
    }
    Ok(key.map(|k| SecretBox::new(&k)))
}

/// Says whether the Go server's schema is the one the models expect. It
/// owns the schema, so a difference is reported, not fixed, and a database
/// that doesn't answer yet doesn't stop this server.
fn check_upstream_store(cfg: &Config) {
    let Some(url) = &cfg.database_url else {
        log::warn(
            "no database yet: /readyz answers 503 until --database-url or $MIMIR_DATABASE_URL is set",
            &[],
        );
        return;
    };
    let plan = Target::parse(url).and_then(|target| {
        PgDb::connect(&target.url)
            .and_then(|db| {
                let plan = mimir_store::schema_plan(&db);
                db.close();
                plan
            })
            .map_err(|e| e.to_string())
    });
    match plan {
        Ok(plan) if plan.is_empty() => log::info("database schema matches", &[]),
        Ok(plan) => warn_schema(&plan.sql()),
        Err(e) => log::error(
            "could not check the database schema",
            &[("error", e.into())],
        ),
    }
}
