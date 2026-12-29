// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The server put together: what all its cores share ([`Shared`]) and what
//! each of them makes of it ([`Core`], [`front`]). The binary and the tests
//! build the same one.

use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use kakarot::grpcx;
use kinetio_http::grpc::{Health, Routes};
use kinetio_http::Service;

use crate::accounts::service::{Accounts, Recorder};
use crate::asking::{Engine, Options, Shelf};
use crate::auth::Guard;
use crate::background::Queue;
use crate::backup::download::Download;
use crate::benchmarks::service::Benchmarks;
use crate::connections::service::Connections;
use crate::datasets::service::Datasets;
use crate::db::Database;
use crate::documents::service::Documents;
use crate::downloads::upload::Uploads;
use crate::downloads::{self, Downloads};
use crate::front::Front;
use crate::models::Models;
use crate::pages::Pages;
use crate::predict::{self, PredictService};
use crate::proxies::Proxies;
use crate::quality::answers::Answers;
use crate::scorings::service::Scorings;
use crate::secret::SecretBox;
use crate::seen::Changes;
use crate::settings::service::Settings;
use crate::solutions::service::Solutions;
use crate::sso::redirects::Redirects;
use crate::start::boot::Ready;
use crate::start::owner::Opening;
use crate::templates::service::Templates;
use crate::training::calls::Training;
use crate::training::Teacher;
use crate::ui::Ui;
use crate::upstream::Upstream;
use crate::usage::Meter;
use crate::visits::asking::Histories;
use crate::visits::partners::Partners;
use crate::visits::service::Visits;
use crate::webhooks::service::Webhooks;
use crate::workers::{self, Workers};
use crate::{
    benchmarks, connections, datasets, documents, health, limits, models, quality, scorings,
    settings, solutions, templates, training, uploads, usage, visits, webhooks,
};

/// The largest model file an upload may be, unless the settings say
/// otherwise: Go's `-max-model-mb`.
pub const DEFAULT_MODEL_BYTES: u64 = 256 << 20;

/// What every core of one server shares.
#[derive(Clone)]
pub struct Shared {
    pub database_url: Option<String>,
    pub log_database_url: Option<String>,
    /// The Go server behind this one, which answers what isn't served here
    /// yet and keeps what lives in one process's memory; none when this
    /// server is on its own.
    pub upstream: Option<String>,
    /// The data folder.
    pub data: String,
    pub web_dir: PathBuf,
    pub secrets: Option<SecretBox>,
    pub proxies: Proxies,
    /// Whether this process runs models itself (the standalone role).
    pub standalone: bool,
    /// Whether webhooks may point at local addresses.
    pub allow_private_webhooks: bool,
    /// How many webhooks are sent to at once; 0 for the usual number.
    pub webhook_workers: usize,
    /// How many uploads are read at once.
    pub gate: Arc<uploads::Gate>,
    /// What the cores remember of their callers is shared by all of them.
    pub changes: Arc<Changes>,
    /// Lets the first owner in while there are no accounts.
    pub opening: Opening,
    /// The workers' links and the rented machines.
    pub machines: workers::Shared,
    /// What teaches models here.
    pub teacher: Teacher,
    /// The models loaded here, and how all of them are asked.
    pub engine: Engine,
    /// Counts the predictions of people whose number is limited.
    pub meter: Arc<Meter>,
    /// Answers on their way to the database.
    pub answers: Arc<Answers>,
    /// Model files sent ahead of the calls that use them.
    pub uploads: Arc<Uploads>,
    /// Wakes the runner of scorings, and cuts one short.
    pub scorings: Queue,
    /// The same for the runner of solutions.
    pub solutions: Queue,
    /// The same for the loop that makes visit plans.
    pub plans: Queue,
    /// The forecasts made ready to be asked.
    pub histories: Arc<Histories>,
}

/// What the workers tell the rest of this server.
struct Nearby {
    teacher: Teacher,
}

impl workers::Around for Nearby {
    fn training(&self) {
        self.teacher.kick();
    }
}

/// The workers of a server, and what teaches models there, which hears of
/// them.
fn machines(options: workers::Options, teacher: Teacher) -> (workers::Shared, Teacher) {
    let nearby = Nearby {
        teacher: teacher.clone(),
    };
    (workers::Shared::with(options, Arc::new(nearby)), teacher)
}

impl Shared {
    /// A standalone server over one database with everything else as it is
    /// by default, whose data folder exists.
    pub fn new(database_url: Option<String>, data: &str) -> Shared {
        let options = workers::Options::default();
        let teacher = Teacher::new(training::Options {
            standalone: options.local,
            train_here: options.train_here,
            ..training::Options::default()
        });
        let (machines, teacher) = machines(options, teacher);
        let engine = Engine::new(Options {
            pool: Some(machines.pool().clone()),
            ..Options::here(data)
        });
        Shared {
            log_database_url: database_url.clone(),
            database_url,
            upstream: None,
            data: data.to_owned(),
            web_dir: PathBuf::new(),
            secrets: None,
            proxies: Proxies::default(),
            standalone: true,
            allow_private_webhooks: false,
            webhook_workers: 0,
            gate: uploads::Gate::new(uploads::DEFAULT_MAX_UPLOADS),
            changes: Arc::default(),
            opening: Opening::default(),
            machines,
            teacher,
            engine,
            meter: Meter::new(),
            answers: Answers::new(),
            uploads: Uploads::new(data, DEFAULT_MODEL_BYTES),
            scorings: Queue::new(),
            solutions: Queue::new(),
            plans: Queue::new(),
            histories: Arc::default(),
        }
    }

    /// What a server that got ready is made of.
    pub fn of(ready: &Ready) -> Shared {
        let cfg = &ready.cfg;
        let megabytes = |n: i64| u64::try_from(n).unwrap_or(0) << 20;
        let teacher = Teacher::new(training::Options {
            standalone: cfg.alone(),
            train_here: cfg.train_here,
            at_once: usize::try_from(cfg.training_jobs).unwrap_or(0),
            memory: ready.memory.clone(),
        });
        let options = workers::Options {
            local: cfg.alone(),
            train_here: cfg.train_here,
            allow_plain: cfg.allow_plain_workers,
            idle: cfg.worker_idle_timeout,
            pin: ready
                .tls
                .as_ref()
                .map_or_else(String::new, |t| t.pin.clone()),
        };
        let (machines, teacher) = machines(options, teacher);
        let engine = Engine::new(Options {
            data: cfg.data.clone(),
            local: cfg.alone(),
            timeout: cfg.predict_timeout,
            cache_bytes: megabytes(cfg.model_cache_mb),
            pool: Some(machines.pool().clone()),
        });
        let database_url = cfg.database_url.clone();
        Shared {
            log_database_url: cfg
                .log_database_url
                .clone()
                .or_else(|| database_url.clone()),
            database_url,
            upstream: cfg.upstream.clone(),
            web_dir: PathBuf::from(&cfg.web_dir),
            secrets: ready.secrets.clone(),
            proxies: ready.proxies.clone(),
            standalone: cfg.alone(),
            allow_private_webhooks: cfg.allow_private_webhooks,
            webhook_workers: usize::try_from(cfg.webhook_workers).unwrap_or(0),
            gate: uploads::Gate::new(cfg.max_uploads),
            changes: Arc::default(),
            opening: ready.opening.clone(),
            machines,
            teacher,
            engine,
            meter: Meter::new(),
            answers: Answers::new(),
            uploads: Uploads::new(&cfg.data, megabytes(cfg.max_model_mb)),
            scorings: Queue::new(),
            solutions: Queue::new(),
            plans: Queue::new(),
            histories: Arc::default(),
            data: cfg.data.clone(),
        }
    }

    /// Whether nothing is behind this server, so that everything kept in
    /// memory is kept here.
    pub fn alone(&self) -> bool {
        self.upstream.is_none()
    }
}

/// What the services of one core are made with. Each core keeps its own
/// pool and its own connection to the Go server: a kinetio connection stays
/// on the core that opened it.
pub struct Core {
    pub shared: Shared,
    pub db: Database,
    pub log: Database,
    pub proxies: Rc<Proxies>,
    pub guard: Guard,
    pub accounts: Accounts,
    pub record: Recorder,
    /// The models this core remembers.
    pub shelf: Shelf,
}

impl Core {
    pub fn new(shared: &Shared) -> Core {
        let db = Database::new(shared.database_url.clone());
        let log = Database::new(shared.log_database_url.clone());
        let proxies = Rc::new(shared.proxies.clone());
        let guard = Guard::new(db.clone(), proxies.clone(), shared.changes.clone());
        let accounts = Accounts::new(db.clone(), log.clone(), shared.secrets.clone());
        Core {
            db,
            log,
            proxies,
            guard,
            record: accounts.recorder(),
            accounts,
            shelf: Shelf::new(shared.engine.clone(), shared.changes.clone()),
            shared: shared.clone(),
        }
    }

    /// The calls about workers, and handing them models.
    pub fn workers(&self) -> Workers {
        Workers::new(
            self.shared.machines.clone(),
            self.db.clone(),
            self.log.clone(),
            self.record.clone(),
            self.shared.secrets.clone(),
            self.proxies.clone(),
            &self.shared.data,
        )
    }

    /// The solutions, as this core reads and asks them.
    pub fn solutions(&self) -> Solutions {
        Solutions::new(
            self.db.clone(),
            self.shared.secrets.clone(),
            self.shared.data.clone(),
            self.record.clone(),
            self.shelf.clone(),
            self.shared.histories.clone(),
        )
    }

    /// The visit plans and forecasts, with all they use where nothing is
    /// behind this server.
    pub fn visits(&self) -> Visits {
        let visits = Visits::new(
            self.db.clone(),
            self.shared.secrets.clone(),
            self.shared.data.clone(),
            self.record.clone(),
        );
        if self.shared.alone() {
            return visits.with(Partners::of(self));
        }
        visits
    }

    /// The pages and downloads outside the API.
    fn pages(&self, settings: &Settings) -> Pages {
        let Some(url) = &self.shared.database_url else {
            return Pages::new();
        };
        Pages::new()
            .backup(Download::new(self.guard.clone(), url.clone()))
            .sso(Redirects::new(
                settings.clone(),
                self.accounts.clone(),
                self.proxies.clone(),
            ))
    }
}

/// What answers one core's requests.
pub fn front(c: &Core, health: &Health) -> Front<impl Service> {
    let (s, guard) = (&c.shared, &c.guard);
    let (db, secrets, data) = (&c.db, &s.secrets, &s.data);
    let record = || c.record.clone();
    let upstream = s
        .upstream
        .as_deref()
        .map(|url| Upstream::new(url, c.proxies.clone()));

    let hooks = Webhooks::new(
        db.clone(),
        record(),
        secrets.clone(),
        s.allow_private_webhooks,
    )
    .service(guard);
    let templates = Templates::new(db.clone(), record()).service(guard);
    let saved =
        Connections::new(db.clone(), record(), secrets.clone(), data.clone()).service(guard);
    let tables = Datasets::new(db.clone(), secrets.clone(), data.clone(), record());
    let sets = tables.service(guard);
    let docs = Documents::new(db.clone(), record(), data.clone(), s.standalone).service(guard);
    let config = Settings::new(db.clone(), record(), secrets.clone(), data.clone())
        .first_owner(c.accounts.clone(), s.opening.clone());
    let benches = Benchmarks::new(db.clone(), data.clone(), record()).service(guard);
    let scored = Scorings::new(db.clone(), secrets.clone(), data.clone(), record());
    let scores = scored.service(guard);
    let planned = c.visits();
    let plans = planned.service(guard);
    let solved = c.solutions();
    let sols = solved.service(guard);
    let trained = Models::new(db.clone(), data.clone(), record());
    trained.add_dataset_calls(&sets);
    let model_calls = trained.service(guard);
    let training = trained.training_service(guard);
    let asked = grpcx::Service::<PredictService>::new(&[]);
    asked.intercept(guard.interceptor());
    let fleet = c.workers();
    let links = fleet.service(guard);
    let pages = c.pages(&config);
    let accounts = c.accounts.clone().services(guard);
    let signin = config.services(guard, &accounts);
    if s.alone() {
        // The workers' links, the answers waiting to be kept and the
        // counts of predictions are in one process's memory, and so is the
        // queue of runs: the Go server's, while there is one behind this.
        fleet.add_model_calls(&model_calls);
        Training::new(c).add_calls(&training);
        workers::remote::through(s.machines.pool());
        quality::service::add_reviews(&model_calls, trained.clone(), s.answers.clone());
        quality::service::add_feedback(&asked, trained.clone(), s.answers.clone());
        usage::service::add_calls(&accounts.settings, db.clone(), s.meter.clone(), record());
        scored.add_queue_calls(&scores, tables, s.scorings.clone());
        solved.add_queue_calls(&sols, s.solutions.clone());
    }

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
    if s.alone() {
        served.extend(workers::paths(&links));
        served.extend(predict::paths(&asked));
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
        .add_service(asked)
        .fallback(health::router(db.clone(), upstream.clone()));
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
    let mut files = Downloads::new(guard.clone(), scored, solved, planned);
    let mut plain: fn(&kinetio_http::Request<'_>) -> bool = downloads::serves;
    if s.alone() {
        files = files
            .uploads(s.uploads.clone())
            .solved(c.solutions().beside(s.solutions.clone()));
        plain = downloads::serves_all;
    }
    Front::new(
        files.before(local),
        Ui::new(s.web_dir.clone()),
        upstream,
        c.proxies.clone(),
    )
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
    .plain(plain)
    .uploads(s.gate.clone())
    .changes(s.changes.clone())
}
