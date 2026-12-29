// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Both ends of the link over a real connection: the worker program joins
//! a server on this machine and does its work with small stand-ins for the
//! models, the teaching and the databases.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::cell::Cell;
use std::collections::HashMap;
use std::net::{SocketAddr, TcpListener};
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use kinetio::time::{sleep, timeout};
use kinetio::JoinHandle;
use kinetio_http::grpc::{Call, GrpcService, Routes, Status};
use kinetio_http::{serve_on, Config as ServerConfig, Shutdown};
use mimir_api::mimir::v1 as pb;
use mimir_cluster::worker::{
    self, Answers, Config, Crew, Key, Model, Prediction, Progress, ReadDone, ReadFailed, Reading,
    ReadsData, RowsOut, Run, Tasks, Teaches, Unanswered,
};
use mimir_cluster::{
    Error, Failed, Hooks, Join, Options, Pool, Question, Rows, Sample, Source, Split, Stop, Why,
    Worker,
};

const MIB: usize = 1 << 20;

async fn within<F: std::future::Future>(f: F) -> F::Output {
    timeout(Duration::from_secs(20), f)
        .await
        .expect("still waiting after twenty seconds")
}

/// The server's side, taking the tokens "one", "two" and "three".
struct Links(Pool);

struct AnyKey;

impl Hooks for AnyKey {
    async fn verify(&self, _: &pb::Hello) -> Result<(), Status> {
        Ok(())
    }
    fn linked(&self) {}
    fn sample(&self, _: Sample) {}
}

impl GrpcService for Links {
    const NAME: &'static str = "mimir.v1.WorkerService";

    async fn call(&self, method: &str, call: Call<'_>) -> Result<(), Status> {
        assert_eq!(method, "Link");
        let token = call.request().header("authorization").unwrap_or_default();
        let id = token.strip_prefix("Bearer ").unwrap_or_default().to_owned();
        if !["one", "two", "three"].contains(&id.as_str()) {
            return Err(Status::unauthenticated("no such worker"));
        }
        let join = Join {
            worker: Worker {
                name: id.clone(),
                id,
                read_data: true,
                ..Worker::default()
            },
            ..Join::default()
        };
        call.bidi(async |requests, sink| self.0.serve(requests, sink, join, &AnyKey).await)
            .await
    }
}

/// A server on this core.
struct Server {
    pool: Pool,
    addr: SocketAddr,
    shutdown: Shutdown,
}

impl Server {
    fn start() -> Server {
        Server::at(TcpListener::bind("127.0.0.1:0").unwrap())
    }

    fn at(listener: TcpListener) -> Server {
        let addr = listener.local_addr().unwrap();
        let shutdown = Shutdown::new();
        let pool = Pool::new(Options {
            read_wait: Duration::from_millis(200),
            ..Options::default()
        });
        let routes = Routes::new()
            .max_message_size(1 << 30)
            .add_service(Links(pool.clone()));
        let handle = shutdown.clone();
        kinetio::spawn(async move {
            serve_on(
                listener.into(),
                routes,
                ServerConfig::default(),
                Some(handle),
            )
            .await
            .unwrap();
        });
        Server {
            pool,
            addr,
            shutdown,
        }
    }

    fn config(&self, token: &str) -> Config {
        Config {
            server: format!("http://{}", self.addr),
            token: token.to_owned(),
            capacity: 2,
            key: Some(Key::new().unwrap()),
            ..Config::default()
        }
    }

    /// Starts a worker on this core and waits until it has joined.
    async fn join(&self, token: &str, crew: Crew) -> Joined {
        self.join_as(self.config(token), crew).await
    }

    async fn join_as(&self, config: Config, crew: Crew) -> Joined {
        let (stop, token) = (Stop::new(), config.token.clone());
        let told = stop.clone();
        let done = kinetio::spawn(async move { worker::run(config, crew, &told).await });
        within(async {
            while !self.pool.online(&token) {
                sleep(Duration::from_millis(2)).await;
            }
        })
        .await;
        Joined { stop, done }
    }
}

struct Joined {
    stop: Stop,
    done: JoinHandle<Result<Why, String>>,
}

impl Joined {
    async fn leave(self) -> Why {
        self.stop.stop(Why::Asked);
        within(self.done).await.unwrap().unwrap()
    }
}

/// Answers with the sum of its input and the length of its weights.
#[derive(Default)]
struct Sums {
    held: Mutex<HashMap<String, (String, usize)>>,
    loads: AtomicUsize,
}

impl Answers for Sums {
    fn architectures(&self) -> Vec<String> {
        vec!["sum".to_owned()]
    }

    fn load(&self, model: &Model, weights: Vec<u8>) -> Result<(), String> {
        if weights == b"broken" {
            return Err("the file is broken".to_owned());
        }
        self.loads.fetch_add(1, Ordering::Relaxed);
        let held = (model.version.clone(), weights.len());
        self.held.lock().unwrap().insert(model.id.clone(), held);
        Ok(())
    }

    fn unload(&self, model: &Model) {
        self.held.lock().unwrap().remove(&model.id);
    }

    fn answer(&self, model: &Model, input: &[f32]) -> Result<Prediction, Unanswered> {
        assert!(input != [13.0], "unlucky");
        let held = self.held.lock().unwrap().get(&model.id).cloned();
        let (_, size) = held
            .filter(|(version, _)| *version == model.version)
            .ok_or(Unanswered::NeedWeights)?;
        assert_eq!(model.labels, ["yes", "no"]);
        Ok(Prediction {
            output: vec![input.iter().sum(), size as f32],
            probabilities: vec![0.25, 0.75],
        })
    }
}

/// Teaches by averaging its own number with the group's until stopped or
/// done, or fails as the text of its table says.
struct Slow;

impl Teaches for Slow {
    fn architectures(&self) -> Vec<String> {
        vec!["sum".to_owned()]
    }

    fn in_groups(&self) -> Vec<String> {
        vec!["sum".to_owned()]
    }

    fn teach(&self, task: pb::TrainTask, run: &Run) -> Result<pb::TrainResult, String> {
        match task.csv.as_slice() {
            b"fail" => return Err("the table is empty".to_owned()),
            b"panic" => panic!("a hole in the table"),
            b"forever" => {
                for step in 1.. {
                    if run.stopped().is_some() {
                        return Ok(pb::TrainResult::default());
                    }
                    run.progress(Progress {
                        epoch: 1,
                        step,
                        ..Progress::default()
                    });
                    std::thread::sleep(Duration::from_millis(1));
                }
            }
            _ => {}
        }
        let mut mine = vec![1.0f32; 4];
        if let Some(group) = run.group() {
            assert_eq!(group.size, 2);
            for _ in 0..50 {
                mine.fill(group.rank as f32);
                mine = group.mean(mine, 1.0 + 2.0 * group.rank as f64)?;
            }
        }
        for epoch in 1..=3 {
            run.progress(Progress {
                epoch,
                steps: 10,
                ..Progress::default()
            });
        }
        Ok(pb::TrainResult {
            weights: mine.iter().flat_map(|v| v.to_le_bytes()).collect(),
            fresh: true,
            ..pb::TrainResult::default()
        })
    }
}

/// Reads made-up tables, until dropped.
#[derive(Default)]
struct Tables {
    running: Rc<Cell<usize>>,
}

struct Counted(Rc<Cell<usize>>);

impl Drop for Counted {
    fn drop(&mut self) {
        self.0.set(self.0.get() - 1);
    }
}

impl ReadsData for Tables {
    fn read<'a>(&'a self, task: &'a pb::ReadTask, rows: &'a mut RowsOut) -> Reading<'a> {
        Box::pin(async move {
            self.running.set(self.running.get() + 1);
            let _counted = Counted(self.running.clone());
            let many: usize = match task.query.as_str() {
                "bad" => {
                    return Err(ReadFailed {
                        message: "no such table".to_owned(),
                        bad_query: true,
                    })
                }
                "wait" => std::future::pending().await,
                n => n.parse().unwrap(),
            };
            if task.op != "rows" {
                return Ok(ReadDone {
                    result: b"[]".to_vec(),
                    ..ReadDone::default()
                });
            }
            rows.begin(vec!["n".to_owned(), "text".to_owned()]);
            let mut row = Vec::new();
            for n in 0..many {
                row.extend([n.to_string(), "some text".to_owned()]);
                if !rows.add(&mut row).await {
                    break;
                }
            }
            Ok(ReadDone {
                found: format!("{many} rows"),
                ..ReadDone::default()
            })
        })
    }
}

fn answers() -> (Arc<Sums>, Crew) {
    let sums = Arc::new(Sums::default());
    let crew = Crew {
        answers: Some(sums.clone()),
        ..Crew::default()
    };
    (sums, crew)
}

fn everyone() -> Crew {
    Crew {
        answers: Some(Arc::new(Sums::default())),
        teaches: Some(Arc::new(Slow)),
        reads: Some(Rc::new(Tables::default())),
    }
}

async fn ask(pool: &Pool, input: &[f32], weights: &[u8]) -> Result<Vec<f32>, Error> {
    let (labels, trace) = (["yes", "no"].map(str::to_owned), HashMap::new());
    let question = Question {
        model_id: "m",
        version: "1",
        worker_id: "",
        architecture: "sum",
        input_shape: &[2],
        labels: &labels,
        input,
        trace: &trace,
    };
    let deadline = Instant::now() + Duration::from_secs(10);
    let answer = pool
        .predict(&question, deadline, async || Ok(weights.to_vec()))
        .await;
    match answer {
        Ok(answer) => Ok(answer.expect("no worker for it").output),
        Err(Failed { error, .. }) => Err(error),
    }
}

fn task(csv: &str) -> pb::TrainTask {
    pb::TrainTask {
        job_id: "job".to_owned(),
        architecture: "sum".to_owned(),
        csv: csv.as_bytes().to_vec(),
        ..pb::TrainTask::default()
    }
}

#[kinetio::test]
async fn a_worker_answers_questions() {
    let server = Server::start();
    let (sums, crew) = answers();
    let joined = server.join("one", crew).await;
    let status = server.pool.statuses().remove(0);
    assert!(!status.hello.trains && !status.hello.reads_data);
    assert!(status.hello.stats.is_some() && status.hello.memory_bytes > 0);

    let weights = vec![7; 3 * MIB]; // more than one HTTP/2 window
    let answer = within(ask(&server.pool, &[1.0, 2.0], &weights)).await;
    assert_eq!(answer.unwrap(), [3.0, (3 * MIB) as f32]);
    for _ in 0..20 {
        let answer = within(ask(&server.pool, &[2.0, 2.0], &[])).await;
        assert_eq!(answer.unwrap()[0], 4.0);
    }
    assert_eq!(sums.loads.load(Ordering::Relaxed), 1);
    // The handler lost it, so the weights come once more.
    sums.held.lock().unwrap().clear();
    let answer = within(ask(&server.pool, &[1.0, 1.0], &[1, 2])).await;
    assert_eq!(answer.unwrap(), [2.0, 2.0]);
    // A model that panics fails alone.
    let error = within(ask(&server.pool, &[13.0], &[])).await.unwrap_err();
    let text = "the worker hit an internal error in a prediction with sum: unlucky";
    assert!(error.to_string().contains(text), "{error}");
    assert!(within(ask(&server.pool, &[1.0], &[])).await.is_ok());
    // One the server deleted is let go.
    server.pool.forget("m", "");
    within(async {
        while !sums.held.lock().unwrap().is_empty() {
            sleep(Duration::from_millis(2)).await;
        }
    })
    .await;
    let error = within(ask(&server.pool, &[1.0], b"broken")).await;
    assert!(error
        .unwrap_err()
        .to_string()
        .contains("the file is broken"));
    assert_eq!(joined.leave().await, Why::Asked);
    server.shutdown.shutdown();
}

#[kinetio::test]
async fn a_worker_teaches_and_can_be_stopped() {
    let server = Server::start();
    let joined = server.join("one", everyone()).await;
    let teach = async |csv: &str, stop: &Stop| {
        let mut heard = Vec::new();
        let taught = within(server.pool.train("", task(csv), stop, |p| {
            heard.push((p.epoch, p.step));
            if csv == "forever" {
                stop.stop(Why::Asked);
            }
        }))
        .await;
        (taught.map(Option::unwrap), heard)
    };
    let (taught, heard) = teach("1", &Stop::new()).await;
    let taught = taught.unwrap();
    assert_eq!(taught.worker, "one");
    assert!(taught.result.fresh && taught.result.weights.len() == 16);
    assert_eq!(heard, [(1, 0), (2, 0), (3, 0)]);

    let error = |t: Result<_, Failed>| t.err().unwrap().error.to_string();
    let failed = teach("fail", &Stop::new()).await.0;
    assert!(error(failed).contains("the table is empty"));
    let failed = teach("panic", &Stop::new()).await.0;
    assert!(error(failed)
        .contains("the worker hit an internal error in training sum: a hole in the table"));

    let (stopped, heard) = teach("forever", &Stop::new()).await;
    assert_eq!(stopped.unwrap_err().error, Error::Stopped);
    assert_eq!(heard, [(1, 1)]);
    // Its place is free again.
    assert!(teach("1", &Stop::new()).await.0.is_ok());
    joined.leave().await;
    server.shutdown.shutdown();
}

#[kinetio::test]
async fn two_workers_teach_one_run() {
    let server = Server::start();
    let one = server.join("one", everyone()).await;
    let two = server.join("two", everyone()).await;
    let split = Split { most: 2, least: 2 };
    let stop = Stop::new();
    let group = server.pool.train_group(split, task("1"), &stop, |_| {});
    let taught = within(group).await.unwrap().unwrap();
    // The means of 0 and 1, counting 1 and 3.
    let weights = [0.75f32; 4].map(f32::to_le_bytes).concat();
    assert_eq!(taught.result.weights, weights);
    one.leave().await;
    two.leave().await;
    server.shutdown.shutdown();
}

#[derive(Default)]
struct Keep(Vec<Vec<String>>, usize);

impl Rows for Keep {
    fn begin(&mut self, columns: Vec<String>) -> Result<(), Error> {
        assert_eq!(columns, ["n", "text"]);
        Ok(())
    }
    fn room(&self) -> usize {
        self.1 - self.0.len()
    }
    async fn add(&mut self, mut rows: Vec<Vec<String>>) {
        self.0.append(&mut rows);
    }
}

#[kinetio::test]
async fn a_worker_reads_databases() {
    let server = Server::start();
    let tables = Tables::default();
    let running = tables.running.clone();
    let crew = Crew {
        reads: Some(Rc::new(tables)),
        ..Crew::default()
    };
    let joined = server.join("one", crew).await;
    let source = Source {
        workers: &["one".to_owned()],
        driver: "postgres",
        dsn: "somewhere",
    };
    let read = async |query: &str, most: usize| {
        let mut keep = Keep(Vec::new(), most);
        let found = within(server.pool.rows(&source, query, &mut keep)).await;
        found.map(|found| (found, keep.0))
    };
    let (found, rows) = read("10000", usize::MAX).await.unwrap();
    assert_eq!((found.as_str(), rows.len()), ("10000 rows", 10_000));
    assert!(rows
        .iter()
        .enumerate()
        .all(|(n, row)| row[0] == n.to_string() && row[1] == "some text"));
    // Enough is enough: the worker stops reading.
    let (_, rows) = read("100000000", 5000).await.unwrap();
    assert_eq!(rows.len(), 5000);
    assert_eq!(read("0", usize::MAX).await.unwrap().1.len(), 0);
    let bad = read("bad", usize::MAX).await.unwrap_err();
    assert!(bad.is_bad_query() && bad.to_string().contains("no such table"));
    let tables = server.pool.describe(&source, "tables", "0", b"").await;
    assert_eq!(tables.unwrap(), b"[]");
    // A read nobody waits for is dropped.
    let waiting = timeout(Duration::from_millis(100), read("wait", usize::MAX)).await;
    assert!(waiting.is_err());
    within(async {
        while running.get() > 0 {
            sleep(Duration::from_millis(2)).await;
        }
    })
    .await;
    joined.leave().await;
    server.shutdown.shutdown();
}

#[kinetio::test]
async fn a_worker_comes_back() {
    let server = Server::start();
    let joined = server.join("one", everyone()).await;
    // A run is under way when the link ends; the worker gives it up.
    let pool = server.pool.clone();
    let run = kinetio::spawn(async move {
        let stop = Stop::new();
        pool.train("", task("forever"), &stop, |_| {}).await
    });
    within(async {
        while server.pool.statuses().iter().all(|s| s.tasks.is_empty()) {
            sleep(Duration::from_millis(2)).await;
        }
    })
    .await;
    // The server starts again in its old place.
    server.pool.close();
    let error = within(run).await.unwrap().unwrap_err().error;
    assert!(error.is_lost(), "{error}");
    server.shutdown.shutdown();
    let server = within(async {
        loop {
            match TcpListener::bind(server.addr) {
                Ok(listener) => return Server::at(listener),
                Err(_) => sleep(Duration::from_millis(5)).await,
            }
        }
    })
    .await;
    within(async {
        while !server.pool.online("one") {
            sleep(Duration::from_millis(5)).await;
        }
    })
    .await;
    assert!(within(ask(&server.pool, &[1.0], &[1])).await.is_ok());
    joined.leave().await;
    server.shutdown.shutdown();
}

#[kinetio::test]
async fn an_idle_worker_leaves() {
    let server = Server::start();
    let config = Config {
        exit_when_idle: Some(Duration::from_millis(200)),
        tasks: Tasks::Serve,
        ..server.config("one")
    };
    let joined = server.join_as(config, everyone()).await;
    assert!(!server.pool.can_train("sum", ""));
    assert_eq!(within(joined.done).await.unwrap(), Ok(Why::Idle));
    within(async {
        while server.pool.online("one") {
            sleep(Duration::from_millis(2)).await;
        }
    })
    .await;
    server.shutdown.shutdown();
}

#[kinetio::test]
async fn a_worker_nobody_knows_keeps_away() {
    let server = Server::start();
    let (stop, config) = (Stop::new(), server.config("who"));
    let told = stop.clone();
    let run = kinetio::spawn(async move { worker::run(config, everyone(), &told).await });
    sleep(Duration::from_millis(300)).await;
    assert!(server.pool.statuses().is_empty());
    stop.stop(Why::Asked);
    assert_eq!(within(run).await.unwrap(), Ok(Why::Asked));
    server.shutdown.shutdown();
}
