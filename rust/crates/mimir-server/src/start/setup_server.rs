// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The server a console started with no database is: the web app, and the
//! `AuthService` calls its setup screen makes. Every other call answers 503
//! until setup is done.
//!
//! Until the configuration file exists anyone who reaches the port could
//! claim the server, so every step that changes anything needs the one-time
//! setup token the server prints in its log (or `$MIMIR_SETUP_TOKEN`),
//! guesses are limited per address, and once setup is done it is closed for
//! good.

use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, SyncSender};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use kakarot::grpcx::{self, Interceptor};
use kakarot::{Code, Ctx, Endpoint, Error, Result};
use kinetio_http::grpc::Routes;
use kinetio_http::{Request, Shutdown};
use mimir_api::mimir::v1 as pb;
use mimir_os::cpus;
use mimir_os::serve::{self, Server};

use super::database;
use super::setup::{self, Failure, Key, KeySource, Owner, Plan};
use crate::accounts::service::{new_owner, AuthService};
use crate::auth::{caller, failed_precondition, rate_limited, Caller};
use crate::config_file::File;
use crate::dburl::{self, redact, scrub};
use crate::front::Front;
use crate::limiter::Limiter;
use crate::obs::{Watched, Watching};
use crate::proxies::Proxies;
use crate::settings::{Retention, DEFAULT_RETENTION};
use crate::ui::Ui;
use crate::{limits, log, secret};

/// Bounds a connection check, so a URL pointing at a host that never
/// answers doesn't hold the request.
const CHECK_TIMEOUT: Duration = Duration::from_secs(10);

/// How long one request may take. Bringing a slow database's schema up is
/// part of one.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10 * 60);

/// What the setup server needs.
#[derive(Clone)]
pub struct Console {
    /// Where to listen, as the socket takes it.
    pub addr: String,
    /// The same as people write it, such as `:8080`.
    pub listen: String,
    /// Whether `-addr` or `$MIMIR_ADDR` set it, so setup leaves it alone.
    pub listen_fixed: bool,
    pub data: String,
    pub config_path: String,
    pub web_dir: String,
    pub key: Key,
    pub proxies: Proxies,
    /// What every change needs.
    pub token: String,
    pub tls: Option<Arc<kinetio_http::tls::ServerConfig>>,
}

/// How serving setup ended.
pub enum Outcome {
    /// Setup is done, with this configuration. The [`Waiting`] server still
    /// answers, saying that the full one is on its way.
    Done(Box<File>, Waiting),
    /// The server was told to stop first.
    Stopped,
}

/// The setup server while the full one starts.
pub struct Waiting {
    stop: Shutdown,
    thread: JoinHandle<()>,
}

impl Waiting {
    /// Ends it, letting the requests in flight finish.
    pub fn stop(self) {
        self.stop.shutdown();
        // It bounds its own drain; a panic there has been logged.
        let _ = self.thread.join();
    }
}

enum Event {
    Done(Box<File>),
    Ended(std::io::Result<()>),
}

/// Shared by the cores.
struct Shared {
    console: Console,
    limiter: Limiter,
    finished: Arc<AtomicBool>,
    /// Held while setup runs: one at a time, and only one ever.
    running: Mutex<()>,
    events: SyncSender<Event>,
}

impl Shared {
    fn finished(&self) -> bool {
        self.finished.load(Ordering::Acquire)
    }
}

/// Serves setup until it is done or the server is told to stop.
pub fn serve(console: Console) -> std::result::Result<Outcome, String> {
    let listen_error = |e: std::io::Error| {
        let why = crate::config::plain(&e);
        format!("listen tcp {}: {why}", console.listen)
    };
    let mut config = kinetio_http::Config::default();
    config.request_timeout = REQUEST_TIMEOUT;
    let mut server = serve::free(&console.addr)
        .and_then(Server::bind)
        .map_err(listen_error)?
        .config(config);
    if let Some(tls) = &console.tls {
        server = server.with_tls(tls.clone());
    }
    let stop = Shutdown::new();
    let (events, heard): (_, Receiver<Event>) = std::sync::mpsc::sync_channel(4);
    let shared = Arc::new(Shared {
        console,
        limiter: Limiter::new(10, Duration::from_secs(15 * 60)),
        finished: Arc::default(),
        running: Mutex::new(()),
        events: events.clone(),
    });
    let server = server.with_shutdown(stop.clone());
    // Once setup is done, there is nothing to finish: being asked to stop
    // then ends the program at once.
    let asked = crate::stop::ends({
        let stop = stop.clone();
        move || stop.shutdown()
    });
    let thread = std::thread::Builder::new()
        .name("setup".to_owned())
        .spawn(move || {
            let result = server.serve(|_| front(&shared));
            // Nobody listens once setup is done.
            let _ = events.try_send(Event::Ended(result));
        })
        .map_err(|e| format!("setup: {e}"))?;
    let heard = heard.recv();
    // Setup may have been under way when the program was asked to stop, and
    // is finished then. The full server doesn't start all the same.
    let stopped = asked.was_asked();
    match heard {
        Ok(Event::Ended(Err(e))) => Err(e.to_string()),
        Ok(Event::Done(file)) if !stopped => Ok(Outcome::Done(file, Waiting { stop, thread })),
        Ok(Event::Done(_) | Event::Ended(Ok(()))) | Err(_) => {
            // It bounds its own drain; a panic there has been logged.
            let _ = thread.join();
            Ok(Outcome::Stopped)
        }
    }
}

/// One core's service.
fn front(shared: &Arc<Shared>) -> impl kinetio_http::Service {
    let proxies = Rc::new(
        shared
            .console
            .proxies
            .clone()
            .with_tls(shared.console.tls.is_some()),
    );
    let auth = service(shared, &proxies);
    let served: Vec<String> = auth
        .methods()
        .into_iter()
        .map(|m| format!("/mimir.v1.AuthService/{m}"))
        .collect();
    let local = Routes::new()
        .max_message_size(limits::SMALL)
        .max_message_memory(limits::LISTS)
        .add_service(auth)
        .fallback(crate::health::live_only());
    let front = Front::new(local, Ui::new(&shared.console.web_dir), proxies)
        .serving(served)
        .not_yet(shared.finished.clone());
    Watched::new(front, Watching::Requests)
}

fn service(shared: &Arc<Shared>, proxies: &Rc<Proxies>) -> grpcx::Service<AuthService> {
    let auth = grpcx::Service::<AuthService>::new(&[]);
    let proxies = proxies.clone();
    auth.intercept(Interceptor::new(
        async move |ctx: Ctx, req: &Request<'_>| Ok(ctx.with_value(Caller::of(req, &proxies))),
    ));
    auth.unary("GetSetupState", endpoint(shared, get_setup_state));
    auth.unary("WhoAmI", endpoint(shared, who_am_i));
    auth.unary("CheckDatabase", endpoint(shared, check_database));
    auth.unary("Setup", endpoint(shared, run_setup));
    auth
}

fn endpoint<Req: 'static, Resp: 'static, F>(shared: &Arc<Shared>, f: F) -> Endpoint<Req, Resp>
where
    F: AsyncFn(Arc<Shared>, Ctx, Req) -> Result<Resp> + 'static,
{
    let shared = shared.clone();
    let f = Rc::new(f);
    Endpoint::new(move |ctx, req| {
        let (shared, f) = (shared.clone(), f.clone());
        async move { f(shared, ctx, req).await }
    })
}

fn invalid(why: impl Into<String>) -> Error {
    Error::new(Code::INVALID, why.into())
}

fn failed(why: impl Into<String>) -> Error {
    Error::new(failed_precondition(), why.into())
}

async fn get_setup_state(
    s: Arc<Shared>,
    _ctx: Ctx,
    _req: pb::GetSetupStateRequest,
) -> Result<pb::GetSetupStateResponse> {
    if s.finished() {
        return Ok(pb::GetSetupStateResponse::default());
    }
    let source = match s.console.key.source {
        KeySource::None => pb::SecretKeySource::None,
        KeySource::Environment => pb::SecretKeySource::Environment,
        KeySource::File => pb::SecretKeySource::File,
    };
    Ok(pb::GetSetupStateResponse {
        needs_setup: true,
        needs_config: true,
        secret_key: source,
        retention: Some(crate::settings::service::retention_proto(DEFAULT_RETENTION)),
        listen_address: s.console.listen.clone(),
        listen_fixed: s.console.listen_fixed,
        trusted_proxies: s.console.proxies.to_string(),
    })
}

/// Says nobody is signed in, which sends the web app to the setup screen;
/// once setup is done it says the full server is on its way.
async fn who_am_i(
    s: Arc<Shared>,
    _ctx: Ctx,
    _req: pb::WhoAmIRequest,
) -> Result<pb::WhoAmIResponse> {
    if s.finished() {
        return Err(Error::new(
            Code::UNAVAILABLE,
            "The server is starting. Try again in a moment.",
        ));
    }
    Err(Error::new(
        Code::UNAUTHORIZED,
        "This server isn't set up yet.",
    ))
}

/// Checks the setup token, counting wrong ones against the caller's
/// address.
fn guard(s: &Shared, ctx: &Ctx, token: &str) -> Result<()> {
    if s.finished() {
        return Err(failed("This server is already set up. Sign in instead."));
    }
    let key = format!("ip:{}", caller(ctx).ip);
    let now = Instant::now();
    let wait = s.limiter.wait(&[&key], now);
    if !wait.is_zero() {
        return Err(Error::new(
            rate_limited(),
            format!(
                "Too many attempts. Try again in {} minutes.",
                wait.as_secs() / 60 + 1
            ),
        ));
    }
    if !super::owner::same_token(token, &s.console.token) {
        s.limiter.fail(&[&key], now);
        return Err(Error::new(
            Code::FORBIDDEN,
            "That setup token isn't right. The server prints it in its log when it starts without a configuration.",
        ));
    }
    Ok(())
}

/// What a check of `url` finds, within [`CHECK_TIMEOUT`].
async fn check(url: String) -> std::result::Result<database::Found, String> {
    let raw = url.clone();
    let checked = cpus::aside(move || database::check(&raw));
    match kinetio::time::timeout(CHECK_TIMEOUT, checked).await {
        Ok(found) => found.map_err(|e| scrub(&e, &url)),
        Err(_) => Err(format!(
            "store: connect to {}: context deadline exceeded",
            redact(&url)
        )),
    }
}

async fn check_database(
    s: Arc<Shared>,
    ctx: Ctx,
    req: pb::CheckDatabaseRequest,
) -> Result<pb::CheckDatabaseResponse> {
    guard(&s, &ctx, &req.setup_token)?;
    let url = req.database_url.trim();
    dburl::check(url, "database URL").map_err(invalid)?;
    let found = check(url.to_owned())
        .await
        .map_err(|e| failed(format!("Couldn't connect: {e}")))?;
    Ok(pb::CheckDatabaseResponse {
        version: found.version,
        has_accounts: found.has_accounts,
    })
}

async fn run_setup(s: Arc<Shared>, ctx: Ctx, req: pb::SetupRequest) -> Result<pb::SetupResponse> {
    guard(&s, &ctx, &req.setup_token)?;
    let mut plan = read(&s.console, &req)?;
    // The owner is needed only for a database without accounts; check
    // their details before anything is written.
    let found = check(plan.database_url.clone())
        .await
        .map_err(|e| failed(format!("Couldn't connect to the database: {e}")))?;
    if !found.has_accounts {
        let (password_hash, email, name) = new_owner(&req.email, &req.name, req.password).await?;
        plan.owner = Some(Owner {
            email,
            name,
            password_hash,
        });
    }
    cpus::aside(move || finish(&s, &plan)).await
}

/// The plan a request asks for, checked, but for the owner.
fn read(console: &Console, req: &pb::SetupRequest) -> Result<Plan> {
    let mut plan = Plan {
        data: console.data.clone(),
        config_path: console.config_path.clone(),
        database_url: req.database_url.trim().to_owned(),
        log_database_url: req.log_database_url.trim().to_owned(),
        key: console.key.clone(),
        new_key: None,
        retention: None,
        listen: String::new(),
        trusted_proxies: String::new(),
        owner: None,
    };
    if plan.log_database_url == plan.database_url {
        plan.log_database_url.clear();
    }
    dburl::check(&plan.database_url, "database URL").map_err(invalid)?;
    if !plan.log_database_url.is_empty() {
        dburl::check(&plan.log_database_url, "log database URL").map_err(invalid)?;
    }
    let key = req.secret_key.trim();
    if !key.is_empty() && console.key.source == KeySource::None {
        plan.new_key = Some(secret::parse_key(key).ok_or_else(|| {
            invalid("The secret key must be 32 bytes written as base64 or hex, such as the output of `openssl rand -base64 32`.")
        })?);
    }
    if let Some(r) = &req.retention {
        let days = Retention::check(i64::from(r.audit_days), i64::from(r.delivery_days));
        plan.retention = Some(days.map_err(invalid)?);
    }
    let listen = req.listen_address.trim();
    if !listen.is_empty() && !console.listen_fixed && listen != console.listen {
        setup::check_listen(listen).map_err(invalid)?;
        listen.clone_into(&mut plan.listen);
    }
    let proxies = req.trusted_proxies.trim();
    if !proxies.is_empty() {
        Proxies::parse(proxies).map_err(|e| invalid(format!("Proxy addresses: {e}")))?;
        proxies.clone_into(&mut plan.trusted_proxies);
    }
    Ok(plan)
}

/// Applies the plan and tells the server to start for real.
fn finish(s: &Shared, plan: &Plan) -> Result<pb::SetupResponse> {
    let _running = s.running.lock().unwrap_or_else(PoisonError::into_inner);
    if s.finished() {
        return Err(failed("This server is already set up. Sign in instead."));
    }
    let done = setup::apply(plan).map_err(|e| refused(plan, &e))?;
    s.finished.store(true, Ordering::Release);
    log::info(
        "setup: done",
        &[
            ("config", plan.config_path.as_str().into()),
            ("database", redact(&plan.database_url).into()),
            (
                "log_database",
                redact_or_none(&plan.log_database_url).into(),
            ),
            ("key_generated", done.key_generated.into()),
            ("key_saved", done.key_saved.into()),
            ("owner_created", done.owner_created.into()),
            ("migration_steps", done.migration_steps.into()),
        ],
    );
    if done.key_saved {
        log::warn(
            "secret key: saved; back it up with the database, which cannot be read without it",
            &[("path", plan.key.file.as_str().into())],
        );
    }
    // There is room: only one setup ever finishes.
    let _ = s.events.try_send(Event::Done(Box::new(done.config)));
    Ok(pb::SetupResponse {
        sign_in_next: true,
        user: None,
    })
}

/// Why setup didn't happen, fit to show and without passwords.
fn refused(plan: &Plan, e: &Failure) -> Error {
    let msg = scrub(
        &scrub(&e.to_string(), &plan.database_url),
        &plan.log_database_url,
    );
    log::error("setup failed", &[("error", msg.as_str().into())]);
    match e {
        Failure::WrongKey(_) => failed(
            "That database has secrets sealed with another key. Give the key it was set up with.",
        ),
        Failure::Exists(_) => {
            failed("A configuration file appeared while setting up. Restart the server.")
        }
        Failure::Other(_) => failed(format!("Setup failed: {msg}")),
    }
}

/// A database's address for the log, or nothing.
pub fn redact_or_none(url: &str) -> String {
    if url.is_empty() {
        String::new()
    } else {
        redact(url)
    }
}
