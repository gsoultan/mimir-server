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

// Every service adds a layer to the router's type.
#![recursion_limit = "256"]

use mimir_server::accounts::service::Accounts;
use mimir_server::auth::Guard;
use mimir_server::backup::download::Download;
use mimir_server::benchmarks::{self, service::Benchmarks};
use mimir_server::connections::{self, service::Connections};
use mimir_server::datasets::{self, service::Datasets};
use mimir_server::documents::{self, service::Documents};
use mimir_server::downloads::{self, Downloads};
use mimir_server::models::{self, Models};
use mimir_server::pages::Pages;
use mimir_server::scorings::{self, service::Scorings};
use mimir_server::seen::Changes;
use mimir_server::settings::{self, service::Settings};
use mimir_server::solutions::{self, service::Solutions};
use mimir_server::sso::redirects::Redirects;
use mimir_server::start::boot::{self, Ready};
use mimir_server::start::ops;
use mimir_server::templates::{self, service::Templates};
use mimir_server::visits::{self, service::Visits};
use mimir_server::webhooks::service::Webhooks;
use mimir_server::workers::{self, Workers};
use mimir_server::{
    config, config::PROGRAM, db, front, health, limits, log, stop, ui, uploads, upstream, webhooks,
};

use std::process::ExitCode;
use std::rc::Rc;
use std::sync::Arc;

use kinetio_http::grpc::{Health, Routes};
use kinetio_http::Shutdown;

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
    let Ready {
        cfg,
        proxies,
        secrets,
        opening,
        memory,
        ..
    } = ready;

    let health = Health::new();
    for service in health::SERVICES {
        health.set_serving(service, true);
    }
    let database_url = cfg.database_url;
    let log_database_url = cfg.log_database_url.or_else(|| database_url.clone());
    let upstream_url = cfg.upstream;
    let web_dir = cfg.web_dir;
    let allow_private_webhooks = cfg.allow_private_webhooks;
    let data = cfg.data.clone();
    let standalone = cfg.role == "standalone";
    // One gate for every core, as the Go server has one.
    let gate = uploads::Gate::new(cfg.max_uploads);
    // What the cores remember of their callers is shared by all of them.
    let changes = Arc::new(Changes::default());
    // The workers' links and the rented machines are in one process's
    // memory: the Go server's, while there is one behind this.
    let takes_workers = upstream_url.is_none();
    let machines = workers::Shared::new(workers::Options {
        local: standalone,
        ..workers::Options::default()
    });
    let stop = Shutdown::new();
    let result = server.with_shutdown(stop.clone()).serve(|core| {
        if core == 0 {
            let (ending, links) = (stop.clone(), machines.clone());
            kinetio::spawn(async move {
                // A link lasts as long as its worker does, so end them all.
                stop::on_signal(ending, move || links.close()).await;
            });
            let memory = memory.clone();
            kinetio::spawn(async move { memory.run().await });
        }
        // Each core keeps its own pool and its own connection to the Go
        // server: a kinetio connection stays on the core that opened it.
        let db = db::Database::new(database_url.clone());
        let log = db::Database::new(log_database_url.clone());
        let proxies = Rc::new(proxies.clone());
        let upstream = upstream_url
            .as_deref()
            .map(|url| upstream::Upstream::new(url, proxies.clone()));
        let guard = Guard::new(db.clone(), proxies.clone(), changes.clone());
        let accounts = Accounts::new(db.clone(), log.clone(), secrets.clone());
        let fleet = Workers::new(
            machines.clone(),
            db.clone(),
            log,
            accounts.recorder(),
            secrets.clone(),
            proxies.clone(),
            &data,
        );
        let hooks = Webhooks::new(
            db.clone(),
            accounts.recorder(),
            secrets.clone(),
            allow_private_webhooks,
        )
        .service(&guard);
        let templates = Templates::new(db.clone(), accounts.recorder()).service(&guard);
        let saved = Connections::new(
            db.clone(),
            accounts.recorder(),
            secrets.clone(),
            data.clone(),
        )
        .service(&guard);
        let sets = Datasets::new(
            db.clone(),
            secrets.clone(),
            data.clone(),
            accounts.recorder(),
        )
        .service(&guard);
        let docs = Documents::new(db.clone(), accounts.recorder(), data.clone(), standalone)
            .service(&guard);
        let config = Settings::new(
            db.clone(),
            accounts.recorder(),
            secrets.clone(),
            data.clone(),
        )
        .first_owner(accounts.clone(), opening.clone());
        let benches =
            Benchmarks::new(db.clone(), data.clone(), accounts.recorder()).service(&guard);
        let scored = Scorings::new(
            db.clone(),
            secrets.clone(),
            data.clone(),
            accounts.recorder(),
        );
        let scores = scored.service(&guard);
        let planned = Visits::new(
            db.clone(),
            secrets.clone(),
            data.clone(),
            accounts.recorder(),
        );
        let plans = planned.service(&guard);
        let solved = Solutions::new(
            db.clone(),
            secrets.clone(),
            data.clone(),
            accounts.recorder(),
        );
        let sols = solved.service(&guard);
        let trained = Models::new(db.clone(), data.clone(), accounts.recorder());
        trained.add_dataset_calls(&sets);
        let model_calls = trained.service(&guard);
        let training = trained.training_service(&guard);
        let links = fleet.service(&guard);
        if takes_workers {
            fleet.add_model_calls(&model_calls);
            workers::remote::through(machines.pool());
        }
        let mut pages = Pages::new();
        if let Some(url) = &database_url {
            pages = pages
                .backup(Download::new(guard.clone(), url.clone()))
                .sso(Redirects::new(
                    config.clone(),
                    accounts.clone(),
                    proxies.clone(),
                ));
        }
        let accounts = accounts.services(&guard);
        let signin = config.services(&guard, &accounts);
        let mut served = accounts.paths();
        served.extend(settings::signin::paths(&signin));
        served.extend(webhooks::service::paths(&hooks));
        served.extend(templates::service::paths(&templates));
        served.extend(connections::service::paths(&saved));
        served.extend(datasets::service::paths(&sets));
        served.extend(documents::service::paths(&docs));
        served.extend(benchmarks::service::paths(&benches));
        served.extend(scorings::service::paths(&scores));
        served.extend(solutions::service::paths(&sols));
        served.extend(models::service::paths(&model_calls));
        served.extend(models::jobs::paths(&training));
        served.extend(visits::service::paths(&plans));
        if takes_workers {
            served.extend(workers::paths(&links));
        }
        // Each set reads messages up to Go's limit for its services.
        let small = Routes::new()
            .max_message_size(limits::SMALL)
            .add_service(health.clone())
            .add_service(accounts.auth)
            .add_service(accounts.users)
            .add_service(accounts.api_keys)
            .add_service(accounts.audit)
            .add_service(accounts.teams)
            .add_service(accounts.settings)
            .add_service(hooks)
            .add_service(templates)
            .add_service(saved)
            .add_service(signin)
            .add_service(training)
            .fallback(health::router(db, upstream.clone()));
        let large = Routes::new()
            .max_message_size(limits::LARGE)
            .add_service(sets)
            .add_service(benches)
            .add_service(scores)
            .add_service(sols)
            .add_service(model_calls)
            .add_service(plans)
            .add_service(links);
        let documents = Routes::new()
            .max_message_size(limits::DOCUMENTS)
            .add_service(docs);
        let local = limits::Split::new(
            &limits::LARGE_SERVICES,
            large,
            limits::Split::new(&limits::DOCUMENT_SERVICES, documents, small),
        );
        let local = fleet.program_before(local);
        let local = Downloads::new(guard.clone(), scored, solved, planned).before(local);
        front::Front::new(local, ui::Ui::new(web_dir.clone()), upstream, proxies)
            .serving(served)
            .partly(connections::service::partly())
            .partly(datasets::service::partly())
            .partly(settings::service::partly())
            .partly(documents::service::partly())
            .partly(benchmarks::service::partly())
            .partly(models::service::partly())
            .partly(visits::service::partly())
            .partly(templates::service::partly())
            .partly(solutions::service::partly())
            .pages(pages)
            .plain(downloads::serves)
            .uploads(gate.clone())
            .changes(changes.clone())
    });
    result.map_err(|e| e.to_string())
}
