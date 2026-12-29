// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The Rust mimir-server. It answers the health checks the Go server
//! answers (/healthz, /readyz and grpc.health.v1 over gRPC, gRPC-Web and
//! Connect), serves the web app, and stands in front of the Go server,
//! passing it every call not ported yet (`--upstream`). The API services
//! move over one at a time; see docs/rust-port.md.

use std::process::ExitCode;

use kinetio_http::grpc::Health;
use kinetio_http::Shutdown;
use mimir_server::app::{self, Core, Shared};
use mimir_server::start::{boot, ops};
use mimir_server::{config, config::PROGRAM, health, log, stop, training};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Some(done) = ops::run(&args) {
        return done;
    }
    // Before any other thread starts, so that every one leaves them to the
    // task that lets the requests in flight finish.
    if let Err(err) = stop::block() {
        eprintln!("{PROGRAM}: signals: {err}");
        return ExitCode::FAILURE;
    }
    let cfg = match config::Config::from_env_and_args(args) {
        Ok(cfg) => cfg,
        Err(err) => return ExitCode::from(err.report()),
    };
    match serve(cfg) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("{PROGRAM}: {err}");
            ExitCode::FAILURE
        }
    }
}

/// Gets ready and serves until told to stop.
fn serve(cfg: config::Config) -> Result<(), String> {
    match &cfg.upstream {
        Some(url) => log::info(
            "passing calls not served here to the Go server",
            &[("upstream", url.as_str().into())],
        ),
        None => log::info("no --upstream: calls not served here answer 404", &[]),
    }
    let Some(mut ready) = boot::console(cfg)? else {
        return Ok(()); // stopped before setup finished
    };
    let Some(server) = ready.listen()? else {
        return Ok(());
    };
    let health = Health::new();
    for service in health::SERVICES {
        health.set_serving(service, true);
    }
    let shared = Shared::of(&ready);
    let memory = ready.memory.clone();
    // The Go server teaches while there is one behind this.
    let teaching = match shared.alone() {
        true => Some(
            shared
                .teacher
                .start(&shared)
                .map_err(|e| format!("training: {e}"))?,
        ),
        false => None,
    };
    let stop = Shutdown::new();
    let result = server.with_shutdown(stop.clone()).serve(|core| {
        if core == 0 {
            let (ending, machines) = (stop.clone(), shared.machines.clone());
            kinetio::spawn(async move {
                // A link lasts as long as its worker does, so end them all.
                stop::on_signal(ending, move || machines.close()).await;
            });
            let memory = memory.clone();
            kinetio::spawn(async move { memory.run().await });
        }
        app::front(&Core::new(&shared), &health)
    });
    if teaching.is_some_and(|teaching| !teaching.finish(training::LEAVE)) {
        log::warn("training: a run was still busy, left behind", &[]);
    }
    result.map_err(|e| e.to_string())
}
