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
use mimir_server::models::{self, Models};
use mimir_server::pages::Pages;
use mimir_server::scorings::{self, service::Scorings};
use mimir_server::seen::Changes;
use mimir_server::settings::{self, about, service::Settings, updates::Upkeep};
use mimir_server::solutions::{self, service::Solutions};
use mimir_server::sso::redirects::Redirects;
use mimir_server::start::boot::{self, Ready};
use mimir_server::start::ops;
use mimir_server::templates::{self, service::Templates};
use mimir_server::update::{launch, Updater};
use mimir_server::visits::{self, service::Visits};
use mimir_server::webhooks::service::Webhooks;
use mimir_server::{
    config, config::PROGRAM, db, front, health, limits, log, stop, ui, uploads, upstream, webhooks,
    VERSION,
};

use std::process::ExitCode;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use kinetio_http::grpc::{Health, Routes};
use kinetio_http::Shutdown;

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
    match serve(cfg) {
        Ok(false) => ExitCode::SUCCESS,
        Ok(true) => launch::restart(&args),
        Err(err) => {
            eprintln!("{PROGRAM}: {err}");
            ExitCode::FAILURE
        }
    }
}

/// Gets ready and serves until told to stop. True when that was to start
/// again on a new version.
fn serve(cfg: config::Config) -> Result<bool, String> {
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
    let Ready {
        cfg,
        proxies,
        secrets,
        opening,
        memory,
        auto_updates,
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
    let stop = Shutdown::new();
    // An update, once ready, stops the server the way a signal does.
    let restart = Arc::new(AtomicBool::new(false));
    let upkeep = upstream_url.is_none().then(|| {
        let (restart, stop) = (restart.clone(), stop.clone());
        let updater = Updater::new(VERSION, &data, move || {
            log::info("shutting down", &[]);
            restart.store(true, Ordering::Relaxed);
            stop.shutdown();
        });
        Upkeep::new(cfg.updates.then_some(updater), auto_updates)
    });
    let result = server.with_shutdown(stop.clone()).serve(|core| {
        if core == 0 {
            kinetio::spawn(stop::on_signal(stop.clone()));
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
        let accounts = Accounts::new(db.clone(), log, secrets.clone());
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
        .first_owner(accounts.clone(), opening.clone())
        .upkeep(upkeep.clone());
        if core == 0 && upkeep.is_some() {
            let (config, data) = (config.clone(), data.clone());
            kinetio::spawn(async move { config.confirm_update(data).await });
        }
        let benches =
            Benchmarks::new(db.clone(), data.clone(), accounts.recorder()).service(&guard);
        let scores = Scorings::new(
            db.clone(),
            secrets.clone(),
            data.clone(),
            accounts.recorder(),
        )
        .service(&guard);
        let plans = Visits::new(
            db.clone(),
            secrets.clone(),
            data.clone(),
            accounts.recorder(),
        )
        .service(&guard);
        let sols = Solutions::new(
            db.clone(),
            secrets.clone(),
            data.clone(),
            accounts.recorder(),
        )
        .service(&guard);
        let trained = Models::new(db.clone(), data.clone(), accounts.recorder());
        trained.add_dataset_calls(&sets);
        let model_calls = trained.service(&guard);
        let training = trained.training_service(&guard);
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
            .add_service(plans);
        let documents = Routes::new()
            .max_message_size(limits::DOCUMENTS)
            .add_service(docs);
        let local = limits::Split::new(
            &limits::LARGE_SERVICES,
            large,
            limits::Split::new(&limits::DOCUMENT_SERVICES, documents, small),
        );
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
            .uploads(gate.clone())
            .changes(changes.clone())
    });
    result.map_err(|e| e.to_string())?;
    Ok(restart.load(Ordering::Relaxed))
}
