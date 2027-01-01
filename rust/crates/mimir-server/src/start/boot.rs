// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What a console does from its settings to its first request, in order:
//! TLS, first-run setup when there is no database yet, the secret key, the
//! database, and the token its first owner needs.

use std::time::Duration;

use mimir_os::serve::{self, Server};

use super::database::{self, Opened};
use super::owner::{setup_token, Opening, TOKEN_ENV};
use super::setup::find_key;
use super::setup_server::{self, redact_or_none, Console, Outcome, Waiting};
use crate::config::{plain, Config};
use crate::config_file::File;
use crate::dburl::redact;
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
    /// Seals and opens stored secrets.
    pub secrets: SecretBox,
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
    cfg.load_file()?;
    let mut proxies = parse_proxies(&cfg)?;
    let tls = tls::load(&cfg.tls_cert, &cfg.tls_key, cfg.tls_auto, &cfg.data)?;
    let mut waiting = None;
    if cfg.database_url.is_none() {
        let Some((file, server)) = first_run(&cfg, &proxies, tls.as_ref())? else {
            return Ok(None);
        };
        waiting = take_setup(&mut cfg, &file, server);
        proxies = parse_proxies(&cfg)?;
    }
    let secrets = own_key(&cfg)?;
    open_store(&mut cfg, &secrets)?;
    let auto_updates = automatic(&cfg).map_err(|e| format!("update setting: {e}"))?;
    let opening = first_owner(&cfg)?;
    if proxies.any() {
        log::info(
            "trusting forwarded headers",
            &[("proxies", proxies.to_string().into())],
        );
    }
    let memory = memguard::Guard::new(cfg.memory_limit, "console").rules();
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

/// How long the calls under way have to finish once the server is told to
/// stop: a chat that is being answered, a file being sent. What the server
/// does beside the calls is told at the same time, and has
/// [`FINISH`](crate::background::start::FINISH) after that.
const LAST_ANSWERS: Duration = Duration::from_secs(15);

impl Ready {
    /// The server at the console's address, taken over from the setup server
    /// if one still answers there.
    pub fn listen(&mut self) -> Result<Server, String> {
        if let Some(waiting) = self.waiting.take() {
            waiting.stop();
        }
        let cfg = &self.cfg;
        let server = serve::free(&cfg.addr)
            .and_then(Server::bind)
            .map_err(|e| format!("listen tcp {}: {}", cfg.listen, plain(&e)))?;
        if cfg.metrics_token.is_empty() && !cfg.loopback_only() {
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
        let mut config = kinetio_http::Config::default();
        config.shutdown_grace = LAST_ANSWERS;
        let server = server.config(config);
        Ok(match &self.tls {
            Some(tls) => server.with_tls(tls.config.clone()),
            None => server,
        })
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

/// Takes what setup saved. When setup moved the console, the setup server
/// ends now and the console starts at the new address; otherwise it answers
/// until the console does, and is given back.
fn take_setup(cfg: &mut Config, file: &File, waiting: Waiting) -> Option<Waiting> {
    let from = cfg.listen.clone();
    cfg.take_file(file);
    if cfg.listen == from {
        return Some(waiting);
    }
    log::info(
        "setup: moving to the new listen address",
        &[("from", from.into()), ("to", cfg.listen.as_str().into())],
    );
    waiting.stop();
    None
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
