// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Workers: machines that connect to this server and run models, teach
//! them and read databases for it. internal/api's workers.go, placement.go
//! and gpu.go, over the pool of links in `mimir-cluster`.
//!
//! - [`service`] answers `WorkerService` and `SetModelWorker`;
//! - [`link`] takes the workers' own streams;
//! - [`gpu`] is the GPU rented while training waits;
//! - [`program`] hands this server's program to a rented machine;
//! - [`warm`] sends models to the workers that answer with them;
//! - [`remote`] reads databases only a worker reaches;
//! - [`room`] is the memory that what is sent to them may take;
//! - [`role`] and [`reads`] are the other end: this program as a worker.
//!
//! The links and the rented machines are kept in memory, so one process
//! has to have them all: the console.

pub mod builtin;
pub mod digits;
pub mod fetch;
pub mod gpu;
pub mod link;
pub mod program;
pub mod reads;
pub mod remote;
pub mod role;
mod room;
pub mod service;
pub mod starting;
pub mod store;
pub mod tasks;
pub mod warm;

use std::fmt;
use std::net::{IpAddr, SocketAddr};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use base64::engine::general_purpose::STANDARD_NO_PAD;
use base64::Engine;
use kakarot::Result;
use kinetio_http::Request;
use mimir_cluster::gpu::Fleet;
use mimir_cluster::{Bell, Pool};
use mimir_store as tables;
use sha2::{Digest, Sha256};
use stormbreaker::driver::postgres::AsyncPgDb;

use crate::accounts::service::Recorder;
use crate::auth::{self, internal};
use crate::db::Database;
use crate::memguard::Guard;
use crate::proxies::Proxies;
use crate::secret::SecretBox;

pub use link::WorkerCalls;
pub use service::{paths, WorkerService};
pub use warm::LIMIT as WARM_LIMIT;

/// What starts every worker token.
pub const PREFIX: &str = "mimirw_";

// A worker answers with an error in place of a message this server wouldn't
// take, which would end its link: both have to mean the same size.
const _: () = assert!(mimir_cluster::worker::MAX_REPLY_BYTES == crate::limits::LARGE);

/// What the flags say about workers.
#[derive(Debug, Clone)]
pub struct Options {
    /// Whether this server answers with models itself (the standalone
    /// role), rather than leave them all to workers.
    pub local: bool,
    /// Whether it teaches them itself too, until the training setting says
    /// otherwise: `-train-here`.
    pub train_here: bool,
    /// Whether workers on other machines may connect without encryption:
    /// `-allow-plain-workers`.
    pub allow_plain: bool,
    /// How long a worker may stay silent: `-worker-idle-timeout`.
    pub idle: Duration,
    /// The fingerprint of the server's own TLS key, which join tokens
    /// carry for workers to check it by; "" without one.
    pub pin: String,
    /// Whether this server serves TLS itself, so that every link is
    /// encrypted up to here.
    pub tls: bool,
    /// The memory that runs and models on their way to workers keep within,
    /// with everything else this process does.
    pub memory: Guard,
}

impl Default for Options {
    fn default() -> Options {
        Options {
            local: true,
            train_here: true,
            allow_plain: false,
            idle: mimir_cluster::DEFAULT_IDLE,
            pin: String::new(),
            tls: false,
            memory: Guard::off(),
        }
    }
}

/// What the rest of the server does when workers come, go or change.
/// Called from any core, and must not wait.
pub trait Around: Send + Sync {
    /// Runs that wait may have something to teach them now.
    fn training(&self) {}
    /// A model may be answered for elsewhere now: a copy of it loaded here
    /// is no use any more.
    fn forget(&self, _model_id: &str) {}
    /// A model that this process answers with appeared or changed: it can
    /// be loaded before its next question.
    fn load(&self, _model: &tables::MlModel) {}
}

/// A server where nothing else is interested.
struct Nothing;

impl Around for Nothing {}

/// What every core shares about workers. Clones are the same.
#[derive(Clone)]
pub struct Shared(Arc<Inner>);

struct Inner {
    options: Options,
    pool: Pool,
    fleet: Fleet,
    /// Whether the fleet has its stored config.
    loaded: AtomicBool,
    /// Changes to the rented GPU's setting take turns.
    turn: Turn,
    around: Arc<dyn Around>,
}

impl fmt::Debug for Shared {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Shared")
            .field("options", &self.0.options)
            .field("fleet", &self.0.fleet)
            .finish_non_exhaustive()
    }
}

impl Shared {
    /// Workers for a server where nothing else is interested in them.
    pub fn new(options: Options) -> Shared {
        Shared::with(options, Arc::new(Nothing))
    }

    /// Workers, and who hears about them.
    pub fn with(options: Options, around: Arc<dyn Around>) -> Shared {
        let links = mimir_cluster::Options {
            idle: options.idle,
            ..mimir_cluster::Options::default()
        };
        let pool = match options.memory.limit() {
            0 => Pool::new(links),
            _ => Pool::within(links, Arc::new(room::Budget(options.memory.clone()))),
        };
        Shared(Arc::new(Inner {
            pool,
            fleet: Fleet::new(gpu::options()),
            loaded: AtomicBool::new(false),
            turn: Turn::default(),
            options,
            around,
        }))
    }

    /// The connected workers: ask it to predict, train or read.
    pub fn pool(&self) -> &Pool {
        &self.0.pool
    }

    /// The machines rented while training waits.
    pub fn fleet(&self) -> &Fleet {
        &self.0.fleet
    }

    pub fn options(&self) -> &Options {
        &self.0.options
    }

    /// Tells whoever trains, here or on a rented machine, that a run may
    /// wait or have somewhere to go now.
    pub fn kick(&self) {
        self.0.around.training();
        self.0.fleet.kick();
    }

    /// Whether the fleet was given its stored config.
    fn is_loaded(&self) -> bool {
        self.0.loaded.load(Ordering::Acquire)
    }

    fn set_loaded(&self) {
        self.0.loaded.store(true, Ordering::Release);
    }

    /// Ends every link, for a server shutting down. Workers come back once
    /// it is up again.
    pub fn close(&self) {
        self.0.pool.close();
    }
}

/// Lets one call at a time through, whichever core it runs on.
#[derive(Default)]
pub(crate) struct Turn {
    taken: AtomicBool,
    free: Bell,
}

/// Someone's turn, until it is dropped.
pub(crate) struct Mine<'a>(&'a Turn);

impl Turn {
    /// Waits for a turn. Whoever has one gives it up when its call ends,
    /// and every wait in it is bounded.
    pub(crate) async fn take(&self) -> Mine<'_> {
        loop {
            let heard = self.free.rings();
            if !self.taken.swap(true, Ordering::AcqRel) {
                return Mine(self);
            }
            self.free.after(heard).await;
        }
    }
}

impl Drop for Mine<'_> {
    fn drop(&mut self) {
        self.0.taken.store(false, Ordering::Release);
        self.0.free.ring();
    }
}

/// One core's part of it: what the worker calls read from.
#[derive(Clone)]
pub struct Workers {
    shared: Shared,
    db: Database,
    /// The audit log's database.
    log: Database,
    record: Recorder,
    secrets: Option<SecretBox>,
    proxies: Rc<Proxies>,
    /// The data folder, where the models are.
    data: Rc<str>,
}

impl Workers {
    pub fn new(
        shared: Shared,
        db: Database,
        log: Database,
        record: Recorder,
        secrets: Option<SecretBox>,
        proxies: Rc<Proxies>,
        data: &str,
    ) -> Workers {
        Workers {
            shared,
            db,
            log,
            record,
            secrets,
            proxies,
            data: Rc::from(data),
        }
    }

    pub fn shared(&self) -> &Shared {
        &self.shared
    }

    fn pool(&self) -> &Pool {
        self.shared.pool()
    }

    async fn db(&self) -> Result<AsyncPgDb> {
        self.db.get().await.map_err(|e| internal("database", e))
    }

    /// What a person copies to a worker: the secret, then the fingerprint
    /// of this server's key when there is one to check.
    fn join_token(&self, secret: &str) -> String {
        let pin = &self.shared.options().pin;
        if pin.is_empty() {
            return secret.to_owned();
        }
        format!("{secret}.{pin}")
    }
}

/// The secret of the worker token a request shows. A pasted join token
/// still carries the server's fingerprint; only the part before it counts.
fn shown_token<'a>(req: &Request<'a>) -> Option<&'a str> {
    let token = req.header("authorization")?.strip_prefix("Bearer ")?;
    let secret = token.split_once('.').map_or(token, |(secret, _)| secret);
    secret.starts_with(PREFIX).then_some(secret)
}

/// A short, stable name for a key: the start of its SHA-256.
pub fn fingerprint(key: &[u8]) -> String {
    let sum = STANDARD_NO_PAD.encode(Sha256::digest(key));
    format!("SHA256:{}", sum.get(..16).unwrap_or(&sum))
}

/// An address without its port, as people read it; anything else as it is.
fn host_of(addr: &str) -> String {
    match addr.parse::<SocketAddr>() {
        Ok(a) => a.ip().to_string(),
        Err(_) => addr.to_owned(),
    }
}

/// The address a request came from: an IPv4 one on an IPv6 socket as plain
/// IPv4.
fn address(peer: Option<SocketAddr>) -> String {
    let Some(peer) = peer else {
        return String::new();
    };
    let ip = match peer.ip() {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or(IpAddr::V6(v6), IpAddr::V4),
        ip => ip,
    };
    SocketAddr::new(ip, peer.port()).to_string()
}

/// How a worker's link is protected; `tls` says that this server serves
/// TLS itself. A link a trusted proxy passed on over plain HTTP is plain
/// even when that proxy runs on this machine: the worker is wherever the
/// proxy heard from.
fn link_security(req: &Request<'_>, proxies: &Proxies, tls: bool) -> &'static str {
    if tls {
        return "tls";
    }
    if auth::https(req, proxies) {
        return "proxy";
    }
    let Some(ip) = req.peer().map(|p| p.ip()) else {
        return "plain";
    };
    let says = |name| req.header(name).is_some_and(|v| !v.is_empty());
    if proxies.trusts(ip) && (says("x-forwarded-for") || says("x-forwarded-proto")) {
        return "plain";
    }
    let local = match ip {
        IpAddr::V6(v6) => v6
            .to_ipv4_mapped()
            .map_or(v6.is_loopback(), |v4| v4.is_loopback()),
        IpAddr::V4(v4) => v4.is_loopback(),
    };
    if local {
        "local"
    } else {
        "plain"
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::sync::Mutex;

    use super::*;

    #[test]
    fn keys_and_addresses() {
        // Fingerprint([]byte("key")) in Go.
        assert_eq!(fingerprint(b"key"), "SHA256:LHDhK3oGRvkiefQn");
        assert_eq!(host_of("[::1]:80"), "::1");
        assert_eq!(host_of("10.0.0.1:9"), "10.0.0.1");
        assert_eq!(host_of("test"), "test");
        assert_eq!(host_of(""), "");
        let mapped = "[::ffff:10.0.0.7]:41".parse().ok();
        assert_eq!(address(mapped), "10.0.0.7:41");
        assert_eq!(address("[::1]:7".parse().ok()), "[::1]:7");
        assert_eq!(address(None), "");
    }

    #[test]
    fn one_turn_at_a_time_across_cores() {
        let turn = Arc::new(Turn::default());
        let inside = Arc::new(Mutex::new((0u32, 0u32)));
        let threads: Vec<_> = (0..4)
            .map(|_| {
                let (turn, inside) = (turn.clone(), inside.clone());
                std::thread::spawn(move || {
                    kinetio::block_on(async {
                        for _ in 0..200 {
                            let _mine = turn.take().await;
                            {
                                let mut n = inside.lock().unwrap();
                                n.0 += 1;
                                assert_eq!(n.0, 1);
                            }
                            kinetio::yield_now().await;
                            let mut n = inside.lock().unwrap();
                            n.0 -= 1;
                            n.1 += 1;
                        }
                    });
                })
            })
            .collect();
        for t in threads {
            t.join().unwrap();
        }
        assert_eq!(*inside.lock().unwrap(), (0, 800));
    }
}
