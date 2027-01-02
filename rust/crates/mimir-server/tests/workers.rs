// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The calls about workers and the workers' own links, on a server of
//! several cores, with this program as the worker. Needs
//! MIMIR_TEST_DATABASE_URL; without it the tests say so and pass.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::cast_precision_loss
)]

mod common;
mod machines;

use std::time::Instant;

use common::*;
use machines::*;
use mimir_cluster::{Error, Question};
use mimir_server::asking::{self, Engine, Ready};
use mimir_server::memguard::Guard;
use mimir_server::workers::Options;
use mimir_training::Workers as _;

/// The test database, or a word on why the test does nothing.
fn database() -> Option<String> {
    let url = std::env::var("MIMIR_TEST_DATABASE_URL").ok();
    if url.is_none() {
        eprintln!("MIMIR_TEST_DATABASE_URL is not set; skipping");
    }
    url
}

fn by_id(id: &str) -> String {
    format!(r#"{{"id":"{id}"}}"#)
}

fn worker_row(db: &PgDb, id: &str) -> tables::Worker {
    tables::Worker::find(db, id.to_owned()).unwrap().unwrap()
}

#[test]
fn workers_are_registered_changed_and_removed() {
    let Some(url) = database() else { return };
    let _one_at_a_time = serial();
    let p = People::new(&url);
    let console = Console::start(&url, Options::default(), "");
    let a = console.addr;
    let name = format!("Den {}", p.suffix);

    // Owners only; an editor may see where a model can go.
    for (who, method, status) in [
        (&p.editor, "ListWorkers", 403),
        (&p.viewer, "ListWorkerChoices", 403),
        (&p.editor, "ListWorkerChoices", 200),
        (&p.editor, "GetCloudGpu", 403),
    ] {
        let (got, body) = ask(a, who, &format!("WorkerService/{method}"), "{}");
        assert_eq!(got, status, "{method}: {body}");
    }
    let create = |body: &str| ask(a, &p.owner, "WorkerService/CreateWorker", body);
    let (status, body) = create(r#"{"name":"  "}"#);
    assert_eq!((status, &body["code"]), (400, &"invalid_argument".into()));
    let (status, body) = create(r#"{"name":"Den","tasks":"sing"}"#);
    assert_eq!(status, 400);
    assert_eq!(body["message"], "A worker takes all work, train (training runs only) or serve (predictions only); leave it empty to use what the worker was started with.");

    let (status, made) = create(&format!(r#"{{"name":" {name} ","tasks":" Train "}}"#));
    assert_eq!(status, 200, "{made}");
    let (w, token) = (&made["worker"], made["token"].as_str().unwrap());
    assert_eq!(
        (&w["name"], &w["tasks"]),
        (&name.as_str().into(), &"train".into())
    );
    assert!(token.starts_with("mimirw_") && !token.contains('.'));
    let id = w["id"].as_str().unwrap();
    let row = worker_row(&p.db, id);
    assert_eq!(row.token_hash, hash_token(token));
    assert_eq!(row.created_by, w["createdBy"].as_str().unwrap());

    // Listed, never with the token.
    let listed = answered(a, &p.owner, "WorkerService/ListWorkers", "{}");
    let all = listed["workers"].as_array().unwrap();
    let mine = all.iter().find(|w| w["id"] == id).unwrap();
    assert!(mine.get("online").is_none());
    assert!(!listed.to_string().contains(token));
    let choices = answered(a, &p.editor, "WorkerService/ListWorkerChoices", "{}");
    let all = choices["workers"].as_array().unwrap();
    let mine = all.iter().find(|w| w["id"] == id).unwrap();
    assert_eq!(*mine, serde_json::json!({ "id": id, "name": name }));

    let set = |method: &str, rest: &str| {
        let body = format!(r#"{{"id":"{id}",{rest}}}"#);
        answered(a, &p.owner, &format!("WorkerService/{method}"), &body)["worker"].clone()
    };
    assert_eq!(
        set("SetWorkerTasks", r#""tasks":"serve""#)["tasks"],
        "serve"
    );
    assert!(set("SetWorkerTasks", r#""tasks":"""#)
        .get("tasks")
        .is_none());
    assert_eq!(
        set("SetWorkerReadData", r#""readData":true"#)["readData"],
        true
    );
    assert!(worker_row(&p.db, id).read_data);
    set("SetWorkerReadData", r#""readData":false"#);

    let (status, body) = ask(
        a,
        &p.owner,
        "WorkerService/GetWorker",
        &format!(r#"{{"id":"{id}","hours":2}}"#),
    );
    assert_eq!(
        (status, &body["message"]),
        (400, &"Chart 1, 24 or 168 hours.".into())
    );
    let token = answered(a, &p.owner, "WorkerService/ReplaceWorkerToken", &by_id(id));
    let token = token["token"].as_str().unwrap();
    assert_eq!(worker_row(&p.db, id).token_hash, hash_token(token));

    // The page shows what happened to it, the newest first.
    let page = answered(a, &p.owner, "WorkerService/GetWorker", &by_id(id));
    let events = page["events"].as_array().unwrap();
    assert_eq!(events[0]["name"], "worker.token");
    let said: Vec<_> = p.audit(&name).into_iter().map(|e| (e.1, e.2)).collect();
    let want = [
        ("worker.create", "takes training runs only"),
        ("worker.tasks", "takes predictions only"),
        ("worker.tasks", "takes what it was started with"),
        (
            "worker.read_data",
            "reads databases on its network for the connections that name it",
        ),
        (
            "worker.read_data",
            "stopped reading databases for connections",
        ),
        (
            "worker.token",
            "made a new token; the old one stopped working",
        ),
    ];
    assert_eq!(said, want.map(|(a, b)| (a.to_owned(), b.to_owned())));

    answered(a, &p.owner, "WorkerService/DeleteWorker", &by_id(id));
    let (status, body) = ask(a, &p.owner, "WorkerService/DeleteWorker", &by_id(id));
    assert_eq!((status, &body["message"]), (404, &"No such worker.".into()));
    let (status, body) = ask(a, &p.owner, "WorkerService/GetWorker", &by_id("nope"));
    assert_eq!(status, 404);
    assert_eq!(
        body["message"],
        "That worker doesn't exist anymore. Pick another one."
    );
}

#[test]
fn a_worker_joins_with_one_key_and_shows_on_its_page() {
    let Some(url) = database() else { return };
    let _one_at_a_time = serial();
    let p = People::new(&url);
    let console = Console::start(&url, Options::default(), "");
    let (a, name) = (console.addr, format!("Attic {}", p.suffix));
    let (id, token) = register(a, &p.owner, &name);
    let crew = Arc::new(Crew::default());

    let machine = Machine::start(&console.url(), &token, &crew);
    until("the worker to join", || console.is_online(&id));
    let page = || answered(a, &p.owner, "WorkerService/GetWorker", &by_id(&id));
    until("its stats", || page()["samples"].is_array());
    let shown = page();
    let w = &shown["worker"];
    assert_eq!((&w["online"], &w["trains"]), (&true.into(), &true.into()));
    assert_eq!((&w["capacity"], &w["version"]), (&4.into(), &"test".into()));
    assert_eq!(
        (&w["security"], &w["address"]),
        (&"local".into(), &"127.0.0.1".into())
    );
    assert_eq!(w["canReadData"], true);
    assert!(w["connectTime"].is_string() && w["stats"].is_object());
    let key = w["keyFingerprint"].as_str().unwrap();
    assert!(key.starts_with("SHA256:"));
    let sample = &shown["samples"][0];
    assert_eq!(sample["capacity"], 4);
    assert!(sample["memoryTotalBytes"].is_string(), "{sample}");

    // What it takes changes at once.
    let body = format!(r#"{{"id":"{id}","tasks":"train"}}"#);
    let told = answered(a, &p.owner, "WorkerService/SetWorkerTasks", &body);
    assert_eq!(told["worker"]["trainingOnly"], true);
    let body = format!(r#"{{"id":"{id}","readData":true}}"#);
    let told = answered(a, &p.owner, "WorkerService/SetWorkerReadData", &body);
    assert_eq!(told["worker"]["readsData"], true);

    // Another machine can't use its token, however long it tries.
    let stranger = Machine::start(&console.url(), &token, &crew);
    let refused = || {
        let said = p.audit(&name);
        said.iter().any(|e| e.1 == "worker.refused")
    };
    until("the stranger's refusal", refused);
    drop(stranger);
    // The same one comes back with the key in its data folder.
    let data = machine.leave();
    until("it to leave", || !console.is_online(&id));
    let machine = Machine::start_in(data, &console.url(), &token, &crew);
    until("it to come back", || console.is_online(&id));
    assert!(worker_row(&p.db, &id).last_seen.is_some());

    // A new token cuts the old one off, and forgets the key.
    let body = answered(a, &p.owner, "WorkerService/ReplaceWorkerToken", &by_id(&id));
    until("the old link to end", || !console.is_online(&id));
    drop(machine);
    let token = body["token"].as_str().unwrap();
    let machine = Machine::start(&console.url(), token, &crew);
    until("the new machine", || console.is_online(&id));
    let now = page()["worker"]["keyFingerprint"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_ne!(now, key);

    answered(a, &p.owner, "WorkerService/DeleteWorker", &by_id(&id));
    until("the last link to end", || !console.is_online(&id));
    drop(machine);
    let who = format!("worker {name}");
    let own: Vec<_> = p.audit(&name).into_iter().filter(|e| e.0 == who).collect();
    let said: Vec<_> = own.iter().map(|e| (e.1.as_str(), e.2.as_str())).collect();
    let joined = |key: &str| format!("joined from 127.0.0.1 with key {key}");
    assert!(said.len() >= 3, "{said:?}");
    assert_eq!(said[0], ("worker.join", joined(key).as_str()));
    assert_eq!(said[1].0, "worker.refused");
    assert!(said[1].1.starts_with("a different key (SHA256:"));
    assert!(said[1].1.ends_with(") tried to connect from 127.0.0.1"));
    assert_eq!(
        *said.last().unwrap(),
        ("worker.join", joined(&now).as_str())
    );
}

#[test]
fn a_link_from_elsewhere_has_to_be_encrypted() {
    let Some(url) = database() else { return };
    let _one_at_a_time = serial();
    let p = People::new(&url);
    let name = format!("Shed {}", p.suffix);
    // A proxy on this machine passes on what it heard elsewhere.
    let link = |a: SocketAddr, token: &str, headers: &[(&str, &str)]| {
        let bearer = format!("Bearer {token}");
        let mut all = vec![("authorization", bearer.as_str())];
        all.extend(headers);
        kinetio::block_on(open_link(a, &all))
    };
    let heard = ("x-forwarded-for", "203.0.113.9");
    let console = Console::start(&url, Options::default(), "127.0.0.1");
    let (id, token) = register(console.addr, &p.owner, &name);
    let (code, why) = link(console.addr, &token, &[heard]);
    assert_eq!(code, "7");
    assert_eq!(why, "Workers must connect over https. Serve the console with TLS, or put it behind an https proxy.");
    let (code, why) = link(console.addr, "nonsense", &[heard]);
    assert_eq!(code, "16");
    assert_eq!(
        why,
        "Connect with a worker token: Authorization: Bearer mimirw_..."
    );
    let said = p.audit(&name);
    assert_eq!(said[1].1, "worker.refused");
    assert_eq!(
        said[1].2,
        "tried to connect without encryption from 127.0.0.1"
    );
    // Over https at the proxy, or with leave, it gets to say hello.
    let https = ("x-forwarded-proto", "https");
    assert_eq!(link(console.addr, &token, &[heard, https]).0, "1");
    drop(console);
    let leave = Options {
        allow_plain: true,
        ..Options::default()
    };
    let own = Options {
        tls: true,
        ..Options::default()
    };
    for options in [leave, own] {
        let console = Console::start(&url, options, "127.0.0.1");
        assert_eq!(link(console.addr, &token, &[heard]).0, "1");
    }
    let console = Console::start(&url, Options::default(), "");
    answered(
        console.addr,
        &p.owner,
        "WorkerService/DeleteWorker",
        &by_id(&id),
    );
}

#[test]
fn a_worker_links_with_a_websocket() {
    use kinetio_http::client::{WebSocketClient, WsConnectError};
    use kinetio_http::HeaderList;

    let Some(url) = database() else { return };
    let _one_at_a_time = serial();
    let p = People::new(&url);
    let console = Console::start(&url, Options::default(), "");
    let a = console.addr;
    let (id, token) = register(a, &p.owner, &format!("Loft {}", p.suffix));
    let crew = Arc::new(Crew::default());
    let machine = Machine::start_over_socket(&console.url(), &token, &crew);
    until("the worker to join", || console.is_online(&id));

    // A model placed on it arrives over the socket, and it answers.
    let m = p.model("Churn", "table-mlp");
    console.keep_weights(&m, &[7; 40]);
    let body = format!(r#"{{"id":"{}","workerId":"{id}"}}"#, m.id);
    let (status, body) = ask(a, &p.owner, "ModelService/SetModelWorker", &body);
    assert_eq!(status, 200, "{body}");
    until("the weights to arrive", || crew.holds(&m.id));
    kinetio::block_on(async {
        for i in 0..20u8 {
            let answer = question(&console, &m, &id, &[1.0, f32::from(i)]).await;
            assert_eq!(answer.unwrap(), [1.0 + f32::from(i), 40.0]);
        }
    });

    // Deleting it ends the link.
    answered(a, &p.owner, "WorkerService/DeleteWorker", &by_id(&id));
    until("the link to end", || !console.is_online(&id));
    drop(machine);

    // A token that isn't one is turned down before the socket opens, and
    // says why as a gRPC call would.
    let refused = kinetio::block_on(async {
        let mut headers = HeaderList::new();
        headers
            .insert("authorization", "Bearer mimirw_nope")
            .unwrap();
        headers
            .insert("sec-websocket-protocol", "mimir-link.v1")
            .unwrap();
        let url = format!("http://{a}/mimir.v1.WorkerService/Link");
        WebSocketClient::connect(&url, None, &headers, Duration::from_secs(10)).await
    });
    match refused {
        Err(WsConnectError::Refused(status, headers, _)) => {
            assert_eq!(status.as_u16(), 401);
            assert_eq!(headers.get("grpc-status"), Some("16"));
            let why = headers.get("grpc-message").unwrap();
            assert!(why.starts_with("That worker token isn"), "{why}");
        }
        other => panic!("{other:?}"),
    }
}

/// Opens a link, says nothing, and reads how the server ends it: the gRPC
/// status and its message.
async fn open_link(addr: SocketAddr, headers: &[(&str, &str)]) -> (String, String) {
    use kinetio_http::client::Http2Client;
    use kinetio_http::HeaderList;

    let url = format!("http://{addr}");
    let client = Http2Client::connect(&url, None).await.unwrap();
    let mut list = HeaderList::new();
    for (name, value) in [("content-type", "application/grpc"), ("te", "trailers")]
        .iter()
        .chain(headers)
    {
        list.insert((*name).to_owned(), (*value).to_owned())
            .unwrap();
    }
    let path = "/mimir.v1.WorkerService/Link";
    let stream = client.request("POST", path, &list, false).await.unwrap();
    stream.finish();
    let (_, head) = stream.response().await.unwrap();
    let mut rest = Vec::new();
    while stream.read(&mut rest).await.unwrap() > 0 {}
    let tail = stream.trailers();
    let read = |name: &str| {
        let found = head.get(name).or_else(|| tail.as_ref()?.get(name));
        found.unwrap_or_default().to_owned()
    };
    (read("grpc-status"), read("grpc-message"))
}

/// Asks model `m` with `input` through the server's pool, which may not
/// need its weights.
async fn question(
    console: &Console,
    m: &tables::MlModel,
    worker_id: &str,
    input: &[f32],
) -> Result<Vec<f32>, Error> {
    let question = Question {
        model_id: &m.id,
        version: &m.sha256,
        worker_id,
        architecture: &m.architecture,
        input_shape: &[2],
        labels: &m.labels,
        input,
    };
    let deadline = Instant::now() + Duration::from_secs(20);
    let weights = async || Err::<Vec<u8>, _>("the worker has them already".to_owned());
    match console
        .machines
        .pool()
        .predict(&question, deadline, weights)
        .await
    {
        Ok(answer) => Ok(answer.expect("no worker for it").output),
        Err(failed) => Err(failed.error),
    }
}

#[test]
fn a_model_placed_on_a_worker_is_answered_there() {
    let Some(url) = database() else { return };
    let _one_at_a_time = serial();
    let p = People::new(&url);
    let console = Console::start(&url, Options::default(), "");
    let a = console.addr;
    let (id, token) = register(a, &p.owner, &format!("Cellar {}", p.suffix));
    let crew = Arc::new(Crew::default());
    let machine = Machine::start(&console.url(), &token, &crew);
    until("the worker to join", || console.is_online(&id));

    let m = p.model("Churn", "table-mlp");
    console.keep_weights(&m, &[7; 40]);
    let place = |model: &str, worker: &str| {
        let body = format!(r#"{{"id":"{model}","workerId":"{worker}"}}"#);
        ask(a, &p.owner, "ModelService/SetModelWorker", &body)
    };
    let (status, body) = place(&m.id, &id);
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["model"]["workerId"], id.as_str());
    until("the weights to arrive", || crew.holds(&m.id));
    let page = answered(a, &p.owner, "WorkerService/GetWorker", &by_id(&id));
    assert_eq!(page["worker"]["models"], 1);
    assert_eq!(page["models"][0]["name"], "Churn");

    // From every core at once, without the weights again.
    std::thread::scope(|threads| {
        for n in 0..4u8 {
            let (console, m, id) = (&console, &m, &id);
            threads.spawn(move || {
                kinetio::block_on(async {
                    for i in 0..50u8 {
                        let input = [f32::from(n), f32::from(i)];
                        let answer = question(console, m, id, &input).await.unwrap();
                        assert_eq!(answer, [f32::from(n) + f32::from(i), 40.0]);
                    }
                });
            });
        }
    });
    assert_eq!(crew.loads.load(Ordering::Relaxed), 1);

    // The worker leaves and comes back without the model: it gets it again.
    let data = machine.leave();
    crew.held.lock().unwrap().clear();
    let machine = Machine::start_in(data, &console.url(), &token, &crew);
    until("the weights to come back", || crew.holds(&m.id));

    // Where it can't go.
    let (status, body) = place(&m.id, "019b0000-0000-7000-8000-000000000000");
    assert_eq!((status, &body["code"]), (404, &"not_found".into()));
    let chat = p.model("Chat", "language-model");
    let (status, body) = place(&chat.id, &id);
    assert_eq!(
        (status, &body["code"]),
        (400, &"failed_precondition".into())
    );
    let why = body["message"].as_str().unwrap();
    assert!(why.ends_with(" models run on the console itself, not on workers."));
    let body = format!(r#"{{"id":"{id}","tasks":"train"}}"#);
    answered(a, &p.owner, "WorkerService/SetWorkerTasks", &body);
    let (status, body) = place(&m.id, &id);
    assert_eq!(status, 400);
    let why = body["message"].as_str().unwrap();
    assert!(why.ends_with(" only teaches models (it was started with -tasks train). Pick a worker that runs them."), "{why}");
    let (status, body) = place(&m.id, "");
    assert_eq!(status, 200, "{body}");
    drop(machine);
}

/// A model too large to be read whole goes out from where its file lies, when
/// it is asked something and when it is placed.
#[test]
fn a_large_model_is_sent_to_its_worker() {
    let Some(url) = database() else { return };
    let _one_at_a_time = serial();
    let p = People::new(&url);
    let console = Console::start(&url, Options::default(), "");
    let (id, token) = register(console.addr, &p.owner, &format!("Attic {}", p.suffix));
    let crew = Arc::new(Crew::default());
    let _machine = Machine::start(&console.url(), &token, &crew);
    until("the worker to join", || console.is_online(&id));
    let large = vec![7; 9 << 20];
    let arrived = |m: &tables::MlModel| {
        let held = crew.held.lock().unwrap();
        held.get(&m.id).map(|(_, size)| *size)
    };

    let mut asked = p.model("Asked", "table-mlp");
    asked.worker_id.clone_from(&id);
    console.keep_weights(&asked, &large);
    let data = console.data.display().to_string();
    let kind = mimir_arch::lookup("table-mlp").unwrap();
    let ready = kinetio::block_on(Ready::live(&data, &asked, kind));
    let engine = Engine::new(asking::Options {
        pool: Some(console.machines.pool().clone()),
        ..asking::Options::here(data)
    });
    let until_then = Instant::now() + Duration::from_secs(30);
    let answer = kinetio::block_on(engine.answer(&ready, vec![1.0, 2.0], until_then));
    assert_eq!(answer.unwrap().output, [3.0, large.len() as f32]);
    assert_eq!(arrived(&asked), Some(large.len()));

    let placed = p.model("Placed", "table-mlp");
    console.keep_weights(&placed, &large);
    let body = format!(r#"{{"id":"{}","workerId":"{id}"}}"#, placed.id);
    answered(console.addr, &p.owner, "ModelService/SetModelWorker", &body);
    until("the weights to arrive", || arrived(&placed).is_some());
    assert_eq!(arrived(&placed), Some(large.len()));
}

/// What a run would be made from again is on its worker until the model is
/// stored.
#[test]
fn a_worker_lets_go_of_a_run_once_its_model_is_stored() {
    let Some(url) = database() else { return };
    let _one_at_a_time = serial();
    let p = People::new(&url);
    let console = Console::start(&url, Options::default(), "");
    let (id, token) = register(console.addr, &p.owner, &format!("Keeps {}", p.suffix));
    let crew = Arc::new(Crew::default());
    let _machine = Machine::start(&console.url(), &token, &crew);
    until("the worker to join", || console.is_online(&id));
    let queue = Queue::of(&console, &url);
    let teachers = &queue.crew;
    let source = examples("bought");
    let task = queued(mimir_arch::lookup("table-mlp").unwrap(), &source, 2);
    for job in ["failed", "stored"] {
        let (_, made) = teachers
            .train(job, &id, &task, &Listener::default())
            .unwrap();
        made.unwrap();
    }
    teachers.settled("failed", false);
    teachers.settled("stored", true);
    let forgotten = || crew.forgotten.lock().unwrap().clone();
    until("the word", || !forgotten().is_empty());
    // What the server says of a run comes in the order it says it.
    assert_eq!(forgotten(), ["stored"]);
}

/// A server with less memory than sending a run takes. What it holds already
/// makes no difference: it could never be done.
#[cfg(target_os = "linux")]
#[test]
fn a_run_that_cant_be_sent_for_lack_of_memory_says_so() {
    let Some(url) = database() else { return };
    let _one_at_a_time = serial();
    let p = People::new(&url);
    let options = Options {
        memory: Guard::new(1 << 20, "test"),
        ..Options::default()
    };
    let console = Console::start(&url, options, "");
    let crew = Arc::new(Crew::default());
    let machines: Vec<(String, Machine)> = ["One", "Two"]
        .map(|name| {
            let name = format!("Small {name} {}", p.suffix);
            let (id, token) = register(console.addr, &p.owner, &name);
            let machine = Machine::start(&console.url(), &token, &crew);
            until("the worker to join", || console.is_online(&id));
            (id, machine)
        })
        .into();
    let mut queue = Queue::of(&console, &url);
    let mut large = examples("bought");
    large.file = vec![b'\n'; 2 << 20].into();
    let kind = mimir_arch::lookup("table-mlp").unwrap();
    let nobody = Listener::default();

    // Where runs are taught here too, it is left to this server.
    let task = queued(kind, &large, 2);
    assert!(queue.crew.teacher.trains_here());
    assert!(queue.crew.train("job", "", &task, &nobody).is_none());
    let shared = queue.crew.train_group("job", 2, 2, &task, &nobody);
    assert!(shared.is_none(), "one worker or this server may do");
    // Else it says what to do.
    let says = |ran: mimir_training::jobs::Ran| {
        let (worker, made) = ran.unwrap();
        assert_eq!(worker, "");
        made.unwrap_err().to_string()
    };
    let begins = "sending this run to a worker takes about 2.0 MiB of the server's memory, which can spare 819.2 KiB at most. ";
    let placed = says(queue.crew.train("job", &machines[0].0, &task, &nobody));
    assert!(placed.starts_with(begins), "{placed}");
    queue.crew.teacher = mimir_server::training::Teacher::new(Default::default());
    let anywhere = says(queue.crew.train("job", "", &task, &nobody));
    assert_eq!(anywhere, placed);
    assert!(crew.taught.lock().unwrap().is_empty());

    // A small one goes out all the same.
    let small = examples("bought");
    let ran = queue
        .crew
        .train("job", "", &queued(kind, &small, 2), &nobody);
    ran.unwrap().1.unwrap();
}

/// A setting as it was, put back when the test ends.
struct Kept<'a> {
    db: &'a PgDb,
    name: &'static str,
    had: Option<tables::Setting>,
}

const CLOUD: &str = "cloud.gpu";

impl<'a> Kept<'a> {
    fn new(db: &'a PgDb, name: &'static str) -> Kept<'a> {
        let had = tables::Setting::find(db, name.to_owned()).unwrap();
        let kept = Kept { db, name, had };
        kept.clear();
        kept
    }

    fn clear(&self) {
        if let Some(s) = tables::Setting::find(self.db, self.name.to_owned()).unwrap() {
            s.delete(self.db).unwrap();
        }
    }
}

impl Drop for Kept<'_> {
    fn drop(&mut self) {
        self.clear();
        if let Some(s) = &mut self.had {
            s.insert(self.db).unwrap();
        }
    }
}

fn run_row(db: &PgDb, id: &str) -> tables::TrainingJob {
    tables::TrainingJob::find(db, id.to_owned())
        .unwrap()
        .unwrap()
}

#[test]
fn renting_a_gpu_is_set_up_and_turned_off() {
    let Some(url) = database() else { return };
    let _one_at_a_time = serial();
    let p = People::new(&url);
    let _kept = Kept::new(&p.db, CLOUD);
    let console = Console::start(&url, Options::default(), "");
    let a = console.addr;
    let get = || answered(a, &p.owner, "WorkerService/GetCloudGpu", "{}");
    let first = get();
    assert_eq!(first["cloudGpu"]["state"], "off");
    assert_eq!(first["providers"].as_array().unwrap().len(), 6);

    let change = |more: &str| {
        let body = format!(
            r#"{{"enabled":true,"provider":"runpod","gpu":"NVIDIA GeForce RTX 4090","consoleUrl":"https://mimir.example.com","idleMinutes":5,"maxHours":4,"capacity":1{more}}}"#
        );
        ask(a, &p.owner, "WorkerService/UpdateCloudGpu", &body)
    };
    let (status, body) = change("");
    assert_eq!(status, 400);
    assert_eq!(
        body["message"],
        "Give a RunPod API key, from Settings → API Keys on runpod.io."
    );
    let (status, body) = change(r#","tokenSecret":"rpa_secret","machines":2"#);
    assert_eq!(status, 200, "{body}");
    let set = &body["cloudGpu"];
    assert_eq!(
        (&set["enabled"], &set["state"]),
        (&true.into(), &"asleep".into())
    );
    assert_eq!(set["hasTokenSecret"], true);
    assert!(!body.to_string().contains("rpa_secret"));
    let id = set["workerId"].as_str().unwrap().to_owned();
    let w = worker_row(&p.db, &id);
    assert_eq!((w.name.as_str(), w.tasks.as_str()), ("Rented GPU", "train"));
    assert!(w.public_key.is_some());
    // Sealed in the settings, not readable.
    let row = tables::Setting::find(&p.db, CLOUD.to_owned()).unwrap();
    let raw = row.unwrap().value;
    assert!(!raw.contains("rpa_") && !raw.contains("mimirw_"), "{raw}");

    // The worker is the console's: its token isn't replaced by hand.
    let (status, _) = ask(a, &p.owner, "WorkerService/ReplaceWorkerToken", &by_id(&id));
    assert_eq!(status, 400);
    // A change keeps the key and the worker.
    let (_, body) = change("");
    assert_eq!(body["cloudGpu"]["workerId"], id.as_str());

    // A machine is wanted while a run waits for it.
    let wanted = |slot: usize| {
        kinetio::block_on(async {
            let workers = workers_on(&url, &console.machines, &console.data);
            workers.gpu_wanted(slot, &id).await.unwrap()
        })
    };
    let mut set = dataset(&p.team, "rows", 1, "2026-03-01T00:00:00Z");
    set.insert(&p.db).unwrap();
    let mut run = run_on(&p.team, &set.id, 1);
    run.architecture = "table-boost".into();
    run.run_on.clone_from(&id);
    run.insert(&p.db).unwrap();
    assert!(wanted(0));
    let page = answered(a, &p.owner, "WorkerService/GetWorker", &by_id(&id));
    assert_eq!(page["worker"]["waiting"], 1);
    run.delete(&p.db).unwrap();
    assert!(!wanted(0));

    // Only what learns on a GPU can be placed there.
    let whole = serve(alone(url.clone(), &console.data));
    let queue = |kind: &str| {
        let body = serde_json::json!({
            "name": "Placed", "architecture": kind, "datasetId": set.id, "workerId": id,
        });
        let method = "TrainingService/CreateJob";
        ask(whole.addr, &p.owner, method, &body.to_string())
    };
    let (status, body) = queue("table-forest");
    assert_eq!(status, 400, "{body}");
    assert_eq!(body["message"], "A rented GPU only teaches what learns on one: boosted trees and fine-tunes of language models. Pick Automatic or another worker under Train on.");
    let (status, body) = queue("table-boost");
    assert_eq!(status, 200, "{body}");
    let queued = body["job"]["id"].as_str().unwrap();
    assert_eq!(run_row(&p.db, queued).run_on, id);
    run_row(&p.db, queued).delete(&p.db).unwrap();
    drop(whole);

    // Nothing runs, so stopping asks no provider.
    answered(a, &p.owner, "WorkerService/StopCloudGpu", "{}");
    // Without its worker there is nothing to rent for.
    answered(a, &p.owner, "WorkerService/DeleteWorker", &by_id(&id));
    let last = get();
    assert!(last["cloudGpu"].get("enabled").is_none(), "{last}");
    assert!(last["cloudGpu"].get("workerId").is_none());
    let more = tables::Worker::query()
        .filter(tables::Worker::NAME.eq("Rented GPU 2".to_owned()))
        .all(&p.db)
        .unwrap();
    for w in more {
        w.delete(&p.db).unwrap();
    }
}

#[test]
fn a_gpu_is_rented_only_for_what_learns_on_one() {
    let Some(url) = database() else { return };
    let _one_at_a_time = serial();
    let p = People::new(&url);
    let _kept = Kept::new(&p.db, "training");
    // Nothing else teaches here: no worker is connected.
    let machines = mimir_server::workers::Shared::new(Options {
        train_here: false,
        ..Options::default()
    });
    let gpu = id();
    let wanted = |slot: usize| {
        kinetio::block_on(async {
            let workers = workers_on(&url, &machines, std::path::Path::new("/nonexistent"));
            workers.gpu_wanted(slot, &gpu).await.unwrap()
        })
    };
    let mut set = dataset(&p.team, "rows", 1, "2026-03-01T00:00:00Z");
    set.insert(&p.db).unwrap();
    let mut large = p.model("Large", "language-model");
    large.size_bytes = 2 << 30;
    large.update(&p.db).unwrap();
    let mut tuned = p.model("Tuned", "language-model");
    tuned.base_model_id.clone_from(&large.id);
    tuned.update(&p.db).unwrap();
    let small = p.model("Small", "language-model");

    // Whether machine 1 is wanted by a run placed on it, and the run after.
    // Runs placed nowhere, such as another test's, ask for machine 0 alone.
    let placed = |kind: &str, base: &str| {
        let mut run = run_on(&p.team, &set.id, 1);
        run.architecture = kind.to_owned();
        run.run_on.clone_from(&gpu);
        run.base_model_id = base.to_owned();
        run.note = "Learned from 5 new rows.".to_owned();
        run.insert(&p.db).unwrap();
        let wanted = wanted(1);
        let run = run_row(&p.db, &run.id);
        run.delete(&p.db).unwrap();
        (wanted, run)
    };
    for (kind, base) in [("table-boost", ""), ("language-model", small.id.as_str())] {
        let (wanted, run) = placed(kind, base);
        assert!(wanted, "{kind}");
        assert_eq!(run.run_on, gpu, "{kind}");
        assert_eq!(run.note, "Learned from 5 new rows.", "{kind}");
    }
    // The rest may go anywhere, and says why it waits.
    let slow = "Learned from 5 new rows. No GPU is rented for this run, because only boosted trees and fine-tunes of language models learn on one.";
    let heavy = "Learned from 5 new rows. No GPU is rented for this run, because the model it starts from is over 1 GB";
    for (kind, base, why) in [
        ("table-forest", "", slow),
        ("photo-cnn", "", slow),
        ("language-model", "", slow),
        ("language-model", large.id.as_str(), heavy),
        ("language-model", tuned.id.as_str(), heavy),
    ] {
        let (wanted, run) = placed(kind, base);
        assert!(!wanted, "{kind}");
        assert_eq!(run.run_on, "", "{kind}");
        assert!(run.note.starts_with(why), "{kind}: {}", run.note);
    }

    // So does one placed nowhere, which has a machine when it learns there.
    let mut run = run_on(&p.team, &set.id, 1);
    run.insert(&p.db).unwrap();
    wanted(0);
    let told = run_row(&p.db, &run.id);
    assert!(told.note.starts_with("No GPU is rented for this run"));
    run.architecture = "table-boost".to_owned();
    run.update(&p.db).unwrap();
    assert!(wanted(0));
    assert_eq!(run_row(&p.db, &run.id).note, "");
    run.delete(&p.db).unwrap();
}

#[test]
fn a_rented_machine_downloads_this_program() {
    let Some(url) = database() else { return };
    let _one_at_a_time = serial();
    let p = People::new(&url);
    let console = Console::start(&url, Options::default(), "");
    let (id, token) = register(console.addr, &p.owner, &format!("Loft {}", p.suffix));
    let program: Vec<u8> = (0..700_000u32).map(|n| (n % 251) as u8).collect();
    std::fs::write(console.data.join("mimir-server"), &program).unwrap();
    let url = format!("{}/api/workers/program", console.url());
    let get = |bearer: &str| {
        kinetio::block_on(async {
            let req = Client::new().get(&url).header("authorization", bearer);
            let res = req.send().await.unwrap();
            let kind = res.headers().get("content-type").unwrap_or_default();
            let length = res.headers().get("content-length");
            assert_eq!(length, Some(&*res.body().len().to_string()));
            (res.status().as_u16(), kind.to_owned(), res.body().to_vec())
        })
    };
    let (status, kind, body) = get(&format!("Bearer {token}"));
    assert_eq!((status, kind.as_str()), (200, "application/octet-stream"));
    assert!(body == program, "{} bytes", body.len());
    let (status, _, body) = get("Bearer nonsense");
    assert_eq!(status, 401);
    assert_eq!(
        body,
        b"Show a worker token: Authorization: Bearer mimirw_...\n"
    );
    let (status, _, body) = get("Bearer mimirw_nobodys");
    assert_eq!(
        (status, &body[..]),
        (401, &b"That worker token isn't valid.\n"[..])
    );
    answered(
        console.addr,
        &p.owner,
        "WorkerService/DeleteWorker",
        &by_id(&id),
    );
}

#[test]
fn a_database_is_read_by_the_worker_beside_it() {
    let Some(url) = database() else { return };
    let _one_at_a_time = serial();
    let name = beside(&url, "outside");
    let outside = with_database(&url, &name);
    let mut own = dbio_postgres::Conn::connect(&url).unwrap();
    let _ = own.batch_execute(&format!("CREATE DATABASE {name}"));
    dbio_postgres::Conn::connect(&outside)
        .unwrap()
        .batch_execute(
            "DROP TABLE IF EXISTS customers;
             CREATE TABLE customers(id bigserial PRIMARY KEY, name text NOT NULL, age int);
             INSERT INTO customers(name, age) SELECT 'c' || g, g FROM generate_series(1, 25) g;",
        )
        .unwrap();
    let p = People::new(&url);
    let console = Console::start(&url, Options::default(), "");
    let a = console.addr;
    let (id, token) = register(a, &p.owner, &format!("Clinic {}", p.suffix));
    let machine = Machine::start(&console.url(), &token, &Arc::new(Crew::default()));
    until("the worker to join", || console.is_online(&id));
    let body = serde_json::json!({
        "name": "Clinic",
        "kind": "postgres",
        "settings": { "raw": true, "via": [id] },
        "secret": outside,
    });
    let made = answered(
        a,
        &p.owner,
        "ConnectionService/CreateConnection",
        &body.to_string(),
    );
    let saved = made["connection"]["id"].as_str().unwrap();
    let read = |method: &str, more: &str| {
        let body = format!(r#"{{"connectionId":"{saved}"{more}}}"#);
        ask(a, &p.owner, &format!("ConnectionService/{method}"), &body)
    };
    let on = format!(r#"{{"id":"{id}","readData":true}}"#);
    answered(a, &p.owner, "WorkerService/SetWorkerReadData", &on);

    let (status, body) = read("ListTables", "");
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["tables"][0]["name"], "customers");
    assert_eq!(body["tables"][0]["columns"][0]["key"], true);
    let query = r#","query":"select name, age from customers order by id""#;
    let (status, body) = read("PreviewQuery", query);
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["rows"], "25");
    let columns = serde_json::json!([
        { "name": "name", "kind": "text" },
        { "name": "age", "kind": "number" }
    ]);
    assert_eq!(body["columns"], columns);
    assert_eq!(body["sample"][1]["values"], serde_json::json!(["c2", "2"]));
    let (status, body) = read("CheckQuery", &format!(r#"{query},"target":"age""#));
    assert_eq!(status, 200, "{body}");
    let (status, body) = read("PreviewQuery", r#","query":"select * from nope""#);
    assert_eq!(status, 400, "{body}");
    assert!(body["message"].as_str().unwrap().contains("relation"));
    let body = format!(r#"{{"id":"{saved}"}}"#);
    let tried = answered(a, &p.owner, "ConnectionService/TestConnection", &body);
    assert_eq!(tried["message"], "Connected. This user can read 1 table.");

    drop(machine);
    answered(a, &p.owner, "WorkerService/DeleteWorker", &by_id(&id));
    drop(console);
    own.batch_execute(&format!("DROP DATABASE IF EXISTS {name} WITH (FORCE)"))
        .unwrap();
}

/// The rows a dataset keeps, as the server stored them.
fn stored(console: &Console, id: &str) -> Vec<u8> {
    let kept = console.data.join("datasets").join(format!("{id}.csv"));
    std::fs::read(&kept).unwrap_or_else(|e| panic!("{}: {e}", kept.display()))
}

#[test]
fn a_dataset_is_read_through_workers_even_when_one_drops() {
    let Some(url) = database() else { return };
    let _one_at_a_time = serial();
    let name = beside(&url, "big");
    let outside = with_database(&url, &name);
    let mut own = dbio_postgres::Conn::connect(&url).unwrap();
    let gone = format!("DROP DATABASE IF EXISTS {name} WITH (FORCE)");
    own.batch_execute(&gone).unwrap();
    own.batch_execute(&format!("CREATE DATABASE {name}"))
        .unwrap();
    dbio_postgres::Conn::connect(&outside)
        .unwrap()
        .batch_execute(
            "CREATE TABLE visits(id int, note text, bought text);
             INSERT INTO visits SELECT g, 'visit, number ' || g, CASE WHEN g % 3 = 0 THEN 'yes' ELSE 'no' END
               FROM generate_series(1, 30000) g;",
        )
        .unwrap();
    let p = People::new(&url);
    let console = Console::start(&url, Options::default(), "");
    let a = console.addr;
    let crew = Arc::new(Crew::default());
    let mut there = ["Left", "Right"].map(|name| {
        let (id, token) = register(a, &p.owner, &format!("{name} {}", p.suffix));
        let machine = Machine::start(&console.url(), &token, &crew);
        until("the worker to join", || console.is_online(&id));
        let on = format!(r#"{{"id":"{id}","readData":true}}"#);
        answered(a, &p.owner, "WorkerService/SetWorkerReadData", &on);
        (id, Some(machine))
    });
    let connect = |name: &str, via: &[&str]| {
        let body = serde_json::json!({
            "name": name,
            "kind": "postgres",
            "settings": { "raw": true, "via": via },
            "secret": outside,
        });
        let made = answered(
            a,
            &p.owner,
            "ConnectionService/CreateConnection",
            &body.to_string(),
        );
        made["connection"]["id"].as_str().unwrap().to_owned()
    };
    let through = connect("Through", &[&there[0].0, &there[1].0]);
    let straight = connect("Straight", &[]);
    let create = |connection: &str, query: &str| {
        let body = serde_json::json!({
            "name": "Visits",
            "kind": "DATASET_KIND_TABLE",
            "target": "bought",
            "connection": { "connectionId": connection },
            "query": query,
        });
        let made = answered(
            a,
            &p.owner,
            "DatasetService/CreateDataset",
            &body.to_string(),
        );
        assert_eq!(made["dataset"]["rows"], "30000", "{made}");
        made["dataset"]["id"].as_str().unwrap().to_owned()
    };
    let plain = "select id, note, bought from visits";
    let want = stored(&console, &create(&straight, plain));
    assert!(stored(&console, &create(&through, plain)) == want);

    // The first worker leaves after it sent some rows: the second starts
    // over, and no row is there twice.
    let slow = format!("{plain} where id not between 9000 and 9150 or pg_sleep(0.01) is not null");
    let id = std::thread::scope(|threads| {
        let made = threads.spawn(|| create(&through, &slow));
        std::thread::sleep(Duration::from_millis(700));
        assert!(!made.is_finished());
        drop(there[0].1.take());
        made.join().unwrap()
    });
    assert!(!console.is_online(&there[0].0) && console.is_online(&there[1].0));
    assert!(stored(&console, &id) == want);

    // Read again on demand, and looked at before it is kept.
    answered(a, &p.owner, "DatasetService/RefreshDataset", &by_id(&id));
    let body = serde_json::json!({
        "connection": { "connectionId": through },
        "query": plain,
        "answer": "bought",
    });
    let look = |method: &str| answered(a, &p.owner, method, &body.to_string());
    let shown = look("DatasetService/ProfileData");
    assert_eq!(shown["profile"]["rows"], "30000", "{shown}");
    let (status, body) = ask(
        a,
        &p.owner,
        "DatasetService/CreateDataset",
        &serde_json::json!({
            "name": "Nothing",
            "kind": "DATASET_KIND_TABLE",
            "connection": { "connectionId": through },
            "query": "select * from nope",
        })
        .to_string(),
    );
    assert_eq!(status, 400, "{body}");
    assert!(body["message"].as_str().unwrap().contains("relation"));
    drop(there);
    drop(console);
    own.batch_execute(&gone).unwrap();
}
