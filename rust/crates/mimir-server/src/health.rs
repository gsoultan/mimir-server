// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! /healthz, /readyz and the services grpc.health.v1 reports, as the Go
//! server's internal/server/health.go has them.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use kinetio_http::routing::get;
use kinetio_http::{Request, Response, Router, StatusCode};
use stormbreaker::driver::postgres::AsyncPgDb;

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

/// One core's way to the database, connected on first use.
#[derive(Clone)]
pub struct Database {
    url: Option<Rc<str>>,
    pool: Rc<RefCell<Option<AsyncPgDb>>>,
}

impl Database {
    pub fn new(url: Option<String>) -> Database {
        Database {
            url: url.map(Rc::from),
            pool: Rc::default(),
        }
    }

    /// Whether the database answers: a connection can be had from the pool.
    async fn ping(&self) -> Result<(), String> {
        let Some(url) = self.url.as_deref() else {
            return Err("no database configured".into());
        };
        let existing = self.pool.borrow().clone();
        let db = match existing {
            Some(db) => db,
            None => {
                let db = AsyncPgDb::connect(url).await.map_err(|e| e.to_string())?;
                *self.pool.borrow_mut() = Some(db.clone());
                db
            }
        };
        db.pool().get().await.map(drop).map_err(|e| e.to_string())
    }
}

/// The plain HTTP health routes. With a Go server behind this one, ready
/// also means the Go server takes a connection: most calls still go there.
pub fn router(db: Database, upstream: Option<Upstream>) -> Router {
    Router::new().route("/healthz", get(live)).route(
        "/readyz",
        get(async move |_req: Request<'_>| ready(&db, upstream.as_ref()).await),
    )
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
