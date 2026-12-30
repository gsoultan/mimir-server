// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! /healthz, /readyz and gRPC's own health check, grpc.health.v1.

use std::time::Duration;

use kinetio_http::grpc::{Call, GrpcService, Status};
use kinetio_http::protobuf::{Enumeration, Message};
use kinetio_http::routing::get;
use kinetio_http::{Body, Request, Response, Router, StatusCode};

use crate::log;
use crate::memguard::Guard;

/// How long /readyz waits for the databases.
const READY_TIMEOUT: Duration = Duration::from_secs(2);

/// The services grpc.health.v1 answers for, besides the server as a whole.
/// Probes name them, so none may go away.
pub const SERVICES: [&str; 16] = [
    "mimir.v1.ModelService",
    "mimir.v1.PredictService",
    "mimir.v1.MediaService",
    "mimir.v1.AuthService",
    "mimir.v1.UserService",
    "mimir.v1.ApiKeyService",
    "mimir.v1.AuditService",
    "mimir.v1.WebhookService",
    "mimir.v1.SettingsService",
    "mimir.v1.DatasetService",
    "mimir.v1.ConnectionService",
    "mimir.v1.TemplateService",
    "mimir.v1.TrainingService",
    "mimir.v1.BenchmarkService",
    "mimir.v1.WorkerService",
    "mimir.v1.TeamService",
];

pub use crate::db::Database;

/// The plain HTTP health routes. `log` is where the audit log is kept, the
/// main database unless it has its own.
///
/// While `memory` is short, a second line says so. The server stays ready:
/// it keeps answering with the models it has loaded, and a single one taken
/// out of its load balancer would answer nothing.
pub fn router(db: Database, log: Database, memory: Guard) -> Router {
    Router::new().route("/healthz", get(live)).route(
        "/readyz",
        get(async move |_req: Request<'_>| ready(&db, &log, &memory).await),
    )
}

/// The health routes of a server that isn't set up yet: up, but no more.
pub fn live_only() -> Router {
    Router::new().route("/healthz", get(live))
}

/// gRPC's health check. It says of the server, and of each of [`SERVICES`],
/// what /readyz does: that it serves while the databases answer.
#[derive(Clone)]
pub struct Health {
    db: Database,
    log: Database,
}

#[derive(Default, Message)]
struct Question {
    /// The service asked about; the server as a whole when empty.
    #[proto(1)]
    service: String,
}

#[derive(Default, Message)]
struct Answer {
    #[proto(1)]
    status: State,
}

/// Named as the health check's proto does.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Enumeration)]
enum State {
    #[default]
    Unknown = 0,
    Serving = 1,
    NotServing = 2,
}

impl Health {
    /// `log` is where the audit log is kept, as for [`router`].
    pub fn new(db: Database, log: Database) -> Health {
        Health { db, log }
    }

    async fn check(&self, asked: Question) -> Result<Answer, Status> {
        let service = asked.service.as_str();
        if !service.is_empty() && !SERVICES.contains(&service) {
            return Err(Status::not_found("unknown service"));
        }
        let answered = both_answer(&self.db, &self.log);
        let status = match kinetio::time::timeout(READY_TIMEOUT, answered).await {
            Ok(Ok(())) => State::Serving,
            _ => State::NotServing,
        };
        Ok(Answer { status })
    }
}

impl GrpcService for Health {
    const NAME: &'static str = "grpc.health.v1.Health";

    async fn call(&self, method: &str, call: Call<'_>) -> Result<(), Status> {
        if method != "Check" {
            // Nor `Watch`: anyone may call, and each watcher would hold a
            // connection for as long as it likes.
            return Err(Status::unimplemented("only Check is answered here"));
        }
        call.unary(async |asked| self.check(asked).await).await
    }
}

fn plain(status: StatusCode, body: impl Into<Body>) -> Response {
    Response::text(body)
        .status(status)
        .header("cache-control", "no-store")
}

/// The process is up and serving HTTP.
async fn live(_req: Request<'_>) -> Response {
    plain(StatusCode::OK, "ok\n")
}

/// What the log says of a ping that took too long.
const TOO_LATE: &str = "context deadline exceeded";

fn unready(what: &str, why: impl std::fmt::Display) {
    log::warn(what, &[("error", why.to_string().into())]);
}

/// Whether the main database answers, and the audit log's.
async fn both_answer(db: &Database, log: &Database) -> Result<(), String> {
    db.ping().await?;
    if log.is_same(db) {
        return Ok(());
    }
    let answer = log.ping().await;
    answer.map_err(|e| format!("log database: {e}"))
}

/// 200 when the databases answer within [`READY_TIMEOUT`], 503 otherwise.
async fn ready(db: &Database, log: &Database, memory: &Guard) -> Response {
    match kinetio::time::timeout(READY_TIMEOUT, both_answer(db, log)).await {
        Ok(Ok(())) => match memory.ready_line() {
            None => plain(StatusCode::OK, "ok\n"),
            Some(line) => plain(StatusCode::OK, format!("ok\n{line}")),
        },
        Ok(Err(err)) => {
            unready("readyz: database unreachable", &err);
            plain(StatusCode::SERVICE_UNAVAILABLE, "database unreachable\n")
        }
        Err(_) => {
            unready("readyz: database unreachable", TOO_LATE);
            plain(StatusCode::SERVICE_UNAVAILABLE, "database unreachable\n")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::tests::{Fake, Mood};

    #[test]
    fn it_is_ready_while_both_databases_answer() {
        let (main, audits) = (Fake::new(Mood::Well), Fake::new(Mood::Well));
        kinetio::block_on(async {
            let db = Database::new(Some(main.url("")));
            let log = Database::new(Some(audits.url("")));
            let status = async |log: &Database| {
                let answer = ready(&db, log, &Guard::off()).await;
                answer.into_parts().0
            };
            let health = async |log: &Database| {
                let health = Health::new(db.clone(), log.clone());
                let answer = health.check(Question::default()).await;
                answer.map(|a| a.status).ok()
            };
            assert_eq!(status(&log).await, StatusCode::OK);
            assert_eq!((main.asked(), audits.asked()), (1, 1));
            assert_eq!(health(&log).await, Some(State::Serving));
            assert_eq!((main.asked(), audits.asked()), (2, 2));

            audits.is_now(Mood::Deaf);
            assert_eq!(status(&log).await, StatusCode::SERVICE_UNAVAILABLE);
            assert_eq!(health(&log).await, Some(State::NotServing));
            // One that keeps the audit log too is asked once.
            assert_eq!(status(&db.clone()).await, StatusCode::OK);
            assert_eq!(main.asked(), 5);

            main.is_now(Mood::Deaf);
            let now = status(&db.clone()).await;
            assert_eq!(now, StatusCode::SERVICE_UNAVAILABLE);
        });
    }
}
