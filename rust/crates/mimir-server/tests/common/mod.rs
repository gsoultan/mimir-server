// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What the integration tests share: the Rust server under test with
//! nothing behind it, calls to it, and rows written the way the Go server
//! writes them. Each test file takes what it needs.

#![allow(
    dead_code,
    unused_imports,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic
)]

pub use std::net::SocketAddr;
pub use std::rc::Rc;
pub use std::sync::atomic::{AtomicU64, Ordering};
pub use std::sync::mpsc;
pub use std::sync::Arc;
pub use std::thread::JoinHandle;
pub use std::time::Duration;

pub use chrono::{DateTime, Utc};
pub use kakarot::grpcx;
pub use kinetio_http::client::Client;
pub use kinetio_http::grpc::Routes;
pub use kinetio_http::{serve_on, Config, Shutdown, StatusCode};
pub use mimir_server::accounts::service::Accounts;
pub use mimir_server::auth::{agent_hash, device, hash_token, Guard};
pub use mimir_server::benchmarks::{self, service::Benchmarks};
pub use mimir_server::connections::{self, service::Connections};
pub use mimir_server::datasets::{self, service::Datasets};
pub use mimir_server::db::Database;
pub use mimir_server::documents::{self, service::Documents};
pub use mimir_server::downloads::{self, Downloads};
pub use mimir_server::front::Front;
pub use mimir_server::health;
pub use mimir_server::limits;
pub use mimir_server::models::{self, Models};
pub use mimir_server::proxies::Proxies;
pub use mimir_server::quality;
pub use mimir_server::scorings::{self, service::Scorings};
pub use mimir_server::secret::SecretBox;
pub use mimir_server::seen::Changes;
pub use mimir_server::settings::{self, service::Settings};
pub use mimir_server::solutions::{self, service::Solutions};
pub use mimir_server::templates::{self, service::Templates};
pub use mimir_server::ui::Ui;
pub use mimir_server::uploads;
pub use mimir_server::usage;
pub use mimir_server::visits::{self, service::Visits};
pub use mimir_server::webhooks::{self, service::Webhooks};
pub use mimir_server::{password, totp};
pub use mimir_store as tables;
pub use stormbreaker::driver::postgres::PgDb;
pub use stormbreaker::{Crud, Model};

kakarot::grpc_service!(pub PredictService = "mimir.v1.PredictService");

/// The key the server under test seals authenticator keys with.
pub const KEY: [u8; 32] = [5; 32];

pub const CHROME: &str =
    "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 Chrome/120.0 Safari/537.36";

pub struct Running {
    pub addr: SocketAddr,
    pub shutdown: Shutdown,
    pub thread: Option<JoinHandle<()>>,
}

impl Drop for Running {
    fn drop(&mut self) {
        self.shutdown.shutdown();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// The database the tests run against.
pub fn url_of_test() -> String {
    std::env::var("MIMIR_TEST_DATABASE_URL").unwrap_or_default()
}

/// Waits until the server under test has noticed a change to people or the
/// security policy made behind its back, as another server makes them.
pub fn noticed() {
    std::thread::sleep(mimir_server::seen::KEEP + Duration::from_millis(50));
}

/// The data folder the test server reads files from.
pub fn test_data() -> std::path::PathBuf {
    std::env::temp_dir().join("mimir-rs-data")
}

/// The meter the servers under test count with, so a test can count too.
pub static METER: std::sync::LazyLock<Arc<usage::Meter>> =
    std::sync::LazyLock::new(usage::Meter::new);

/// The answers the servers under test keep, likewise.
pub static ANSWERS: std::sync::LazyLock<Arc<quality::answers::Answers>> =
    std::sync::LazyLock::new(quality::answers::Answers::new);

/// The queue the servers under test wake when a scoring waits. No runner
/// listens to it unless a test starts one.
pub static SCORINGS: std::sync::LazyLock<mimir_server::background::Queue> =
    std::sync::LazyLock::new(mimir_server::background::Queue::new);

/// The uploads the servers under test keep, of up to three megabytes.
pub static UPLOADS: std::sync::LazyLock<Arc<downloads::upload::Uploads>> =
    std::sync::LazyLock::new(|| {
        std::fs::create_dir_all(test_data().join("models")).unwrap();
        downloads::upload::Uploads::new(&test_data().display().to_string(), 3 << 20)
    });

/// The Rust server with nothing behind it: only what it serves answers.
pub fn server(url: String) -> Running {
    let shutdown = Shutdown::new();
    let handle = shutdown.clone();
    let (tx, rx) = mpsc::channel();
    let thread = std::thread::spawn(move || {
        kinetio::Runtime::new().unwrap().block_on(async move {
            let listener = kinetio::net::TcpListener::bind("127.0.0.1:0").unwrap();
            tx.send(listener.local_addr().unwrap()).unwrap();
            let db = Database::new(Some(url));
            let proxies = Rc::new(Proxies::parse("").unwrap());
            let changes = Arc::new(Changes::default());
            let guard = Guard::new(db.clone(), proxies.clone(), changes.clone());
            let accounts = Accounts::new(db.clone(), db.clone(), Some(SecretBox::new(&KEY)));
            let hooks = Webhooks::new(
                db.clone(),
                accounts.recorder(),
                Some(SecretBox::new(&KEY)),
                false,
            )
            .service(&guard);
            let templates = Templates::new(db.clone(), accounts.recorder()).service(&guard);
            let saved = Connections::new(
                db.clone(),
                accounts.recorder(),
                Some(SecretBox::new(&KEY)),
                test_data().display().to_string(),
            )
            .service(&guard);
            let tables = Datasets::new(
                db.clone(),
                Some(SecretBox::new(&KEY)),
                test_data().display().to_string(),
                accounts.recorder(),
            );
            let sets = tables.service(&guard);
            let docs = Documents::new(
                db.clone(),
                accounts.recorder(),
                test_data().display().to_string(),
                true,
            )
            .service(&guard);
            let config = Settings::new(
                db.clone(),
                accounts.recorder(),
                Some(SecretBox::new(&KEY)),
                test_data().display().to_string(),
            );
            let benches = Benchmarks::new(
                db.clone(),
                test_data().display().to_string(),
                accounts.recorder(),
            )
            .service(&guard);
            let scored = Scorings::new(
                db.clone(),
                Some(SecretBox::new(&KEY)),
                test_data().display().to_string(),
                accounts.recorder(),
            );
            let scores = scored.service(&guard);
            scored.add_queue_calls(&scores, tables, SCORINGS.clone());
            let planned = Visits::new(
                db.clone(),
                Some(SecretBox::new(&KEY)),
                test_data().display().to_string(),
                accounts.recorder(),
            );
            let plans = planned.service(&guard);
            let solved = Solutions::new(
                db.clone(),
                Some(SecretBox::new(&KEY)),
                test_data().display().to_string(),
                accounts.recorder(),
            );
            let sols = solved.service(&guard);
            let trained = Models::new(
                db.clone(),
                test_data().display().to_string(),
                accounts.recorder(),
            );
            trained.add_dataset_calls(&sets);
            let model_calls = trained.service(&guard);
            quality::service::add_reviews(&model_calls, trained.clone(), ANSWERS.clone());
            let predict = grpcx::Service::<PredictService>::new(&[]);
            predict.intercept(guard.interceptor());
            quality::service::add_feedback(&predict, trained.clone(), ANSWERS.clone());
            let training = trained.training_service(&guard);
            let recorder = accounts.recorder();
            let accounts = accounts.services(&guard);
            let signin = config.services(&guard, &accounts);
            usage::service::add_calls(
                &accounts.settings,
                db.clone(),
                METER.clone(),
                recorder.clone(),
            );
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
            served.extend(["/mimir.v1.PredictService/SendFeedback".to_owned()]);
            // As main.rs builds them: each set reads messages up to Go's limit.
            let small = Routes::new()
                .max_message_size(limits::SMALL)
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
                .add_service(predict)
                .fallback(health::router(db, None));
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
            let local = Downloads::new(guard.clone(), scored, solved, planned)
                .uploads(UPLOADS.clone())
                .before(local);
            let front = Front::new(local, Ui::new("/nonexistent"), None, proxies)
                .serving(served)
                .plain(downloads::serves_with_uploads)
                .uploads(uploads::Gate::new(uploads::DEFAULT_MAX_UPLOADS))
                .changes(changes);
            serve_on(listener, front, Config::default(), Some(handle))
                .await
                .unwrap();
        });
    });
    let addr = rx.recv_timeout(Duration::from_secs(10)).unwrap();
    Running {
        addr,
        shutdown,
        thread: Some(thread),
    }
}

/// A Connect JSON call: the status and the body.
pub fn call(
    addr: SocketAddr,
    method: &str,
    body: &str,
    headers: &[(&str, &str)],
) -> (StatusCode, String) {
    let (status, body, _) = call_full(addr, method, body, headers);
    (status, body)
}

/// A Connect JSON call: the status, the body and the cookies set.
pub fn call_full(
    addr: SocketAddr,
    method: &str,
    body: &str,
    headers: &[(&str, &str)],
) -> (StatusCode, String, Vec<String>) {
    let url = format!("http://{addr}/mimir.v1.{method}");
    let body = body.to_owned();
    let headers: Vec<(String, String)> = headers
        .iter()
        .map(|(n, v)| ((*n).to_owned(), (*v).to_owned()))
        .collect();
    kinetio::Runtime::new().unwrap().block_on(async move {
        let mut req = Client::new()
            .post(&url)
            .header("content-type", "application/json")
            .body(body.into_bytes());
        for (n, v) in &headers {
            req = req.header(n, v);
        }
        let res = req.send().await.unwrap();
        let cookies = res
            .headers()
            .iter()
            .filter(|(n, _)| n.eq_ignore_ascii_case("set-cookie"))
            .map(|(_, v)| v.to_owned())
            .collect();
        (
            res.status(),
            res.text().unwrap_or_default().to_owned(),
            cookies,
        )
    })
}

/// An answer to a plain HTTP call.
pub struct Got {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Got {
    pub fn header(&self, name: &str) -> &str {
        self.headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map_or("", |(_, v)| v)
    }

    pub fn text(&self) -> &str {
        std::str::from_utf8(&self.body).unwrap()
    }
}

/// A plain HTTP call.
pub fn http(
    addr: SocketAddr,
    method: kinetio_http::Method,
    path: &str,
    body: &[u8],
    headers: &[(&str, &str)],
) -> Got {
    let url = format!("http://{addr}{path}");
    kinetio::Runtime::new().unwrap().block_on(async move {
        let client = Client::builder().max_response_size(64 << 20).build();
        let mut req = client.request(method, &url).body(body.to_vec());
        for (n, v) in headers {
            req = req.header(n, v);
        }
        let res = req.send().await.unwrap();
        Got {
            status: res.status().as_u16(),
            headers: res
                .headers()
                .iter()
                .map(|(n, v)| (n.to_owned(), v.to_owned()))
                .collect(),
            body: res.into_body(),
        }
    })
}

pub static NEXT: AtomicU64 = AtomicU64::new(1);

/// One test at a time: one of them changes the server-wide two-step
/// policy for a moment, which would trip the others.
pub static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

pub fn serial() -> std::sync::MutexGuard<'static, ()> {
    SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// A fresh UUID-shaped id, so runs and tests never meet.
pub fn id() -> String {
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let t = u64::try_from(Utc::now().timestamp_nanos_opt().unwrap()).unwrap();
    format!(
        "{:08x}-{:04x}-7{:03x}-8{:03x}-{:012x}",
        (t >> 32) as u32,
        (t >> 16) & 0xffff,
        t & 0xfff,
        n & 0xfff,
        std::process::id() as u64 * 4096 + n
    )
}

pub fn at(s: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(s).unwrap().with_timezone(&Utc)
}

pub fn user(db: &PgDb, team: &str, email: &str, role: i32, totp: &str) -> tables::User {
    let mut u = tables::User {
        id: id(),
        email: email.into(),
        name: email.split('@').next().unwrap().into(),
        password_hash: "x".into(),
        role,
        all_models: role >= 3,
        disabled: false,
        create_time: at("2026-01-02T03:04:05.678Z"),
        last_sign_in: None,
        totp_secret: totp.into(),
        totp_pending: String::new(),
        totp_last_step: 0,
        team_id: Some(team.into()),
    };
    u.insert(db).unwrap();
    u
}

/// A session for `u` from Chrome, and its cookie.
pub fn session(db: &PgDb, u: &tables::User) -> (tables::Session, String) {
    let token = format!("tok-{}", id());
    let now = Utc::now();
    let mut s = tables::Session {
        id: id(),
        token_hash: hash_token(&token),
        user_id: u.id.clone(),
        agent_hash: agent_hash(&device(CHROME)),
        device: device(CHROME),
        ip: "127.0.0.1".into(),
        pending: false,
        create_time: now,
        last_seen: now - chrono::Duration::minutes(5),
        expire_time: now + chrono::Duration::days(30),
    };
    s.insert(db).unwrap();
    (s, format!("mimir_session={token}"))
}

/// The `name=value` of the session cookie a response set.
pub fn session_cookie(cookies: &[String]) -> String {
    let c = cookies
        .iter()
        .find(|c| c.starts_with("mimir_session=") && !c.starts_with("mimir_session=;"))
        .unwrap_or_else(|| panic!("no session cookie in {cookies:?}"));
    c.split(';').next().unwrap().to_owned()
}

/// A JSON string field of a body, crudely.
pub fn field<'a>(body: &'a str, name: &str) -> &'a str {
    let key = format!(r#""{name}":""#);
    let i = body
        .find(&key)
        .unwrap_or_else(|| panic!("no {name} in {body}"))
        + key.len();
    &body[i..i + body[i..].find('"').unwrap()]
}

pub fn now_code(secret: &str) -> String {
    totp::code(secret, totp::step_of(Utc::now().timestamp())).unwrap()
}

/// `url` with another database name.
pub fn with_database(url: &str, name: &str) -> String {
    let (base, query) = url.split_once('?').unwrap_or((url, ""));
    let (server, _) = base.rsplit_once('/').unwrap();
    if query.is_empty() {
        format!("{server}/{name}")
    } else {
        format!("{server}/{name}?{query}")
    }
}

pub fn dataset(team: &str, name: &str, kind: i32, at: &str) -> tables::Dataset {
    tables::Dataset {
        id: id(),
        name: name.into(),
        kind,
        rows: 3,
        features: vec!["age".into()],
        labels: vec!["no".into(), "yes".into()],
        input_shape: vec![1],
        target: "churned".into(),
        size_bytes: 30,
        create_time: self::at(at),
        driver: String::new(),
        dsn: String::new(),
        source_query: String::new(),
        refresh_time: None,
        team_id: Some(team.into()),
        columns: serde_json::json!([{"name":"age","kind":"number","fill":40.5,"max":60,"reads":"usual"}]),
        number_target: false,
        skipped: 0,
        made_from: String::new(),
        connection_id: String::new(),
        version_of: String::new(),
        forecast_id: String::new(),
        sample: serde_json::json!({}),
        fixes: serde_json::json!([]),
    }
}

pub fn run_on(team: &str, dataset: &str, status: i32) -> tables::TrainingJob {
    tables::TrainingJob {
        id: id(),
        name: "nightly".into(),
        description: String::new(),
        architecture: "table-forest".into(),
        dataset_id: dataset.into(),
        epochs: 1,
        batch_size: 32,
        learning_rate: 0.005,
        hold_out: 0.2,
        status,
        error: String::new(),
        epoch: 0,
        step: 0,
        steps_per_epoch: 0,
        history: serde_json::json!([]),
        model_id: String::new(),
        worker: String::new(),
        created_by: String::new(),
        create_time: at("2026-03-01T00:00:00Z"),
        start_time: None,
        end_time: None,
        repeat_seconds: 0,
        next_run: None,
        parent_id: String::new(),
        base_model_id: String::new(),
        note: String::new(),
        team_id: Some(team.into()),
        run_on: String::new(),
        layers: String::new(),
        min_new_rows: 0,
        trained_rows: 0,
        check_time: None,
        check_note: String::new(),
        report: serde_json::json!({}),
        start_from: String::new(),
        balance: false,
        rules: String::new(),
        groups: 0,
        study_of: String::new(),
        also: String::new(),
        days_off: serde_json::json!([]),
        workers: 0,
        fresh: false,
        forecast_id: String::new(),
        learn_all: false,
    }
}

/// A model a run taught, answering with version `version`.
pub fn model(team: &str, name: &str, job: &str, version: &str) -> tables::MlModel {
    tables::MlModel {
        id: id(),
        name: name.into(),
        description: String::new(),
        architecture: "table-forest".into(),
        size_bytes: 11,
        sha256: "ab".repeat(32),
        create_time: at("2026-03-01T00:00:00Z"),
        update_time: at("2026-03-02T00:00:00Z"),
        input_shape: vec![1],
        labels: vec!["no".into(), "yes".into()],
        features: vec!["age".into()],
        job_id: job.into(),
        accuracy: 0.9,
        team_id: Some(team.into()),
        worker_id: String::new(),
        columns: serde_json::json!([{"name":"age","kind":"number","fill":40.5,"max":60,"reads":"usual"}]),
        instructions: String::new(),
        temperature: 0.7,
        max_tokens: 256,
        on_device: false,
        version_id: version.into(),
        base_model_id: String::new(),
        trial_version_id: String::new(),
        trial_share: 0,
        trial_shadow: false,
        trial_start: None,
        new_version_share: 0,
        renew_every_seconds: 0,
        renew_use: 0,
        renew_warned_for: None,
        cutoff_label: String::new(),
        cutoff_percent: 0,
        review_below: 0,
        retrain_on_alert: false,
    }
}

/// A fresh team.
pub fn team(db: &PgDb, name: &str) -> tables::Team {
    let mut t = tables::Team {
        id: id(),
        name: format!("{name} {}", id()),
        create_time: at("2026-01-01T00:00:00Z"),
    };
    t.insert(db).unwrap();
    t
}

pub fn json(body: &str) -> serde_json::Value {
    serde_json::from_str(body).unwrap_or_else(|e| panic!("{e}: {body}"))
}

/// The audit log's action, target and detail for a team, oldest first.
pub fn audits(db: &PgDb, team: &str) -> Vec<(String, String, String)> {
    let mut rows = tables::AuditEvent::query()
        .filter(tables::AuditEvent::TEAM_ID.eq(Some(team.to_owned())))
        .all(db)
        .unwrap();
    rows.sort_by(|a, b| a.time.cmp(&b.time).then(a.id.cmp(&b.id)));
    rows.into_iter()
        .map(|e| (e.action, e.target, e.detail))
        .collect()
}
