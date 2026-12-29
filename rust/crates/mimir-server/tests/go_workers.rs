// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The worker link with the Go program at one end and this one at the
//! other: Go workers at a Rust server, and a Rust worker at a Go server.
//!
//! Needs MIMIR_GO_SERVER, the path of a built Go mimir-server, and
//! MIMIR_TEST_DATABASE_URL; without them the tests say so and pass. The Go
//! server gets a database of its own beside the test one, and every
//! program started here is stopped again.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::cast_precision_loss
)]

mod common;
mod machines;

use std::collections::HashMap;
use std::fs::File;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::Instant;

use common::*;
use machines::*;
use mimir_api::mimir::v1 as pb;
use mimir_cluster::{Failed, Guard, Pool, Question, Split, Stop, Trained, Why};
use mimir_server::workers::builtin::Builtin;
use mimir_server::workers::teachers::Teachers;
use mimir_server::workers::Options;
use mimir_training::Workers as _;

/// The Go server's own database.
const GO_DATABASE: &str = "mimir_workers_go";

/// The Go program and the test database, or a word on what is missing.
fn both() -> Option<(String, String)> {
    let go = std::env::var("MIMIR_GO_SERVER").ok();
    let url = std::env::var("MIMIR_TEST_DATABASE_URL").ok();
    let both = go.zip(url);
    if both.is_none() {
        eprintln!("MIMIR_GO_SERVER or MIMIR_TEST_DATABASE_URL is not set; skipping");
    }
    both
}

/// A Go mimir-server, stopped when dropped.
struct Go {
    child: Child,
    data: PathBuf,
}

impl Go {
    /// Starts `program` with a data folder and these flags. What it says
    /// goes to a file in the folder.
    fn start(program: &str, data: PathBuf, flags: &[&str]) -> Go {
        let log = File::create(data.join("log")).unwrap();
        let child = Command::new(program)
            .args(flags)
            .arg("-data")
            .arg(&data)
            .env_remove("MIMIR_DATABASE_URL")
            .stdin(Stdio::null())
            .stdout(log.try_clone().unwrap())
            .stderr(log)
            .spawn()
            .unwrap();
        Go { child, data }
    }

    fn worker(program: &str, server: &str, token: &str) -> Go {
        let flags = ["-role", "worker", "-server", server, "-token", token];
        let more = ["-capacity", "2", "-tasks", "all"];
        Go::start(program, folder("go"), &[&flags[..], &more].concat())
    }

    /// Ends it at once, as a machine that loses its power.
    fn vanish(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for Go {
    fn drop(&mut self) {
        self.vanish();
        if std::thread::panicking() {
            let log = std::fs::read_to_string(self.data.join("log"));
            eprintln!("--- Go said ---\n{}", log.unwrap_or_default());
        }
        let _ = std::fs::remove_dir_all(&self.data);
    }
}

fn task(epochs: i32) -> pb::TrainTask {
    pb::TrainTask {
        job_id: "019b0000-0000-7000-8000-000000000001".to_owned(),
        architecture: "table-mlp".to_owned(),
        settings: Some(pb::TrainingSettings {
            epochs,
            batch_size: 16,
            learning_rate: 0.01,
            hold_out: 0.2,
            ..pb::TrainingSettings::default()
        }),
        dataset_kind: pb::DatasetKind::Table,
        csv: buyers_table().into_bytes(),
        target: "bought".to_owned(),
        ..pb::TrainTask::default()
    }
}

/// Asks a taught model whether someone buys, at the place `worker_id`.
fn chances(pool: &Pool, taught: &pb::TrainResult, version: &str, age: f32) -> Vec<f32> {
    let spec = taught.spec.as_ref().unwrap();
    let trace = HashMap::new();
    let question = Question {
        model_id: "019b0000-0000-7000-8000-000000000002",
        version,
        worker_id: "",
        architecture: "table-mlp",
        input_shape: &spec.input_shape,
        labels: &spec.labels,
        input: &[age, 170.0],
        trace: &trace,
    };
    let deadline = Instant::now() + Duration::from_secs(30);
    let weights = async || Ok(taught.weights.clone());
    let answer = kinetio::block_on(pool.predict(&question, deadline, weights));
    let answer = answer.unwrap().expect("no worker for it");
    assert_eq!(answer.output.len(), 2);
    answer.probabilities
}

/// The likelier of a taught model's answers.
fn answer(taught: &pb::TrainResult, chances: &[f32]) -> String {
    let labels = &taught.spec.as_ref().unwrap().labels;
    let likelier = usize::from(chances[1] > chances[0]);
    labels[likelier].clone()
}

fn train(pool: &Pool, epochs: i32, stop: &Stop) -> (Result<Trained, Failed>, Vec<i32>) {
    let mut heard = Vec::new();
    let taught = kinetio::block_on(pool.train("", task(epochs), stop, |p| {
        heard.push(p.epoch);
        if epochs > 1000 {
            stop.stop(Why::Asked);
        }
    }));
    (taught.map(|t| t.expect("no worker for it")), heard)
}

#[test]
fn go_workers_work_for_this_server() {
    let Some((program, url)) = both() else { return };
    let _one_at_a_time = serial();
    let p = People::new(&url);
    let console = Console::start(&url, Options::default(), "");
    let (a, pool) = (console.addr, console.machines.pool());
    let names = ["One", "Two"].map(|n| format!("Go {n} {}", p.suffix));
    let [(one, token), (two, other)] = names.each_ref().map(|n| register(a, &p.owner, n));
    let mut first = Go::worker(&program, &console.url(), &token);
    until("the Go worker", || console.is_online(&one));

    let page = |id: &str| {
        let body = format!(r#"{{"id":"{id}"}}"#);
        answered(a, &p.owner, "WorkerService/GetWorker", &body)
    };
    let shown = page(&one);
    let w = &shown["worker"];
    assert_eq!((&w["trains"], &w["capacity"]), (&true.into(), &2.into()));
    assert_eq!(
        (&w["canReadData"], &w["security"]),
        (&true.into(), &"local".into())
    );
    assert!(w["architectures"].to_string().contains("table-mlp"));
    assert!(w["stats"].is_object());

    // It teaches, and answers with what it made.
    let (taught, heard) = train(pool, 30, &Stop::new());
    let taught = taught.unwrap();
    assert_eq!(taught.worker, names[0]);
    // It stops early once more passes don't help.
    assert!((2..=30).contains(&taught.result.history.len()));
    assert!(heard.contains(&1), "{heard:?}");
    let model = &taught.result;
    let old = chances(pool, model, "1", 58.0);
    assert!((old.iter().sum::<f32>() - 1.0).abs() < 1e-3, "{old:?}");
    assert_eq!(answer(model, &old), "yes");
    assert_eq!(answer(model, &chances(pool, model, "1", 22.0)), "no");
    std::thread::scope(|threads| {
        for _ in 0..4 {
            threads.spawn(|| {
                for _ in 0..25 {
                    assert_eq!(chances(pool, model, "1", 58.0), old);
                }
            });
        }
    });
    // Stopped part way, it says so and is free again.
    let (stopped, _) = train(pool, 1_000_000, &Stop::new());
    assert_eq!(stopped.unwrap_err().error, mimir_cluster::Error::Stopped);
    // A mistake in the table comes back in its words.
    let mut broken = task(1);
    broken.target = "nothing".to_owned();
    let failed = kinetio::block_on(pool.train("", broken, &Stop::new(), |_| {}));
    let why = failed.unwrap_err().to_string();
    assert!(why.contains("nothing"), "{why}");

    // The queue's runs go to it too, and come back as it made them.
    let teachers = Teachers::new(pool.clone(), |_| None);
    let (source, listener) = (examples("bought"), Listener::default());
    for architecture in ["table-mlp", "table-forest"] {
        let kind = mimir_arch::lookup(architecture).unwrap();
        let run = teachers.train("job", &one, &queued(kind, &source, 30), &listener);
        let made = run.unwrap().1.unwrap();
        assert_eq!(made.report.as_ref().unwrap().kind, "class");
        assert_eq!(buys(pool, architecture, &made, 58.0), "yes");
        assert_eq!(buys(pool, architecture, &made, 22.0), "no");
    }
    assert!(!listener.heard.lock().unwrap().is_empty());

    // Two of them share one run.
    let second = Go::worker(&program, &console.url(), &other);
    until("the other Go worker", || console.is_online(&two));
    let split = Split { most: 2, least: 2 };
    let shared = kinetio::block_on(pool.train_group(split, task(30), &Stop::new(), |_| {}));
    let shared = shared.unwrap().expect("no group for it");
    assert!(names.iter().all(|n| shared.worker.contains(n.as_str())));
    let model = &shared.result;
    assert_eq!(answer(model, &chances(pool, model, "2", 58.0)), "yes");
    assert_eq!(answer(model, &chances(pool, model, "2", 22.0)), "no");
    drop(second);
    until("the other one's end", || !console.is_online(&two));

    // It reads the database beside it.
    let read = through_worker(a, &p.owner, &one, &url);
    let (status, body) = read("ListTables", "");
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["tables"][0]["name"], "customers");
    let query = r#","query":"select name, age from customers order by id""#;
    let (status, body) = read("PreviewQuery", query);
    assert_eq!((status, &body["rows"]), (200, &"25".into()), "{body}");
    assert_eq!(body["columns"][1]["kind"], "number");
    let (status, body) = read("CheckQuery", &format!(r#"{query},"target":"age""#));
    assert_eq!(status, 200, "{body}");
    let (status, body) = read("PreviewQuery", r#","query":"select * from nope""#);
    assert_eq!(status, 400);
    assert!(body["message"].as_str().unwrap().contains("relation"));

    // It vanishes in the middle of a run.
    let lost = std::thread::scope(|threads| {
        let run = threads.spawn(|| {
            let task = task(1_000_000);
            kinetio::block_on(pool.train("", task, &Stop::new(), |_| {}))
        });
        until("the run", || {
            pool.statuses().iter().any(|s| !s.tasks.is_empty())
        });
        first.vanish();
        run.join().unwrap().unwrap_err()
    });
    assert!(lost.error.is_lost(), "{lost}");
    until("it to be gone", || !console.is_online(&one));
    for id in [one, two] {
        let body = format!(r#"{{"id":"{id}"}}"#);
        answered(a, &p.owner, "WorkerService/DeleteWorker", &body);
    }
    drop(console);
    drop_outside(&url);
}

/// The name of a database only a worker is meant to reach.
const OUTSIDE: &str = "mimir_workers_beside";

fn drop_outside(url: &str) {
    let mut own = dbio_postgres::Conn::connect(url).unwrap();
    let gone = format!("DROP DATABASE IF EXISTS {OUTSIDE} WITH (FORCE)");
    own.batch_execute(&gone).unwrap();
}

/// Makes a database with one table and a connection read by worker `id`:
/// calls about that connection, with more of their JSON.
fn through_worker<'a>(
    a: SocketAddr,
    cookie: &'a str,
    id: &str,
    url: &str,
) -> impl Fn(&str, &str) -> (u16, serde_json::Value) + 'a {
    let mut own = dbio_postgres::Conn::connect(url).unwrap();
    drop_outside(url);
    own.batch_execute(&format!("CREATE DATABASE {OUTSIDE}"))
        .unwrap();
    let outside = with_database(url, OUTSIDE);
    dbio_postgres::Conn::connect(&outside)
        .unwrap()
        .batch_execute(
            "CREATE TABLE customers(id bigserial PRIMARY KEY, name text NOT NULL, age int);
             INSERT INTO customers(name, age) SELECT 'c' || g, g FROM generate_series(1, 25) g;",
        )
        .unwrap();
    let on = format!(r#"{{"id":"{id}","readData":true}}"#);
    answered(a, cookie, "WorkerService/SetWorkerReadData", &on);
    let body = serde_json::json!({
        "name": "Beside",
        "kind": "postgres",
        "settings": { "raw": true, "via": [id] },
        "secret": outside,
    });
    let made = answered(
        a,
        cookie,
        "ConnectionService/CreateConnection",
        &body.to_string(),
    );
    let saved = made["connection"]["id"].as_str().unwrap().to_owned();
    move |method, more| {
        let body = format!(r#"{{"connectionId":"{saved}"{more}}}"#);
        ask(a, cookie, &format!("ConnectionService/{method}"), &body)
    }
}

/// Weights the Go server takes for a model of [`buyers_table`]: a Go worker
/// teaches them.
fn taught_by_go(program: &str, url: &str) -> pb::TrainResult {
    let p = People::new(url);
    let console = Console::start(url, Options::default(), "");
    let name = format!("Go teacher {}", p.suffix);
    let (id, token) = register(console.addr, &p.owner, &name);
    let teacher = Go::worker(program, &console.url(), &token);
    until("the Go worker", || console.is_online(&id));
    let taught = train(console.machines.pool(), 3, &Stop::new()).0.unwrap();
    drop(teacher);
    let body = format!(r#"{{"id":"{id}"}}"#);
    answered(console.addr, &p.owner, "WorkerService/DeleteWorker", &body);
    taught.result
}

/// A Go server with a database of its own, which goes when it does.
struct GoServer {
    program: String,
    /// The test database, from where the server's own is made.
    url: String,
    addr: SocketAddr,
    more: &'static [&'static str],
    go: Option<Go>,
}

impl GoServer {
    fn start(program: &str, url: &str, more: &'static [&'static str]) -> GoServer {
        let mut server = GoServer {
            program: program.to_owned(),
            url: url.to_owned(),
            addr: SocketAddr::from(([127, 0, 0, 1], free_port())),
            more,
            go: None,
        };
        server.on_test_database(&format!(
            "DROP DATABASE IF EXISTS {GO_DATABASE} WITH (FORCE)"
        ));
        server.on_test_database(&format!("CREATE DATABASE {GO_DATABASE}"));
        server.run(folder("go-server"));
        server
    }

    fn on_test_database(&self, statement: &str) {
        let mut own = dbio_postgres::Conn::connect(&self.url).unwrap();
        own.batch_execute(statement).unwrap();
    }

    fn run(&mut self, data: PathBuf) {
        let (addr, url) = (self.addr.to_string(), self.database());
        let flags = ["-role", "console", "-addr", &addr, "-database-url", &url];
        let flags = [&flags[..], self.more].concat();
        self.go = Some(Go::start(&self.program, data, &flags));
        listens(self.addr);
    }

    fn database(&self) -> String {
        with_database(&self.url, GO_DATABASE)
    }

    /// Loses its power, and starts again on the same data.
    fn restart(&mut self) {
        let mut go = self.go.take().unwrap();
        go.vanish();
        let data = std::mem::replace(&mut go.data, folder("nothing"));
        drop(go);
        self.run(data);
    }
}

impl Drop for GoServer {
    fn drop(&mut self) {
        self.go = None;
        if !std::thread::panicking() {
            self.on_test_database(&format!(
                "DROP DATABASE IF EXISTS {GO_DATABASE} WITH (FORCE)"
            ));
        }
    }
}

/// What `id`'s page says of a worker.
fn shown(a: SocketAddr, p: &People, id: &str) -> serde_json::Value {
    let body = format!(r#"{{"id":"{id}"}}"#);
    answered(a, &p.owner, "WorkerService/GetWorker", &body)["worker"].clone()
}

/// Makes the examples of [`buyers_table`] a dataset: its id.
fn buyers(a: SocketAddr, p: &People) -> String {
    let body = serde_json::json!({
        "name": "Buyers",
        "kind": "DATASET_KIND_TABLE",
        "csv": base64(buyers_table().as_bytes()),
        "target": "bought",
    });
    let made = answered(
        a,
        &p.owner,
        "DatasetService/CreateDataset",
        &body.to_string(),
    );
    made["dataset"]["id"].as_str().unwrap().to_owned()
}

/// Starts a run on these examples and waits for its end.
fn taught(
    a: SocketAddr,
    p: &People,
    dataset: &str,
    architecture: &str,
    worker_id: &str,
    workers: i32,
) -> serde_json::Value {
    let body = serde_json::json!({
        "name": "Buyers",
        "architecture": architecture,
        "datasetId": dataset,
        "settings": { "epochs": 2, "batchSize": 16, "learningRate": 0.01, "holdOut": 0.2, "workers": workers },
        "workerId": worker_id,
    });
    let made = answered(a, &p.owner, "TrainingService/CreateJob", &body.to_string());
    let run = format!(r#"{{"id":{}}}"#, made["job"]["id"]);
    let job = || answered(a, &p.owner, "TrainingService/GetJob", &run)["job"].clone();
    until("the run to end", || {
        let status = job()["status"].clone();
        !["JOB_STATUS_QUEUED", "JOB_STATUS_RUNNING"].contains(&status.as_str().unwrap())
    });
    let done = job();
    assert_eq!(done["status"], "JOB_STATUS_SUCCEEDED", "{done}");
    done
}

#[test]
fn this_program_works_for_a_go_server() {
    let Some((program, url)) = both() else { return };
    let _one_at_a_time = serial();
    let made = taught_by_go(&program, &url);
    let crew = || {
        Arc::new(Crew {
            weights: made.weights.clone(),
            spec: made.spec.clone(),
            ..Crew::default()
        })
    };
    let mut server = GoServer::start(&program, &url, &[]);
    let (a, p) = (server.addr, People::new(&server.database()));
    let (id, token) = register(a, &p.owner, "Rust");
    let (first, address) = (crew(), format!("http://{a}"));
    let machine = Machine::start(&address, &token, &first);
    let online = |id: &str| shown(a, &p, id)["online"] == true;
    until("the Rust worker", || online(&id));
    let w = shown(a, &p, &id);
    assert_eq!(
        (&w["trains"], &w["version"]),
        (&true.into(), &"test".into())
    );
    assert!(
        w["stats"].is_object() && w["memoryBytes"].is_string(),
        "{w}"
    );

    // A run started at the Go server is taught here.
    let examples = buyers(a, &p);
    let done = taught(a, &p, &examples, "table-mlp", &id, 1);
    assert_eq!(done["worker"], "Rust");
    let asked = first.taught.lock().unwrap().remove(0);
    assert_eq!(asked.csv, buyers_table().as_bytes());
    assert_eq!((asked.target.as_str(), asked.columns.len()), ("bought", 2));
    assert_eq!(asked.settings.unwrap().epochs, 2);

    // And answered here: the weights came along at once.
    let model = done["modelId"].as_str().unwrap().to_owned();
    until("the weights", || first.holds(&model));
    let ask_model = || {
        let body = format!(r#"{{"modelId":"{model}","fields":{{"age":"58","height":"170"}}}}"#);
        answered(a, &p.owner, "PredictService/Predict", &body)
    };
    let said = ask_model();
    let size = made.weights.len();
    let values = &said["output"]["values"];
    assert_eq!(*values, serde_json::json!([228, size]), "{said}");
    assert_eq!(said["guesses"][0]["probability"], 0.75);
    assert_eq!(first.loads.load(Ordering::Relaxed), 1);

    // Two of them share a run, and agree on the mean of their places.
    let (other, token) = register(a, &p.owner, "Rust too");
    let second = crew();
    let helper = Machine::start(&address, &token, &second);
    until("the second worker", || online(&other));
    let done = taught(a, &p, &examples, "table-mlp", "", 2);
    let both = done["worker"].as_str().unwrap();
    assert!(both.contains("Rust too") && both.len() > 8, "{both}");
    for crew in [&first, &second] {
        assert_eq!(*crew.means.lock().unwrap(), [vec![0.5f32; 3]]);
    }
    drop(helper);
    until("the second one's leave", || !online(&other));

    // It reads the database beside it for the Go server.
    let read = through_worker(a, &p.owner, &id, &url);
    let (status, body) = read("ListTables", "");
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["tables"][0]["name"], "customers");
    let query = r#","query":"select name, age from customers order by id""#;
    let (status, body) = read("PreviewQuery", query);
    assert_eq!((status, &body["rows"]), (200, &"25".into()), "{body}");
    assert_eq!(body["sample"][1]["values"], serde_json::json!(["c2", "2"]));
    let (status, body) = read("CheckQuery", &format!(r#"{query},"target":"age""#));
    assert_eq!(status, 200, "{body}");
    let (status, body) = read("PreviewQuery", r#","query":"select * from nope""#);
    assert_eq!(status, 400);
    assert!(body["message"].as_str().unwrap().contains("relation"));

    // The server is lost and comes back: so does the worker, by itself.
    server.restart();
    until("the worker's return", || online(&id));
    assert_eq!(ask_model()["output"], said["output"]);
    // A model deleted there is let go here.
    let body = format!(r#"{{"id":"{model}"}}"#);
    answered(a, &p.owner, "ModelService/DeleteModel", &body);
    until("the model to be let go", || !first.holds(&model));
    drop(machine);
    until("the worker's leave", || !online(&id));

    // One that does the real work teaches models the Go server takes, and
    // answers with them.
    let (id, token) = register(a, &p.owner, "Rust at work");
    let own = folder("builtin");
    let real = Arc::new(Builtin::new(&own, Guard::default()));
    let machine = Machine::start(&address, &token, &real);
    until("the working one", || online(&id));
    for architecture in ["table-mlp", "table-linear", "table-forest"] {
        let done = taught(a, &p, &examples, architecture, &id, 1);
        assert_eq!(done["worker"], "Rust at work");
        let model = done["modelId"].as_str().unwrap();
        let buys = |age| {
            let body =
                format!(r#"{{"modelId":"{model}","fields":{{"age":"{age}","height":"170"}}}}"#);
            let said = answered(a, &p.owner, "PredictService/Predict", &body);
            said["guesses"][0]["label"].as_str().unwrap().to_owned()
        };
        assert_eq!((buys(58), buys(22)), ("yes".into(), "no".into()));
    }
    drop(machine);
    std::fs::remove_dir_all(own).unwrap();
    drop_outside(&url);
}

#[test]
fn a_worker_checks_the_go_servers_own_key() {
    let Some((program, url)) = both() else { return };
    let _one_at_a_time = serial();
    let server = GoServer::start(&program, &url, &["-tls-auto"]);
    let p = People::new(&server.database());
    let address = format!("https://{}", server.addr);
    let trusted = server.go.as_ref().unwrap().data.join("tls/console.crt");
    let call = |method: &str, body: &str| {
        let out = Command::new("curl")
            .args(["--silent", "--show-error", "--noproxy", "*", "--cacert"])
            .arg(&trusted)
            .args(["-A", CHROME, "-H", "content-type: application/json"])
            .args(["-H", &format!("cookie: __Host-{}", p.owner), "-d", body])
            .arg(format!("{address}/mimir.v1.WorkerService/{method}"))
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        let said = serde_json::from_str::<serde_json::Value>(&text);
        said.unwrap_or_else(|_| panic!("{text} {}", String::from_utf8_lossy(&out.stderr)))
    };
    let made = call("CreateWorker", r#"{"name":"Rust"}"#);
    let token = made["token"].as_str().unwrap();
    let (secret, _) = token.split_once('.').expect("no fingerprint");
    let id = &made["worker"]["id"];
    let page = || call("GetWorker", &format!(r#"{{"id":{id}}}"#))["worker"].clone();
    let crew = Arc::new(Crew::default());

    // Another server's fingerprint, or none for one nobody vouches for:
    // the worker doesn't give its token away.
    let wrong = format!("{secret}.{}", "A".repeat(43));
    let doubting = [&wrong, secret].map(|t| Machine::start(&address, t, &crew));
    std::thread::sleep(Duration::from_secs(1));
    let w = page();
    assert!(w.get("online").is_none() && w.get("keyFingerprint").is_none());
    drop(doubting);

    let machine = Machine::start(&address, token, &crew);
    until("the Rust worker", || page()["online"] == true);
    let w = page();
    assert_eq!(
        (&w["security"], &w["tlsVersion"]),
        (&"tls".into(), &"TLS 1.3".into())
    );
    drop(machine);
}

fn base64(bytes: &[u8]) -> String {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.encode(bytes)
}
