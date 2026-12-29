// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Tracing, as a collector sees it: the cases of internal/obs/trace_test.go,
//! and the program itself, sending the spans of a request, a prediction
//! and a training run to a collector of these tests. The last two need
//! MIMIR_TEST_DATABASE_URL; without it they say so and pass.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod process;
mod stub;

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use kinetio_http::protobuf::Message;
use kinetio_http::{Request, Response, Service, StatusCode};
use mimir_server::obs::metrics::Metrics;
use mimir_server::obs::watched::{Watched, Watching};
use mimir_trace::Settings;
use process::http::{serve, set_up, Client};
use process::{base, port, wait_until_up, Folder, Fresh, Program};
use serde_json::{json, Value};
use stub::Say;

/// What a caller sends to have its request be part of its trace.
const CALLER: &str = "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01";
const TRACE: &str = "4bf92f3577b34da6a3ce929d0e0e4736";

/// The messages of OTLP, as far as these tests read them.
#[derive(Message, Default)]
struct Export {
    #[proto(1)]
    processes: Vec<Process>,
}

#[derive(Message, Default)]
struct Process {
    #[proto(1)]
    resource: Resource,
    #[proto(2)]
    scopes: Vec<Scope>,
}

#[derive(Message, Default)]
struct Resource {
    #[proto(1)]
    attributes: Vec<Attribute>,
}

#[derive(Message, Default)]
struct Scope {
    #[proto(2)]
    spans: Vec<Sent>,
}

#[derive(Message, Default, Clone, Debug)]
struct Attribute {
    #[proto(1)]
    name: String,
    #[proto(2)]
    value: Any,
}

#[derive(Message, Default, Clone, Debug)]
struct Any {
    #[proto(1)]
    text: String,
    #[proto(3)]
    number: i64,
}

#[derive(Message, Default, Clone, Debug)]
struct Outcome {
    #[proto(2)]
    message: String,
    #[proto(3)]
    code: i32,
}

#[derive(Message, Default, Clone, Debug)]
struct Sent {
    #[proto(1)]
    trace: Vec<u8>,
    #[proto(2)]
    id: Vec<u8>,
    #[proto(4)]
    parent: Vec<u8>,
    #[proto(5)]
    name: String,
    #[proto(6)]
    kind: i32,
    #[proto(7, fixed)]
    start: u64,
    #[proto(8, fixed)]
    end: u64,
    #[proto(9)]
    attributes: Vec<Attribute>,
    #[proto(15)]
    outcome: Outcome,
}

fn hex(id: &[u8]) -> String {
    id.iter().map(|b| format!("{b:02x}")).collect()
}

fn attribute<'a>(all: &'a [Attribute], name: &str) -> &'a Any {
    let found = all.iter().find(|a| a.name == name);
    &found
        .unwrap_or_else(|| panic!("no {name} in {all:?}"))
        .value
}

impl Sent {
    fn text(&self, name: &str) -> &str {
        &attribute(&self.attributes, name).text
    }

    fn is_child_of(&self, parent: &Sent) -> bool {
        self.trace == parent.trace && self.parent == parent.id
    }
}

/// Each span of a message, with the service that sent it.
fn read(message: &[u8]) -> Vec<(String, Sent)> {
    let export = Export::decode(message).unwrap();
    let mut spans = Vec::new();
    for process in export.processes {
        let service = attribute(&process.resource.attributes, "service.name");
        let sent = process.scopes.into_iter().flat_map(|s| s.spans);
        spans.extend(sent.map(|span| (service.text.clone(), span)));
    }
    spans
}

/// Answers as a gateway whose worker is gone, once it asked the worker.
#[derive(Clone, Default)]
struct Gateway(Arc<Mutex<std::collections::HashMap<String, String>>>);

impl Service for Gateway {
    async fn call(&self, _: Request<'_>) -> Response {
        let ask = mimir_trace::start("worker predict", &[]);
        *self.0.lock().unwrap() = ask.within(mimir_trace::inject);
        Response::new(StatusCode::BAD_GATEWAY)
    }
}

/// `TestTraceHTTP`: a request continues its
/// caller's trace, is named by its route, and carries the trace into what
/// it does, a worker's task included.
#[test]
fn a_request_continues_its_callers_trace() {
    let settings = Settings {
        url: "http://collector:4318/v1/traces".to_owned(),
        headers: Vec::new(),
        gzip: false,
        certificate: None,
        request_limit: Duration::from_secs(1),
        batch_limit: Duration::from_secs(1),
        delay: Duration::from_secs(1),
        queue: 10,
        batch: 10,
        share: 1.0,
        resource: vec![("service.name".to_owned(), "mimir-test".to_owned())],
    };
    let queue = mimir_trace::record(&settings).unwrap();

    let gateway = Gateway::default();
    let watching = Watching::Everything(Arc::new(Metrics::new()));
    let service = Watched::new(gateway.clone(), watching);
    let at = port();
    let stop = kinetio_http::Shutdown::new();
    let server = kinetio_http::Server::bind(("127.0.0.1", at)).unwrap();
    let server = server.workers(1).with_shutdown(stop.clone());
    let serving = std::thread::spawn(move || server.serve(|_| service.clone()).unwrap());
    wait_until_up(at);
    let path = "/mimir.v1.PredictService/Predict";
    let header = format!("traceparent: {CALLER}\r\n");
    let answer = Client::plain(at).send("POST", path, &header, "");
    stop.shutdown();
    serving.join().unwrap();
    assert_eq!(answer.status, 502);

    // A worker reading the task's trace context continues the same trace.
    let carried = gateway.0.lock().unwrap().clone();
    let place = mimir_trace::extract(&carried);
    let work = mimir_trace::start_in(place, "predict on worker", &[]);
    let own = work.context().unwrap().parent();
    drop(work);

    let batch = queue.take(&settings.resource).unwrap();
    let spans = read(&batch.message);
    assert!(spans.iter().all(|(service, _)| service == "mimir-test"));
    let spans: Vec<Sent> = spans.into_iter().map(|(_, span)| span).collect();
    let [ask, request, work] = &spans[..] else {
        panic!("{spans:?}");
    };
    assert_eq!((request.name.as_str(), request.kind), ("POST rpc", 2));
    assert_eq!(hex(&request.trace), TRACE);
    assert_eq!(hex(&request.parent), "00f067aa0ba902b7");
    let outcome = (request.outcome.code, request.outcome.message.as_str());
    assert_eq!(outcome, (2, "Bad Gateway"));
    assert_eq!(request.text("url.path"), path);
    assert_eq!(request.text("http.request.method"), "POST");
    assert_eq!(request.text("http.route"), "rpc");
    let id = answer.header("x-request-id");
    assert_eq!(request.text("mimir.request_id"), id);
    let status = attribute(&request.attributes, "http.response.status_code");
    assert_eq!(status.number, 502);
    assert!(request.start > 0 && request.start <= request.end);
    let traced = format!("00-{TRACE}-{}-01", hex(&request.id));
    assert_eq!(answer.header("traceresponse"), traced);

    assert_eq!(ask.name, "worker predict");
    assert!(ask.is_child_of(request));
    assert_eq!(work.name, "predict on worker");
    assert!(work.is_child_of(ask));
    assert_eq!(own, format!("00-{TRACE}-{}-01", hex(&work.id)));
}

/// A collector, and the spans it was sent.
struct Collector {
    url: String,
    got: Arc<Mutex<Vec<(String, Sent)>>>,
}

impl Collector {
    fn start() -> Collector {
        let got: Arc<Mutex<Vec<_>>> = Arc::default();
        let kept = got.clone();
        let addr = stub::serve(move |request| {
            assert_eq!(
                (request.method.as_str(), request.path.as_str()),
                ("POST", "/v1/traces")
            );
            assert_eq!(request.headers["content-type"], "application/x-protobuf");
            kept.lock().unwrap().extend(read(&request.body));
            Say::ok("")
        });
        let url = format!("http://{addr}");
        Collector { url, got }
    }

    /// Waits for a span `is` holds for: the service that sent it, and it.
    fn wait(&self, what: &str, is: impl Fn(&Sent) -> bool) -> (String, Sent) {
        let until = Instant::now() + Duration::from_secs(60);
        loop {
            let got = self.got.lock().unwrap();
            if let Some(found) = got.iter().find(|(_, span)| is(span)) {
                return found.clone();
            }
            let names: Vec<&str> = got.iter().map(|(_, s)| s.name.as_str()).collect();
            assert!(Instant::now() < until, "no {what} in {names:?}");
            drop(got);
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn child(&self, name: &str, parent: &Sent) -> (String, Sent) {
        self.wait(name, |s| s.name == name && s.is_child_of(parent))
    }
}

/// The owner, signed in.
struct Owner {
    client: Client,
    cookie: String,
}

impl Owner {
    fn new(port: u16) -> Owner {
        let client = Client::plain(port);
        let cookie = client.sign_in();
        let cookie = cookie.split(';').next().unwrap().to_owned();
        Owner { client, cookie }
    }

    /// Makes a call, with more headers: its answer and the trace it names.
    fn traced(&self, method: &str, more: &str, body: &Value) -> (Value, String) {
        let headers = format!(
            "content-type: application/json\r\ncookie: {}\r\n{more}",
            self.cookie
        );
        let path = format!("/mimir.v1.{method}");
        let answer = self.client.send("POST", &path, &headers, &body.to_string());
        assert_eq!(answer.status, 200, "{method}: {}", answer.text());
        let said = serde_json::from_slice(&answer.body).unwrap();
        (said, answer.header("traceresponse").to_owned())
    }

    fn call(&self, method: &str, body: &Value) -> Value {
        self.traced(method, "", body).0
    }

    /// Teaches a model of people who buy when they are older than forty:
    /// the run and the model.
    fn teach(&self, worker: &str) -> (String, String) {
        use base64::Engine;
        let mut csv = "age,height,bought\n".to_owned();
        for n in 0..240u32 {
            let age = 20 + n * 7 % 41;
            let bought = if age > 40 { "yes" } else { "no" };
            csv.push_str(&format!("{age},{},{bought}\n", 150 + n * 13 % 47));
        }
        let made = self.call(
            "DatasetService/CreateDataset",
            &json!({
                "name": "Buyers",
                "kind": "DATASET_KIND_TABLE",
                "csv": base64::engine::general_purpose::STANDARD.encode(csv),
                "target": "bought",
            }),
        );
        let made = self.call(
            "TrainingService/CreateJob",
            &json!({
                "name": "Buyers",
                "architecture": "table-mlp",
                "datasetId": made["dataset"]["id"],
                "settings": { "epochs": 2, "batchSize": 16, "learningRate": 0.01, "holdOut": 0.2 },
                "workerId": worker,
            }),
        );
        let id = made["job"]["id"].as_str().unwrap().to_owned();
        let until = Instant::now() + Duration::from_secs(60);
        loop {
            let job = &self.call("TrainingService/GetJob", &json!({ "id": id }))["job"];
            let status = job["status"].as_str().unwrap();
            if !["JOB_STATUS_QUEUED", "JOB_STATUS_RUNNING"].contains(&status) {
                assert_eq!(status, "JOB_STATUS_SUCCEEDED", "{job}");
                return (id, job["modelId"].as_str().unwrap().to_owned());
            }
            assert!(Instant::now() < until, "still {status}");
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

/// Ends the program in good order: all it logged.
fn ended(program: Program) -> Vec<String> {
    program.terminate();
    let (status, log) = program.end();
    assert!(status.success(), "{log:#?}");
    log
}

#[test]
fn a_worker_is_part_of_the_trace() {
    let Some(base) = base() else { return };
    let (db, data) = (Fresh::new(&base, "traced"), Folder::new("traced"));
    let collector = Collector::start();
    // Often, so that the tests needn't wait for a batch.
    let env = [
        ("OTEL_EXPORTER_OTLP_ENDPOINT", collector.url.as_str()),
        ("OTEL_BSP_SCHEDULE_DELAY", "100"),
    ];
    let at = port();
    set_up(&db, &data);
    let more = ["-role", "console"];
    let mut console = serve(&data, at, &more, &env);
    assert!(console.log.iter().any(
        |l| l.contains(r#""msg":"tracing: sending spans over OTLP","service":"mimir-console""#)
    ));
    let owner = Owner::new(at);
    let made = owner.call("WorkerService/CreateWorker", &json!({ "name": "Traced" }));
    let id = made["worker"]["id"].as_str().unwrap();
    let (server, folder) = (format!("http://127.0.0.1:{at}"), Folder::new("worker"));
    let args = ["-role", "worker", "-server", &server, "-data", &folder.0];
    let token = made["token"].as_str().unwrap();
    let own = [&env[..], &[("MIMIR_WORKER_TOKEN", token)]].concat();
    let mut worker = Program::start(&args, &own);
    worker.wait_for("worker: starting");
    let until = Instant::now() + Duration::from_secs(60);
    let shown = || owner.call("WorkerService/GetWorker", &json!({ "id": id }));
    while shown()["worker"]["online"] != true {
        assert!(Instant::now() < until, "{:#?}", worker.log);
        std::thread::sleep(Duration::from_millis(50));
    }

    // A run is a trace of its own: nobody waits for its answer.
    let (job, model) = owner.teach(id);
    let is_run = |s: &Sent| s.name == "training run" && s.text("mimir.job_id") == job;
    let (by, run) = collector.wait("training run", is_run);
    assert_eq!((by.as_str(), run.parent.len()), ("mimir-console", 0));
    assert_eq!(run.text("mimir.architecture"), "table-mlp");
    let (by, handed) = collector.child("worker train", &run);
    assert_eq!(by, "mimir-console");
    let (by, taught) = collector.child("train on worker", &handed);
    assert_eq!((by.as_str(), taught.outcome.code), ("mimir-worker", 0));

    // A prediction, asked for in the caller's trace.
    let body = json!({ "modelId": model, "fields": { "age": "58", "height": "170" } });
    let header = format!("traceparent: {CALLER}\r\n");
    let (said, traced) = owner.traced("PredictService/Predict", &header, &body);
    assert!(said["output"].is_object(), "{said}");
    let is_request = |s: &Sent| hex(&s.trace) == TRACE && s.name == "POST rpc";
    let (by, request) = collector.wait("the request", is_request);
    assert_eq!(by, "mimir-console");
    assert_eq!(hex(&request.parent), "00f067aa0ba902b7");
    assert_eq!(traced, format!("00-{TRACE}-{}-01", hex(&request.id)));
    let (by, asked) = collector.child("worker predict", &request);
    assert_eq!(by, "mimir-console");
    let (by, answered) = collector.child("predict on worker", &asked);
    assert_eq!(by, "mimir-worker");
    for span in [&asked, &answered] {
        assert_eq!(span.text("mimir.model_id"), model);
    }

    // Its line in the log names the trace.
    let place = format!(r#""trace_id":"{TRACE}","span_id":"{}""#, hex(&request.id));
    let line = console.wait_for(&place);
    assert!(line.contains(r#""msg":"request""#), "{line}");
    assert!(line.contains(request.text("mimir.request_id")), "{line}");
    ended(worker);
    ended(console);
}

#[test]
fn the_last_spans_are_sent_when_it_ends() {
    let Some(base) = base() else { return };
    let (db, data) = (Fresh::new(&base, "last"), Folder::new("last"));
    let collector = Collector::start();
    // So seldom that only the end sends them.
    let env = [
        ("OTEL_EXPORTER_OTLP_ENDPOINT", collector.url.as_str()),
        ("OTEL_BSP_SCHEDULE_DELAY", "600000"),
    ];
    let at = port();
    set_up(&db, &data);
    let server = serve(&data, at, &["-role", "standalone"], &env);
    let (job, _) = Owner::new(at).teach("");
    assert!(collector.got.lock().unwrap().is_empty());
    ended(server);
    let is_run = |s: &Sent| s.name == "training run" && s.text("mimir.job_id") == job;
    let (by, run) = collector.wait("training run", is_run);
    assert_eq!(by, "mimir-standalone");
    collector.child("train here", &run);
    // What was asked of it before is there too.
    collector.wait("the calls", |s| s.name == "POST rpc");
}

#[test]
fn a_collector_that_is_gone_holds_nothing_up() {
    let Some(base) = base() else { return };
    let (db, data) = (Fresh::new(&base, "gone"), Folder::new("gone"));
    // It takes connections and never answers.
    let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", silent.local_addr().unwrap());
    let env = [
        ("OTEL_EXPORTER_OTLP_ENDPOINT", url.as_str()),
        ("OTEL_EXPORTER_OTLP_TIMEOUT", "60000"),
        ("OTEL_BSP_SCHEDULE_DELAY", "10"),
        ("OTEL_BSP_MAX_QUEUE_SIZE", "8"),
        ("OTEL_BSP_MAX_EXPORT_BATCH_SIZE", "4"),
    ];
    let at = port();
    set_up(&db, &data);
    let server = serve(&data, at, &[], &env);
    let owner = Owner::new(at);
    for _ in 0..50 {
        let began = Instant::now();
        owner.call("WorkerService/ListWorkers", &json!({}));
        assert!(began.elapsed() < Duration::from_secs(5));
    }
    let began = Instant::now();
    let log = ended(server);
    assert!(began.elapsed() < Duration::from_secs(20));
    let said = log.iter().filter(|l| l.contains("couldn't send the last"));
    assert_eq!(said.count(), 1, "{log:#?}");
}
