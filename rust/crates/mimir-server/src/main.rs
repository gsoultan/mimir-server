// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! mimir-server: the console, which serves the web app and the API over
//! gRPC, gRPC-Web and Connect, or with `-role worker` one of the machines
//! that work for it.

use std::process::ExitCode;

use kinetio_http::grpc::Health;
use kinetio_http::Shutdown;
use mimir_os::cpus;
use mimir_server::alerts::Notifier;
use mimir_server::app::{self, Core, Shared};
use mimir_server::background::start::{Loops, FINISH};
use mimir_server::background::Stop;
use mimir_server::obs::tracing;
use mimir_server::settings::{about, updates::Upkeep};
use mimir_server::start::{boot, ops};
use mimir_server::update::launch;
use mimir_server::workers::role;
use mimir_server::{config, config::PROGRAM, gpu, health, log, shedding, stop, VERSION};

fn main() -> ExitCode {
    about::started();
    let args: Vec<String> = std::env::args().skip(1).collect();
    if about::version_asked(&args) {
        println!("{PROGRAM} {VERSION}");
        return ExitCode::SUCCESS;
    }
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
    gpu::start(cfg.worker.gpus);
    if cfg.bf16 {
        log::warn("-bf16 ($MIMIR_BF16) does nothing in this version", &[]);
    }
    if cfg.role == "worker" {
        return role::run(&cfg).map(|()| false);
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
    shared.upkeep = Some(Upkeep::of(&ready, stop.clone()));
    cpus::start_pool().map_err(|e| format!("threads: {e}"))?;
    let loops = Loops::start(&shared).map_err(|e| format!("background work: {e}"))?;
    let memory = ready.memory.clone();
    let critical = shedding::watch(&memory, shared.engine.cache());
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
        if core == 0 {
            let notifier = Notifier::new(made.db.clone(), shared.secrets.clone());
            let (memory, critical) = (memory.clone(), critical.clone());
            kinetio::spawn(shedding::alert(memory, critical, notifier, Stop::new()));
        }
        if core == 0 {
            let (settings, data) = (made.settings(), shared.data.clone());
            kinetio::spawn(async move { settings.confirm_update(data).await });
        }
        app::watched(&made, &health)
    });
    loops.finish(FINISH);
    result.map_err(|e| e.to_string())?;
    Ok(shared.upkeep.is_some_and(|u| u.restarting()))
}
