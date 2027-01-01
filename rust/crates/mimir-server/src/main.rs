// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! mimir-server: the console, which serves the web app and the API over
//! gRPC, gRPC-Web and Connect, or with `-role worker` one of the machines
//! that work for it.

use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use kinetio_http::Shutdown;
use mimir_cluster::Why;
use mimir_os::{cpus, heap};
use mimir_server::alerts::Notifier;
use mimir_server::app::{self, Core, Shared};
use mimir_server::background::start::{Loops, FINISH};
use mimir_server::background::Stop;
use mimir_server::obs::tracing;
use mimir_server::settings::{about, updates::Upkeep};
use mimir_server::start::{boot, ops};
use mimir_server::update::launch;
use mimir_server::workers::role;
use mimir_server::{config, config::PROGRAM, gpu, log, shedding, stop, VERSION};

fn main() -> ExitCode {
    heap::set_up();
    log::panics();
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
    // Before any other thread starts, so that every one leaves them to it.
    if let Err(err) = stop::watch() {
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
    cpus::start_pool().map_err(|e| format!("threads: {e}"))?;
    if cfg.role == "worker" {
        return role::run(&cfg).map(|()| false);
    }
    let Some(mut ready) = boot::console(cfg)? else {
        return Ok(false); // stopped before setup finished
    };
    let server = ready.listen()?;
    let stop = Shutdown::new();
    let mut shared = Shared::of(&ready);
    // No new connections, and the calls under way get time to finish. The
    // link of a worker would last as long as the worker does, and what works
    // by itself waits in its queue: Docker gives a container ten seconds in
    // all, which one long answer may take.
    let end = {
        let (stop, machines) = (stop.clone(), shared.machines.clone());
        let leaving = shared.leaving.clone();
        move || {
            stop.shutdown();
            machines.close();
            leaving.stop(Why::Asked);
        }
    };
    shared.upkeep = Some(Upkeep::of(&ready, end.clone()));
    let loops = Loops::start(&shared).map_err(|e| format!("background work: {e}"))?;
    let memory = ready.memory.clone();
    let indexes = &shared.documents.indexes;
    let critical = shedding::watch(&memory, shared.engine.cache(), indexes);
    // Asked a second time, or once this is over, the program ends at once.
    let asked = Arc::new(AtomicBool::new(false));
    let ending = stop::ends({
        let asked = asked.clone();
        move || {
            asked.store(true, Ordering::Release);
            end();
        }
    });
    let result = server.with_shutdown(stop).serve(|core| {
        if core == 0 {
            let memory = memory.clone();
            kinetio::spawn(async move { memory.run().await });
        }
        let made = Core::serving(&shared);
        if core == 0 {
            let notifier = Notifier::new(made.db.clone(), shared.secrets.clone());
            let (memory, critical) = (memory.clone(), critical.clone());
            kinetio::spawn(shedding::alert(memory, critical, notifier, Stop::new()));
        }
        if core == 0 {
            let (settings, data) = (made.settings(), shared.data.clone());
            kinetio::spawn(async move { settings.confirm_update(data).await });
        }
        app::watched(&made)
    });
    loops.finish(FINISH);
    drop(ending);
    result.map_err(|e| e.to_string())?;
    // Whoever stops the server while it changes over to a new version wants
    // it stopped.
    let restarts = shared.upkeep.is_some_and(|u| u.restarting());
    Ok(restarts && !asked.load(Ordering::Acquire))
}
