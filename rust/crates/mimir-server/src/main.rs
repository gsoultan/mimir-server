// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The Rust mimir-server, stage 1: it starts, answers the health checks the
//! Go server answers (/healthz, /readyz and grpc.health.v1 over gRPC,
//! gRPC-Web and Connect), and checks it can reach the database. The API
//! services move over in later stages; see docs/rust-port.md.

mod config;
mod health;

use std::process::ExitCode;

use kinetio_http::grpc::{Health, Routes};
use kinetio_http::Server;
use stormbreaker::driver::postgres::PgDb;

fn main() -> ExitCode {
    let cfg = match config::Config::from_env_and_args(std::env::args().skip(1)) {
        Ok(cfg) => cfg,
        Err(config::Error::Help) => {
            print!("{}", config::USAGE);
            return ExitCode::SUCCESS;
        }
        Err(err) => {
            eprintln!("mimir-server-rs: {err}\n\n{}", config::USAGE);
            return ExitCode::from(2);
        }
    };
    match &cfg.database_url {
        Some(url) => check_schema(url),
        None => eprintln!(
            "mimir-server-rs: no database yet: /readyz answers 503 until --database-url or $MIMIR_DATABASE_URL is set"
        ),
    }
    eprintln!("mimir-server-rs: listening on {}", cfg.addr);

    let health = Health::new();
    for service in health::SERVICES {
        health.set_serving(service, true);
    }
    let server = match Server::bind(cfg.addr.as_str()) {
        Ok(server) => server,
        Err(err) => {
            eprintln!("mimir-server-rs: listen on {}: {err}", cfg.addr);
            return ExitCode::FAILURE;
        }
    };
    let database_url = cfg.database_url;
    let result = server.serve(|_core| {
        // Each core keeps its own pool: a kinetio connection stays on the
        // core that opened it.
        let db = health::Database::new(database_url.clone());
        Routes::new()
            .add_service(health.clone())
            .fallback(health::router(db))
    });
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("mimir-server-rs: {err}");
            ExitCode::FAILURE
        }
    }
}

/// Says whether the database's schema is the one the Rust models expect.
/// The Go server still owns the schema, so a difference is reported, not
/// fixed: run the Go server once against the database to bring it up to date.
fn check_schema(url: &str) {
    let plan = PgDb::connect(url).and_then(|db| {
        let plan = mimir_store::schema_plan(&db);
        db.close();
        plan
    });
    match plan {
        Ok(plan) if plan.is_empty() => eprintln!("mimir-server-rs: database schema matches"),
        Ok(plan) => eprintln!(
            "mimir-server-rs: the database schema differs from this server's; start the Go server once to bring it up to date. It would take:\n{}",
            plan.sql()
        ),
        Err(err) => eprintln!("mimir-server-rs: could not check the database schema: {err}"),
    }
}
