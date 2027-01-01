// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Link: the stream a worker holds open. It signs in with the worker's
//! token rather than a person's credentials, so it does its own checking
//! instead of going through the guard the other calls stand behind.

use crate::log;
use std::rc::Rc;
use std::time::Duration;

use kakarot::grpcx::{self, Named};
use kakarot::{Code, Error};
use kinetio::future::select;
use kinetio::time::{sleep, timeout};
use kinetio_http::grpc::{Call, GrpcService, Status};
use kinetio_http::stream::{BodyReader, ResponseWriter};
use kinetio_http::{ws, HeaderList, Request, StatusCode};
use mimir_api::mimir::v1 as pb;
use mimir_cluster::socket::{close_for, SocketIn, SocketOut, PATH, PROTOCOL};
use mimir_cluster::{Hooks, Join, Sample};
use mimir_store as tables;

use super::{
    address, fingerprint, host_of, link_security, shown_token, store, WorkerService, Workers,
};
use crate::auth::{hash_token, internal};

/// How often a linked worker is noted as seen.
const SEEN_EVERY: Duration = Duration::from_secs(60);

/// How long keeping one minute's stats may take.
const KEEP_LIMIT: Duration = Duration::from_secs(5);

/// How often a link over a WebSocket is pinged, so that a proxy doesn't
/// take it for idle: Cloudflare gives up on an origin that has said
/// nothing for 100 seconds.
const PING_EVERY: Duration = Duration::from_secs(20);

/// The most a worker's message over a WebSocket may hold: what the gRPC
/// link reads.
const MAX_SOCKET_MESSAGE: usize = crate::limits::LARGE;

/// Whether `req` asks for the link as a WebSocket.
pub(super) fn is_link_socket(req: &Request<'_>) -> bool {
    req.path() == PATH
        && req.method() == kinetio_http::Method::Get
        && req
            .header("upgrade")
            .is_some_and(|u| u.trim().eq_ignore_ascii_case("websocket"))
}

/// The worker calls: Link, and those people make.
#[derive(Clone)]
pub struct WorkerCalls {
    calls: grpcx::Service<WorkerService>,
    workers: Rc<Workers>,
}

impl WorkerCalls {
    pub(super) fn new(calls: grpcx::Service<WorkerService>, workers: Rc<Workers>) -> WorkerCalls {
        WorkerCalls { calls, workers }
    }

    /// The names of the methods people call.
    pub fn methods(&self) -> Vec<String> {
        self.calls.methods()
    }
}

impl GrpcService for WorkerCalls {
    const NAME: &'static str = WorkerService::NAME;

    async fn call(&self, method: &str, call: Call<'_>) -> Result<(), Status> {
        if method == "Link" {
            // Boxed: it is large, and every other call would make room for it.
            Box::pin(self.workers.link(call)).await
        } else {
            self.calls.call(method, call).await
        }
    }
}

impl Workers {
    /// Serves one worker's link until it ends.
    async fn link(&self, call: Call<'_>) -> Result<(), Status> {
        let (visit, join) = self
            .admit(call.request())
            .await
            .map_err(|e| grpcx::status(&e))?;
        let id = join.worker.id.clone();
        let serving =
            call.bidi(async |requests, sink| self.pool().serve(requests, sink, join, &visit).await);
        let ended = match select(serving, self.keep_seen(&id)).await {
            kinetio::future::Either::Left(ended) => ended,
            kinetio::future::Either::Right(never) => match never {},
        };
        if let Ok(db) = self.db().await {
            store::touch(&db, &id).await;
        }
        ended
    }

    /// Serves one worker's link that came as a WebSocket, for a way to the
    /// console that doesn't pass HTTP/2, until it ends.
    pub(super) async fn link_socket(
        &self,
        req: Request<'_>,
        body: BodyReader,
        response: ResponseWriter,
    ) {
        let (visit, join) = match self.admit(req).await {
            Ok(admitted) => admitted,
            Err(e) => return refuse_socket(response, &grpcx::status(&e)).await,
        };
        let Some(socket) = ws::accept_with_protocols(&req, body, response, &[PROTOCOL]) else {
            return;
        };
        let socket = Rc::new(socket.into_shared());
        socket.set_max_message(MAX_SOCKET_MESSAGE);
        let id = join.worker.id.clone();
        let serving = self.pool().serve(
            SocketIn::new(socket.clone()),
            SocketOut::new(socket.clone()),
            join,
            &visit,
        );
        let pinging = async {
            loop {
                sleep(PING_EVERY).await;
                if socket.ping(b"").await.is_err() {
                    // The link notices on its own.
                    std::future::pending::<()>().await;
                }
            }
        };
        let ended = match select(Box::pin(serving), select(self.keep_seen(&id), pinging)).await {
            kinetio::future::Either::Left(ended) => ended,
            kinetio::future::Either::Right(_) => Ok(()),
        };
        let (code, reason) = close_for(&ended);
        socket.close(code, &reason).await;
        if let Ok(db) = self.db().await {
            store::touch(&db, &id).await;
        }
    }

    /// Checks a link's token and how it is protected.
    async fn admit(&self, req: Request<'_>) -> Result<(Visit, Join), Error> {
        let refused = |msg: &str| Error::new(Code::UNAUTHORIZED, msg.to_owned());
        let secret = shown_token(&req).ok_or_else(|| {
            refused("Connect with a worker token: Authorization: Bearer mimirw_...")
        })?;
        let token_hash = hash_token(secret);
        let db = self.db().await?;
        let w = store::by_token(&db, &token_hash)
            .await?
            .ok_or_else(|| refused("That worker token isn't valid. It may have been deleted."))?;
        let addr = address(req.peer());
        let options = self.shared().options();
        let security = link_security(&req, &self.proxies, options.tls);
        if security == "plain" && !options.allow_plain {
            let what = format!(
                "tried to connect without encryption from {}",
                host_of(&addr)
            );
            self.about(&w, "worker.refused", &what).await;
            return Err(Error::new(Code::FORBIDDEN, "Workers must connect over https. Serve the console with TLS, or put it behind an https proxy."));
        }
        let join = Join {
            worker: mimir_cluster::Worker {
                id: w.id.clone(),
                name: w.name,
                tasks: w.tasks,
                read_data: w.read_data,
            },
            addr: addr.clone(),
            security: security.to_owned(),
            // A request doesn't say which version its connection speaks.
            tls_version: String::new(),
        };
        let visit = Visit {
            workers: self.clone(),
            worker_id: w.id,
            token_hash,
            addr,
        };
        Ok((visit, join))
    }

    /// Notes a worker as seen every minute, for as long as it is polled.
    async fn keep_seen(&self, id: &str) -> std::convert::Infallible {
        loop {
            sleep(SEEN_EVERY).await;
            if let Ok(db) = self.db().await {
                store::touch(&db, id).await;
            }
        }
    }

    /// Records what a worker did itself, which is no team's.
    async fn about(&self, w: &tables::Worker, action: &str, what: &str) {
        let who = format!("worker {}", w.name);
        self.record.audit_in("", &who, action, &w.name, what).await;
    }

    /// Keeps a worker's stats for its charts. A failure is only logged.
    async fn keep_sample(&self, id: &str, sample: &Sample) {
        let kept = timeout(KEEP_LIMIT, async {
            let db = self.db().await?;
            store::add_sample(&db, id, sample).await
        });
        if kept.await.is_err() {
            log::warn(
                "worker: keep stats",
                &[("error", "it took too long".into())],
            );
        }
    }
}

/// Turns down a link asked for as a WebSocket, saying why in the headers
/// a gRPC call would carry, and in the body for whoever looks.
async fn refuse_socket(mut response: ResponseWriter, why: &Status) {
    let status = match why.code() {
        kinetio_http::grpc::Code::Unauthenticated => StatusCode::UNAUTHORIZED,
        kinetio_http::grpc::Code::PermissionDenied => StatusCode::FORBIDDEN,
        _ => StatusCode::SERVICE_UNAVAILABLE,
    };
    let mut headers = HeaderList::new();
    let _ = headers.insert("content-type", "text/plain; charset=utf-8");
    let _ = headers.insert("grpc-status", (why.code() as u8).to_string());
    let _ = headers.insert("grpc-message", percent_encode(why.message()));
    response.send_head(status, headers);
    let _ = response
        .write(format!("{}\n", why.message()).as_bytes())
        .await;
    response.finish(None);
}

/// A message as grpc-message carries it: percent-encoded past printable
/// ASCII.
fn percent_encode(message: &str) -> String {
    let mut out = String::with_capacity(message.len());
    for byte in message.bytes() {
        if (0x20..0x7f).contains(&byte) && byte != b'%' {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// One link's worker, for what the server does about it while it lasts.
struct Visit {
    workers: Workers,
    worker_id: String,
    token_hash: String,
    addr: String,
}

impl Visit {
    /// Checks the key a worker signed with is the one its token joined
    /// with, and records it on the first join.
    async fn check_key(&self, key: &[u8]) -> Result<(), Error> {
        let db = self.workers.db().await?;
        // Read the worker again: its token may have been replaced, and its
        // key forgotten, while this link was saying hello.
        let mut w = store::by_token(&db, &self.token_hash)
            .await?
            .ok_or_else(|| {
                Error::new(Code::UNAUTHORIZED, "That worker token isn't valid anymore.")
            })?;
        let host = host_of(&self.addr);
        if w.public_key.is_none() {
            if store::set_key(&db, &w.id, key).await? {
                let what = format!("joined from {host} with key {}", fingerprint(key));
                self.workers.about(&w, "worker.join", &what).await;
            } else {
                // Another link with this token joined first.
                w = store::get(&db, &w.id)
                    .await?
                    .ok_or_else(|| internal("worker key", "the worker is gone"))?;
            }
        }
        if w.public_key.as_deref().is_some_and(|known| known != key) {
            let what = format!(
                "a different key ({}) tried to connect from {host}",
                fingerprint(key)
            );
            self.workers.about(&w, "worker.refused", &what).await;
            return Err(Error::new(Code::FORBIDDEN, "This token already belongs to another machine. If you rebuilt this worker, make a new token for it on its page under Settings → Workers."));
        }
        if w.last_address != self.addr {
            store::set_address(&db, &w.id, &self.addr).await;
            let before = host_of(&w.last_address);
            if before != host && !before.is_empty() && w.public_key.is_some() {
                let what = format!("now connects from {host} instead of {before}");
                self.workers.about(&w, "worker.address", &what).await;
            }
        }
        Ok(())
    }
}

impl Hooks for Visit {
    async fn verify(&self, hello: &pb::Hello) -> Result<(), Status> {
        self.check_key(&hello.public_key)
            .await
            .map_err(|e| grpcx::status(&e))
    }

    fn linked(&self) {
        let (workers, id) = (self.workers.clone(), self.worker_id.clone());
        drop(kinetio::spawn(
            async move { workers.warm_worker(&id).await },
        ));
    }

    fn sample(&self, sample: Sample) {
        let (workers, id) = (self.workers.clone(), self.worker_id.clone());
        drop(kinetio::spawn(async move {
            workers.keep_sample(&id, &sample).await;
        }));
    }
}
