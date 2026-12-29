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
use mimir_server::alerts::Notifier;
use mimir_server::app::{self, Core, Shared};
use mimir_server::background::start::{Loops, FINISH};
use mimir_server::background::Stop;
use mimir_server::obs::tracing;
use mimir_server::settings::{about, updates::Upkeep};
use mimir_server::start::{boot, ops};
use mimir_server::update::launch;
use mimir_server::workers::role;
use mimir_server::{config, config::PROGRAM, health, log, shedding, stop};

fn main() -> ExitCode {
    about::started();
    let args: Vec<String> = std::env::args().skip(1).collect();
    launch::switch(&args);
    if let Some(done) = ops::run(&args) {
        return done;
    }
    // Before any other thread starts, so that every one leaves them to the
    // task that lets the requests in flight finish.
    if let Err(err) = stop::block() {
        eprintln!("{PROGRAM}: signals: {err}");
        return ExitCode::FAILURE;
    }
    let cfg = match config::Config::from_env_and_args(args.iter().cloned()) {
        Ok(cfg) => cfg,
        Err(err) => return ExitCode::from(err.report()),
    };
    // Traces go to a collector when OTEL_EXPORTER_OTLP_ENDPOINT names one.
    let traces = match tracing::start(&cfg.role) {
        Ok(traces) => traces,
        Err(err) => {
            eprintln!("{PROGRAM}: tracing: {err}");
            return ExitCode::FAILURE;
        }
    };
    let served = serve(cfg);
    traces.finish(tracing::LAST);
    match served {
        Ok(false) => ExitCode::SUCCESS,
        Ok(true) => launch::restart(&args),
        Err(err) => {
            eprintln!("{PROGRAM}: {err}");
            ExitCode::FAILURE
        }
    }
}

/// Gets ready and serves, or works for another server, until told to stop.
/// True when that was to start again on a new version.
fn serve(cfg: config::Config) -> Result<bool, String> {
    if cfg.role == "worker" {
        return role::run(&cfg).map(|()| false);
    }
    match &cfg.upstream {
        Some(url) => log::info(
            "passing calls not served here to the Go server",
            &[("upstream", url.as_str().into())],
        ),
        None => log::info("no --upstream: calls not served here answer 404", &[]),
    }
    let Some(mut ready) = boot::console(cfg)? else {
        return Ok(false); // stopped before setup finished
    };
    let Some(server) = ready.listen()? else {
        return Ok(false);
    };
    let health = Health::new();
    for service in health::SERVICES {
        health.set_serving(service, true);
    }
    let stop = Shutdown::new();
    let mut shared = Shared::of(&ready);
    if ready.cfg.alone() {
        shared.upkeep = Some(Upkeep::of(&ready, stop.clone()));
    }
    let loops = Loops::start(&shared).map_err(|e| format!("background work: {e}"))?;
    let memory = ready.memory.clone();
    let critical = (ready.cfg.alone()).then(|| shedding::watch(&memory, shared.engine.cache()));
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
        let made = Core::new(&shared);
        if let (0, Some(critical)) = (core, &critical) {
            let notifier = Notifier::new(made.db.clone(), shared.secrets.clone());
            let (memory, critical) = (memory.clone(), critical.clone());
            kinetio::spawn(shedding::alert(memory, critical, notifier, Stop::new()));
        }
        if core == 0 && shared.upkeep.is_some() {
            let (settings, data) = (made.settings(), shared.data.clone());
            kinetio::spawn(async move { settings.confirm_update(data).await });
        }
        app::watched(&made, &health)
    });
    loops.finish(FINISH);
    result.map_err(|e| e.to_string())?;
    Ok(shared.upkeep.is_some_and(|u| u.restarting()))
}
