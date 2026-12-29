// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! /healthz, /readyz and the services grpc.health.v1 reports, as the Go
//! server's internal/server/health.go has them.

use std::time::Duration;

use kinetio_http::routing::get;
use kinetio_http::{Request, Response, Router, StatusCode};

use crate::upstream::Upstream;

/// How long /readyz waits for the database, as in Go.
const READY_TIMEOUT: Duration = Duration::from_secs(2);

/// The services grpc.health.v1 answers for, besides the server as a whole.
/// The same list as the Go server's, so probes need not change.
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

/// The plain HTTP health routes. With a Go server behind this one, ready
/// also means the Go server takes a connection: most calls still go there.
pub fn router(db: Database, upstream: Option<Upstream>) -> Router {
    Router::new().route("/healthz", get(live)).route(
        "/readyz",
        get(async move |_req: Request<'_>| ready(&db, upstream.as_ref()).await),
    )
}

/// The health routes of a server that isn't set up yet: up, but no more.
pub fn live_only() -> Router {
    Router::new().route("/healthz", get(live))
}

fn plain(status: StatusCode, body: &'static str) -> Response {
    Response::text(body)
        .status(status)
        .header("cache-control", "no-store")
}

/// The process is up and serving HTTP.
async fn live(_req: Request<'_>) -> Response {
    plain(StatusCode::OK, "ok\n")
}

/// 200 when the database (and the Go server, if there is one) answers
/// within [`READY_TIMEOUT`], 503 otherwise.
async fn ready(db: &Database, upstream: Option<&Upstream>) -> Response {
    if let Some(upstream) = upstream {
        match kinetio::time::timeout(READY_TIMEOUT, upstream.ping()).await {
            Ok(Ok(())) => {}
            Ok(Err(err)) => {
                eprintln!("readyz: the Go server is unreachable: {err}");
                return plain(StatusCode::SERVICE_UNAVAILABLE, "upstream unreachable\n");
            }
            Err(_) => {
                eprintln!("readyz: the Go server did not answer within {READY_TIMEOUT:?}");
                return plain(StatusCode::SERVICE_UNAVAILABLE, "upstream unreachable\n");
            }
        }
    }
    match kinetio::time::timeout(READY_TIMEOUT, db.ping()).await {
        Ok(Ok(())) => plain(StatusCode::OK, "ok\n"),
        Ok(Err(err)) => {
            eprintln!("readyz: database unreachable: {err}");
            plain(StatusCode::SERVICE_UNAVAILABLE, "database unreachable\n")
        }
        Err(_) => {
            eprintln!("readyz: database did not answer within {READY_TIMEOUT:?}");
            plain(StatusCode::SERVICE_UNAVAILABLE, "database unreachable\n")
        }
    }
}
