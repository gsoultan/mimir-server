// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What the tests about workers share: the server on several cores
//! taking workers, and this program as a worker, with small stand-ins for
//! what answers and teaches where the link is what's tested.

#![allow(
    dead_code,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::cast_precision_loss
)]

use std::collections::HashMap;
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use kinetio_http::grpc::Routes;
use kinetio_http::Server;
use mimir_api::mimir::v1 as pb;
use mimir_cluster::worker::{Answers, Model, Prediction, Progress, Run, Teaches, Unanswered};
use mimir_cluster::{Stop, Why};
use mimir_server::accounts::service::Accounts;
use mimir_server::auth::Guard;
use mimir_server::connections::{self, service::Connections};
use mimir_server::datasets::{self, service::Datasets};
use mimir_server::db::Database;
use mimir_server::front::Front;
use mimir_server::limits;
use mimir_server::models::{self, Models};
use mimir_server::proxies::Proxies;
use mimir_server::seen::Changes;
use mimir_server::training;
use mimir_server::ui::Ui;
use mimir_server::workers::{self, role, Shared, Workers};
use stormbreaker::Model as _;

use crate::common::*;

/// How many cores the server under test runs on.
pub const CORES: usize = 3;

/// The server, taking workers.
pub struct Console {
    pub addr: SocketAddr,
    pub machines: Shared,
    pub data: PathBuf,
    stop: Shutdown,
    thread: Option<JoinHandle<()>>,
}

impl Drop for Console {
    fn drop(&mut self) {
        self.stop.shutdown();
        self.machines.close();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        let _ = std::fs::remove_dir_all(&self.data);
    }
}

/// A port nothing listens on now.
pub fn free_port() -> u16 {
    let taken = TcpListener::bind("127.0.0.1:0").unwrap();
    taken.local_addr().unwrap().port()
}

/// The name of another database beside the test one. It starts with that
/// one's, so tests run from other checkouts at the same time don't share it.
pub fn beside(url: &str, what: &str) -> String {
    let (base, _) = url.split_once('?').unwrap_or((url, ""));
    let (_, own) = base.rsplit_once('/').unwrap();
    format!("{own}_{what}")
}

/// Waits until something listens at `addr`.
pub fn listens(addr: SocketAddr) {
    until("a listener", || TcpStream::connect(addr).is_ok());
}

/// Waits until `f` holds, but not for ever.
pub fn until(what: &str, mut f: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(60);
    while !f() {
        assert!(Instant::now() < end, "still waiting for {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// A new folder of this test's own.
pub fn folder(name: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!("mimir-workers-{name}-{}", id()));
    std::fs::create_dir_all(&path).unwrap();
    path
}

/// The part of a server the calls about workers are made of, on one core.
pub fn workers_on(url: &str, machines: &Shared, data: &Path) -> Workers {
    let db = Database::new(Some(url.to_owned()));
    let accounts = Accounts::new(db.clone(), db.clone(), Some(SecretBox::new(&KEY)));
    Workers::new(
        machines.clone(),
        db.clone(),
        db,
        accounts.recorder(),
        Some(SecretBox::new(&KEY)),
        Rc::new(Proxies::parse("").unwrap()),
        &data.display().to_string(),
    )
}

impl Console {
    /// Starts it as main.rs does, believing `proxies`. The program it
    /// hands out is the file `program` in its data folder.
    pub fn start(url: &str, options: workers::Options, proxies: &str) -> Console {
        let machines = Shared::new(options);
        let data = folder("console");
        let addr = SocketAddr::from(([127, 0, 0, 1], free_port()));
        let stop = Shutdown::new();
        let server = Server::bind(addr)
            .unwrap()
            .workers(CORES)
            .with_shutdown(stop.clone());
        let proxies = Proxies::parse(proxies).unwrap();
        let (url, shared, folder) = (url.to_owned(), machines.clone(), data.clone());
        let thread = std::thread::spawn(move || {
            let changes = Arc::new(Changes::default());
            server
                .serve(|_| front(&url, &shared, &proxies, &folder, &changes))
                .unwrap();
        });
        listens(addr);
        Console {
            addr,
            machines,
            data,
            stop,
            thread: Some(thread),
        }
    }

    pub fn url(&self) -> String {
        format!("http://{}", self.addr)
    }

    pub fn is_online(&self, id: &str) -> bool {
        self.machines.pool().online(id)
    }

    /// Writes the weights a model answers with where the server keeps them, and
    /// others under the model's own name.
    pub fn keep_weights(&self, m: &tables::MlModel, weights: &[u8]) {
        let models = self.data.join("models");
        std::fs::create_dir_all(models.join("versions")).unwrap();
        std::fs::write(models.join(format!("{}.mim", m.id)), "another's").unwrap();
        let version = format!("versions/{}.mim", m.version_id);
        std::fs::write(models.join(version), weights).unwrap();
    }
}

/// One core of the server: only the services these tests call.
fn front(
    url: &str,
    machines: &Shared,
    proxies: &Proxies,
    data: &Path,
    changes: &Arc<Changes>,
) -> impl kinetio_http::Service {
    let db = Database::new(Some(url.to_owned()));
    let proxies = Rc::new(proxies.clone());
    let guard = Guard::new(db.clone(), proxies.clone(), changes.clone());
    let accounts = Accounts::new(db.clone(), db.clone(), Some(SecretBox::new(&KEY)));
    let folder = data.display().to_string();
    let fleet = Workers::new(
        machines.clone(),
        db.clone(),
        db.clone(),
        accounts.recorder(),
        Some(SecretBox::new(&KEY)),
        proxies.clone(),
        &folder,
    );
    let saved = Connections::new(
        db.clone(),
        accounts.recorder(),
        Some(SecretBox::new(&KEY)),
        folder.clone(),
    )
    .service(&guard);
    let sets = Datasets::new(
        db.clone(),
        Some(SecretBox::new(&KEY)),
        folder.clone(),
        accounts.recorder(),
    )
    .service(&guard);
    let model_calls = Models::new(db, folder, accounts.recorder()).service(&guard);
    fleet.add_model_calls(&model_calls);
    workers::remote::through(machines.pool());
    let links = fleet.service(&guard);
    let mut served = connections::service::paths(&saved);
    served.extend(datasets::service::paths(&sets));
    served.extend(models::service::paths(&model_calls));
    served.extend(workers::paths(&links));
    let small = Routes::new()
        .max_message_size(limits::SMALL)
        .add_service(saved);
    let large = Routes::new()
        .max_message_size(limits::LARGE)
        .add_service(sets)
        .add_service(model_calls)
        .add_service(links);
    let local = limits::Split::new(&limits::LARGE_SERVICES, large, small);
    let local = fleet
        .program_before(local)
        .with_file(data.join("mimir-server"));
    Front::new(local, Ui::new("/nonexistent"), proxies)
        .serving(served)
        .changes(changes.clone())
}

/// This program as a worker, on a thread of its own.
pub struct Machine {
    pub data: PathBuf,
    stop: Stop,
    thread: Option<JoinHandle<Result<Why, String>>>,
}

impl Machine {
    /// Starts a worker that joins `server` with `token`.
    pub fn start<C>(server: &str, token: &str, crew: &Arc<C>) -> Machine
    where
        C: Answers + Teaches + 'static,
    {
        Machine::start_in(folder("worker"), server, token, crew)
    }

    /// Starts a worker that links with a WebSocket, as it does once HTTP/2
    /// is turned down on the way.
    pub fn start_over_socket<C>(server: &str, token: &str, crew: &Arc<C>) -> Machine
    where
        C: Answers + Teaches + 'static,
    {
        Machine::run(folder("worker"), server, token, crew, true)
    }

    /// The same, with the key and models of a data folder it had before.
    pub fn start_in<C>(data: PathBuf, server: &str, token: &str, crew: &Arc<C>) -> Machine
    where
        C: Answers + Teaches + 'static,
    {
        Machine::run(data, server, token, crew, false)
    }

    fn run<C>(data: PathBuf, server: &str, token: &str, crew: &Arc<C>, websocket: bool) -> Machine
    where
        C: Answers + Teaches + 'static,
    {
        let start = role::Start {
            websocket,
            server: server.to_owned(),
            token: token.to_owned(),
            tasks: "all".to_owned(),
            capacity: 4,
            data: data.clone(),
            version: "test".to_owned(),
            ..role::Start::default()
        };
        let stop = Stop::new();
        let (told, answers, teaches) = (stop.clone(), crew.clone(), crew.clone());
        let thread = std::thread::spawn(move || {
            kinetio::block_on(role::work(start, Some(answers), Some(teaches), &told))
        });
        Machine {
            data,
            stop,
            thread: Some(thread),
        }
    }

    /// Stops the worker and leaves its data folder.
    pub fn leave(mut self) -> PathBuf {
        self.stop.stop(Why::Asked);
        self.thread.take().unwrap().join().unwrap().unwrap();
        std::mem::take(&mut self.data)
    }
}

impl Drop for Machine {
    fn drop(&mut self) {
        self.stop.stop(Why::Asked);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        if !self.data.as_os_str().is_empty() {
            let _ = std::fs::remove_dir_all(&self.data);
        }
    }
}

/// Answers with the sum of the input and the size of the weights, and
/// teaches by handing back the weights it was given at the start. In a
/// group it averages its place in it with the others' first.
#[derive(Default)]
pub struct Crew {
    pub held: Mutex<HashMap<String, (String, usize)>>,
    pub loads: AtomicUsize,
    pub taught: Mutex<Vec<pb::TrainTask>>,
    /// The weights a run ends with, and how its model reads examples.
    pub weights: Vec<u8>,
    pub spec: Option<pb::ModelSpec>,
    /// What each group it was in agreed on.
    pub means: Mutex<Vec<Vec<f32>>>,
    /// The runs it was told to let go of.
    pub forgotten: Mutex<Vec<String>>,
}

impl Crew {
    pub fn holds(&self, model_id: &str) -> bool {
        self.held.lock().unwrap().contains_key(model_id)
    }
}

fn kinds() -> Vec<String> {
    ["table-mlp", "table-linear", "table-forest"]
        .map(str::to_owned)
        .to_vec()
}

impl Answers for Crew {
    fn architectures(&self) -> Vec<String> {
        kinds()
    }

    fn load(&self, model: &Model, weights: Vec<u8>) -> Result<(), String> {
        self.loads.fetch_add(1, Ordering::Relaxed);
        let held = (model.version.clone(), weights.len());
        self.held.lock().unwrap().insert(model.id.clone(), held);
        Ok(())
    }

    fn unload(&self, model: &Model) {
        self.held.lock().unwrap().remove(&model.id);
    }

    fn answer(&self, model: &Model, input: &[f32]) -> Result<Prediction, Unanswered> {
        let held = self.held.lock().unwrap().get(&model.id).cloned();
        let (_, size) = held
            .filter(|(version, _)| *version == model.version)
            .ok_or(Unanswered::NeedWeights)?;
        Ok(Prediction {
            output: vec![input.iter().sum(), size as f32],
            probabilities: vec![0.25, 0.75],
        })
    }
}

impl Teaches for Crew {
    fn architectures(&self) -> Vec<String> {
        kinds()
    }

    fn in_groups(&self) -> Vec<String> {
        vec!["table-mlp".to_owned()]
    }

    fn teach(&self, task: pb::TrainTask, run: &Run) -> Result<pb::TrainResult, String> {
        self.taught.lock().unwrap().push(task);
        if let Some(group) = run.group() {
            let mut mean = Vec::new();
            for _ in 0..20 {
                mean = group.mean(vec![group.rank as f32; 3], 1.0)?;
            }
            self.means.lock().unwrap().push(mean);
        }
        for epoch in 1..=2 {
            run.progress(Progress {
                epoch,
                step: 1,
                steps: 1,
                ..Progress::default()
            });
        }
        Ok(pb::TrainResult {
            weights: self.weights.clone(),
            spec: self.spec.clone(),
            fresh: true,
            ..pb::TrainResult::default()
        })
    }

    fn forget(&self, job_id: &str) {
        self.forgotten.lock().unwrap().push(job_id.to_owned());
    }
}

/// A team with an owner, an editor and a viewer signed in.
pub struct People {
    pub db: PgDb,
    pub team: String,
    pub suffix: String,
    pub owner: String,
    pub editor: String,
    pub viewer: String,
}

impl People {
    pub fn new(url: &str) -> People {
        let db = PgDb::connect(url).unwrap();
        let suffix = id();
        let mut team = tables::Team {
            id: id(),
            name: format!("Workers {suffix}"),
            create_time: at("2026-01-01T00:00:00Z"),
        };
        team.insert(&db).unwrap();
        let cookie = |role| {
            let mail = format!("w{role}-{suffix}@example.com");
            session(&db, &user(&db, &team.id, &mail, role, "")).1
        };
        let (owner, editor, viewer) = (cookie(4), cookie(2), cookie(1));
        People {
            team: team.id.clone(),
            db,
            suffix,
            owner,
            editor,
            viewer,
        }
    }

    /// What the audit log says of `target`, oldest first.
    pub fn audit(&self, target: &str) -> Vec<(String, String, String)> {
        tables::AuditEvent::query()
            .filter(tables::AuditEvent::TARGET.eq(target.to_owned()))
            .order_by(tables::AuditEvent::ID.asc())
            .all(&self.db)
            .unwrap()
            .into_iter()
            .map(|e| (e.actor, e.action, e.detail))
            .collect()
    }

    /// A model of the team's, as an upload leaves it.
    pub fn model(&self, name: &str, architecture: &str) -> tables::MlModel {
        let now = at("2026-03-01T00:00:00Z");
        let mut m = tables::MlModel {
            piece: 0,
            shown: 0,
            id: id(),
            name: name.into(),
            description: String::new(),
            architecture: architecture.into(),
            size_bytes: 10,
            sha256: "0".repeat(64),
            create_time: now,
            update_time: now,
            input_shape: vec![2],
            labels: vec!["no".into(), "yes".into()],
            features: vec!["age".into(), "height".into()],
            job_id: String::new(),
            accuracy: 0.0,
            team_id: Some(self.team.clone()),
            worker_id: String::new(),
            columns: serde_json::json!([]),
            instructions: String::new(),
            temperature: 0.0,
            max_tokens: 256,
            on_device: false,
            version_id: id(),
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
        };
        m.insert(&self.db).unwrap();
        m
    }
}

/// A Connect JSON call as the holder of `cookie`.
pub fn ask(addr: SocketAddr, cookie: &str, method: &str, body: &str) -> (u16, serde_json::Value) {
    let headers = [("cookie", cookie), ("user-agent", CHROME)];
    let (status, body) = call(addr, method, body, &headers);
    let body = serde_json::from_str(&body).unwrap_or(serde_json::Value::String(body));
    (status.as_u16(), body)
}

/// The same, for a call that has to be answered.
pub fn answered(addr: SocketAddr, cookie: &str, method: &str, body: &str) -> serde_json::Value {
    let (status, body) = ask(addr, cookie, method, body);
    assert_eq!(status, 200, "{method}: {body}");
    body
}

/// Registers a worker: its id and its token.
pub fn register(addr: SocketAddr, cookie: &str, name: &str) -> (String, String) {
    let body = serde_json::json!({ "name": name }).to_string();
    let made = answered(addr, cookie, "WorkerService/CreateWorker", &body);
    let text = |v: &serde_json::Value| v.as_str().unwrap().to_owned();
    (text(&made["worker"]["id"]), text(&made["token"]))
}

/// People who buy when they are older than forty.
pub fn buyers_table() -> String {
    let mut csv = "age,height,bought\n".to_owned();
    for n in 0..240u32 {
        let age = 20 + n * 7 % 41;
        let height = 150 + n * 13 % 47;
        let bought = if age > 40 { "yes" } else { "no" };
        csv.push_str(&format!("{age},{height},{bought}\n"));
    }
    csv
}

/// The workers of `console`, as the queue of runs hands runs to them.
pub struct Queue {
    pub crew: training::crew::Crew,
    store: Option<JoinHandle<()>>,
}

impl Queue {
    pub fn of(console: &Console, url: &str) -> Queue {
        let data = console.data.display().to_string();
        let shared = mimir_server::app::Shared::new(Some(url.to_owned()), &data);
        let teacher = shared.teacher.clone();
        let (side, store) = training::side::Side::start(shared).unwrap();
        Queue {
            crew: training::crew::Crew {
                pool: console.machines.pool().clone(),
                side: Arc::new(side),
                teacher,
            },
            store: Some(store),
        }
    }
}

impl Drop for Queue {
    fn drop(&mut self) {
        self.crew.side.end();
        if let Some(store) = self.store.take() {
            let _ = store.join();
        }
    }
}

/// Follows a run of the queue: what it heard, and whether to stop at the
/// first word.
#[derive(Default)]
pub struct Listener {
    pub heard: Mutex<Vec<(usize, usize)>>,
    pub impatient: bool,
}

impl mimir_training::Follow for Listener {
    fn progress(&self, epoch: usize, _: usize, _: usize, history: &[mimir_training::Epoch]) {
        self.heard.lock().unwrap().push((epoch, history.len()));
    }

    fn stopped(&self) -> bool {
        self.impatient && !self.heard.lock().unwrap().is_empty()
    }
}

/// A run of the queue on [`buyers_table`], as its runner describes it.
pub fn queued<'a>(
    arch: &'a mimir_arch::Architecture,
    source: &'a mimir_training::Source,
    epochs: usize,
) -> mimir_training::Task<'a> {
    mimir_training::Task {
        arch,
        source,
        settings: mimir_training::Settings {
            epochs,
            batch_size: 16,
            learning_rate: 0.01,
            hold_out: 0.2,
            ..mimir_training::Settings::default()
        },
        history: Vec::new(),
        checkpoints: None,
        base: None,
        ready: None,
        group: None,
    }
}

/// [`buyers_table`] as the queue hands it over, asking for `target`.
pub fn examples(target: &str) -> mimir_training::Source {
    mimir_training::Source {
        kind: mimir_training::DatasetKind::Table,
        file: buyers_table().into_bytes(),
        target: target.to_owned(),
        ..mimir_training::Source::default()
    }
}

/// Asks a worker whether someone of this age buys, with a model a run of
/// the queue made.
pub fn buys(
    pool: &mimir_cluster::Pool,
    architecture: &str,
    made: &mimir_training::Outcome,
    age: f32,
) -> String {
    let shape: Vec<i64> = made.spec.input_shape.iter().map(|&n| n as i64).collect();
    let version = format!("{architecture} {}", made.weights.len());
    let question = mimir_cluster::Question {
        model_id: architecture,
        version: &version,
        worker_id: "",
        architecture,
        input_shape: &shape,
        labels: &made.spec.labels,
        input: &[age, 170.0],
    };
    let deadline = Instant::now() + Duration::from_secs(30);
    let weights = async || Ok(made.weights.clone());
    let answer = kinetio::block_on(pool.predict(&question, deadline, weights));
    let chances = answer.unwrap().expect("no worker for it").probabilities;
    assert!((chances.iter().sum::<f32>() - 1.0).abs() < 1e-3);
    made.spec.labels[usize::from(chances[1] > chances[0])].clone()
}
