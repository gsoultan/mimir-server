// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! /healthz, /readyz and the services grpc.health.v1 reports.

use std::time::Duration;

use kinetio_http::routing::get;
use kinetio_http::{Body, Request, Response, Router, StatusCode};

use crate::log;
use crate::memguard::Guard;

/// How long /readyz waits for the database.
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

/// The plain HTTP health routes.
///
/// While `memory` is short, a second line says so. The server stays ready:
/// it keeps answering with the models it has loaded, and a single one taken
/// out of its load balancer would answer nothing.
pub fn router(db: Database, memory: Guard) -> Router {
    Router::new().route("/healthz", get(live)).route(
        "/readyz",
        get(async move |_req: Request<'_>| ready(&db, &memory).await),
    )
}

/// The health routes of a server that isn't set up yet: up, but no more.
pub fn live_only() -> Router {
    Router::new().route("/healthz", get(live))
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

/// 200 when the database answers within [`READY_TIMEOUT`], 503 otherwise.
async fn ready(db: &Database, memory: &Guard) -> Response {
    match kinetio::time::timeout(READY_TIMEOUT, db.ping()).await {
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
