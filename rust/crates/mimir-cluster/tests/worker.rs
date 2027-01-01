// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Both ends of the link over a real connection: the worker program joins
//! a server on this machine and does its work with small stand-ins for the
//! models, the teaching and the databases.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod line;

use std::cell::Cell;
use std::collections::HashMap;
use std::future::{poll_fn, Future};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::task::Poll;
use std::time::{Duration, Instant};

use kinetio::time::{sleep, timeout};
use kinetio::JoinHandle;
use kinetio_http::grpc::{Call, Code, GrpcService, Sink, Status, Streaming};
use kinetio_http::{serve_on, Config as ServerConfig, HeaderList, Shutdown};
use line::{framed, serve, within, AnyKey, ByHand, Links};
use mimir_api::mimir::v1 as pb;
use mimir_cluster::worker::{
    self, Answers, Config, Crew, Key, Model, Prediction, Progress, ReadDone, ReadFailed, Reading,
    ReadsData, RowsOut, Run, Tasks, Teaches, Unanswered,
};
use mimir_cluster::{
    Error, Failed, Join, Options, Pool, Question, Rows, Source, Split, Stop, Why, Worker,
};
use pb::link_request::Body as Say;
use pb::link_response::Body as Order;

const MIB: usize = 1 << 20;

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
        let read_wait = Duration::from_millis(200);
        Server::with(
            listener,
            Options {
                read_wait,
                ..Options::default()
            },
        )
    }

    fn with(listener: TcpListener, options: Options) -> Server {
        let addr = listener.local_addr().unwrap();
        let shutdown = Shutdown::new();
        let pool = Pool::new(options);
        serve(Links(pool.clone()), listener, shutdown.clone());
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
            b"large" => {
                return Ok(pb::TrainResult {
                    weights: vec![7; LARGE],
                    ..pb::TrainResult::default()
                })
            }
            b"panic" => panic!("a hole in the table"),
            b"huge" => {
                if let Some(group) = run.group() {
                    let values = vec![0.0; worker::MAX_REPLY_BYTES / 4 + 1];
                    let gone = group.mean(values, 1.0).unwrap_err();
                    assert_eq!(gone, "worker: the group's run has ended");
                    return Err(gone);
                }
                return Ok(pb::TrainResult {
                    weights: vec![0; worker::MAX_REPLY_BYTES + 1],
                    ..pb::TrainResult::default()
                });
            }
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

/// Remembers which jobs it taught, and which it was told to forget.
#[derive(Default)]
struct Keeps(Mutex<Vec<String>>);

impl Keeps {
    fn note(&self, what: &str, job: &str) {
        self.0.lock().unwrap().push(format!("{what} {job}"));
    }

    /// Waits until it was told just this.
    async fn heard(&self, want: &[&str]) {
        within(async {
            while *self.0.lock().unwrap() != want {
                sleep(Duration::from_millis(2)).await;
            }
        })
        .await;
    }
}

impl Teaches for Keeps {
    fn architectures(&self) -> Vec<String> {
        vec!["sum".to_owned()]
    }

    fn in_groups(&self) -> Vec<String> {
        Vec::new()
    }

    fn teach(&self, task: pb::TrainTask, _: &Run) -> Result<pb::TrainResult, String> {
        self.note("taught", &task.job_id);
        Ok(pb::TrainResult::default())
    }

    fn forget(&self, job_id: &str) {
        self.note("forgot", job_id);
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
                "huge" => {
                    return Ok(ReadDone {
                        result: vec![0; worker::MAX_REPLY_BYTES + 1],
                        ..ReadDone::default()
                    })
                }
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
    ask_for(pool, "1", input, weights, Duration::from_secs(10)).await
}

async fn ask_for(
    pool: &Pool,
    version: &str,
    input: &[f32],
    weights: &[u8],
    patience: Duration,
) -> Result<Vec<f32>, Error> {
    let labels = ["yes", "no"].map(str::to_owned);
    let question = Question {
        model_id: "m",
        version,
        worker_id: "",
        architecture: "sum",
        input_shape: &[2],
        labels: &labels,
        input,
    };
    let deadline = Instant::now() + patience;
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

/// A console behind a proxy that speaks HTTP/1.1 to it, as Cloudflare
/// does: the gRPC link is answered 505, and a WebSocket is taken.
struct Behind(Pool);

impl kinetio_http::Service for Behind {
    async fn call(&self, _: kinetio_http::Request<'_>) -> kinetio_http::Response {
        kinetio_http::Response::text("")
            .status(kinetio_http::StatusCode::HTTP_VERSION_NOT_SUPPORTED)
    }

    fn is_stream(&self, _: &kinetio_http::Request<'_>) -> bool {
        true
    }

    async fn call_stream(
        &self,
        req: kinetio_http::Request<'_>,
        body: kinetio_http::stream::BodyReader,
        response: kinetio_http::stream::ResponseWriter,
    ) {
        if req.method() != kinetio_http::Method::Get {
            // As the console answers gRPC over HTTP/1.1, before the body.
            let status = kinetio_http::StatusCode::HTTP_VERSION_NOT_SUPPORTED;
            return response.respond(status, HeaderList::new());
        }
        use mimir_cluster::socket::{close_for, SocketIn, SocketOut, PATH, PROTOCOL};
        assert_eq!(req.path(), PATH);
        let token = req.header("authorization").unwrap_or_default();
        let id = token.strip_prefix("Bearer ").unwrap_or_default().to_owned();
        let socket = kinetio_http::ws::accept_with_protocols(&req, body, response, &[PROTOCOL]);
        let socket = Rc::new(socket.unwrap().into_shared());
        assert_eq!(socket.protocol(), Some(PROTOCOL));
        socket.set_max_message(worker::MAX_REPLY_BYTES);
        let join = Join {
            worker: Worker {
                name: id.clone(),
                id,
                ..Worker::default()
            },
            ..Join::default()
        };
        let (incoming, outgoing) = (
            SocketIn::new(socket.clone()),
            SocketOut::new(socket.clone()),
        );
        let ended = self.0.serve(incoming, outgoing, join, &AnyKey).await;
        let (code, reason) = close_for(&ended);
        socket.close(code, &reason).await;
    }
}

#[kinetio::test]
async fn a_worker_behind_a_proxy_without_http2_links_with_a_websocket() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let shutdown = Shutdown::new();
    let pool = Pool::new(Options::default());
    let behind = Behind(pool.clone());
    let served = serve_on(
        listener.into(),
        behind,
        ServerConfig::default(),
        Some(shutdown.clone()),
    );
    kinetio::spawn(async move { served.await.unwrap() });
    let server = Server {
        pool,
        addr,
        shutdown,
    };
    let (sums, crew) = answers();
    let joined = server.join("one", crew).await;
    // More than one frame each way.
    let weights = vec![7; 3 * MIB];
    let answer = within(ask(&server.pool, &[1.0, 2.0], &weights)).await;
    assert_eq!(answer.unwrap(), [3.0, (3 * MIB) as f32]);
    for _ in 0..20 {
        let answer = within(ask(&server.pool, &[2.0, 2.0], &[])).await;
        assert_eq!(answer.unwrap()[0], 4.0);
    }
    assert_eq!(sums.loads.load(Ordering::Relaxed), 1);
    assert_eq!(joined.leave().await, Why::Asked);
    server.shutdown.shutdown();
}

/// A worker says so when it has another version of the model than the one
/// it is asked for, as after a handover that never reached it.
#[kinetio::test]
async fn a_worker_answers_with_the_version_it_is_asked_for() {
    let server = Server::start();
    let (sums, crew) = answers();
    let joined = server.join("one", crew).await;
    let ask = async |version, weights, patience| {
        ask_for(&server.pool, version, &[1.0], weights, patience).await
    };
    let long = Duration::from_secs(10);
    let old = within(ask("old", b"1", long)).await;
    assert_eq!(old.unwrap(), [1.0, 1.0]);
    // Whoever asks gives up before the question has left.
    let mut given_up = Box::pin(ask("new", b"22", long));
    let begun = poll_fn(|cx| Poll::Ready(given_up.as_mut().poll(cx).is_pending())).await;
    assert!(begun);
    drop(given_up);
    let new = within(ask("new", b"22", long)).await;
    assert_eq!(new.unwrap(), [1.0, 2.0]);
    let old = within(ask("old", b"1", long)).await;
    assert_eq!(old.unwrap(), [1.0, 1.0]);
    assert_eq!(sums.loads.load(Ordering::Relaxed), 3);
    joined.leave().await;
    server.shutdown.shutdown();
}

/// What is larger than the console reads fails its task alone. The link,
/// and all else that goes on over it, stays.
#[kinetio::test]
async fn what_is_too_large_to_send_fails_alone() {
    let server = Server::start();
    let one = server.join("one", everyone()).await;
    let two = server.join("two", everyone()).await;
    let since = || -> Vec<_> { server.pool.statuses().iter().map(|s| s.since).collect() };
    let linked = since();
    let stop = Stop::new();
    let pool = server.pool.clone();
    let other = kinetio::spawn({
        let stop = stop.clone();
        async move { pool.train("one", task("forever"), &stop, |_| {}).await }
    });
    let never = Stop::new();
    let run = server.pool.train("one", task("huge"), &never, |_| {});
    let error = within(run).await.unwrap_err().error.to_string();
    assert!(error.contains("which is too large to send back"), "{error}");
    let split = Split { most: 2, least: 2 };
    let run = server.pool.train_group(split, task("huge"), &never, |_| {});
    let error = within(run).await.unwrap_err().error.to_string();
    assert!(
        error.contains("too large for workers to train together"),
        "{error}"
    );
    let source = Source {
        workers: &["one".to_owned()],
        driver: "postgres",
        dsn: "somewhere",
    };
    let read = server.pool.describe(&source, "tables", "huge", b"");
    let error = within(read).await.unwrap_err().to_string();
    assert!(error.contains("which is too large to send"), "{error}");
    assert_eq!(since(), linked);
    // The run beside them goes on, and the places are free again.
    assert!(!other.is_finished());
    stop.stop(Why::Asked);
    assert_eq!(
        within(other).await.unwrap().unwrap_err().error,
        Error::Stopped
    );
    let run = server.pool.train("two", task("1"), &never, |_| {});
    assert!(within(run).await.is_ok());
    one.leave().await;
    two.leave().await;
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

/// A console that takes the results of its runs, but not all of them well.
struct Careless {
    keeps: Arc<Keeps>,
    links: Cell<usize>,
}

impl GrpcService for Careless {
    const NAME: &'static str = "mimir.v1.WorkerService";

    async fn call(&self, _: &str, call: Call<'_>) -> Result<(), Status> {
        self.links.set(self.links.get() + 1);
        call.bidi(async |hear, say| {
            hear.message().await?; // the hello
            tell(say, Order::Welcome(pb::Welcome::default())).await?;
            result_of("lost", true, hear, say).await?;
            if self.links.get() == 1 {
                return Err(Status::unavailable("gone before it was kept"));
            }
            let let_go = |job: &str, received| {
                let task_id = job.to_owned();
                Order::Cancel(pb::CancelTask { task_id, received })
            };
            tell(say, let_go("lost", true)).await?;
            let so_far = ["taught lost", "taught lost", "forgot lost"];
            self.keeps.heard(&so_far).await;
            // Someone stops this one while its result is on its way.
            result_of("stopped", true, hear, say).await?;
            tell(say, let_go("stopped", false)).await?;
            // An older console confirms nothing.
            result_of("old", false, hear, say).await?;
            while hear.message().await?.is_some() {}
            Ok(())
        })
        .await
    }
}

async fn tell(say: &mut Sink<'_, pb::LinkResponse>, order: Order) -> Result<(), Status> {
    say.send(&pb::LinkResponse { body: Some(order) }).await
}

/// Has the worker teach a job, until its result is here.
async fn result_of(
    job: &str,
    confirms: bool,
    hear: &mut Streaming<pb::LinkRequest>,
    say: &mut Sink<'_, pb::LinkResponse>,
) -> Result<(), Status> {
    let run = pb::TrainTask {
        task_id: job.to_owned(),
        job_id: job.to_owned(),
        confirms,
        ..task("1")
    };
    tell(say, Order::Train(run)).await?;
    while let Some(said) = hear.message().await? {
        if let Some(Say::TrainResult(result)) = said.body {
            assert_eq!((result.task_id.as_str(), result.error.as_str()), (job, ""));
            return Ok(());
        }
    }
    Err(Status::cancelled("the worker left"))
}

/// A run whose result never arrived comes again, so the worker keeps its
/// checkpoint until the console says that it has it.
#[kinetio::test]
async fn what_a_run_kept_goes_once_its_result_has_arrived() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let (keeps, shutdown) = (Arc::new(Keeps::default()), Shutdown::new());
    let console = Careless {
        keeps: keeps.clone(),
        links: Cell::new(0),
    };
    serve(console, listener, shutdown.clone());
    let config = Config {
        server: format!("http://{addr}"),
        token: "one".to_owned(),
        key: Some(Key::new().unwrap()),
        ..Config::default()
    };
    let crew = Crew {
        teaches: Some(keeps.clone()),
        ..Crew::default()
    };
    let stop = Stop::new();
    let told = stop.clone();
    let done = kinetio::spawn(async move { worker::run(config, crew, &told).await });
    let all = [
        "taught lost",
        "taught lost",
        "forgot lost",
        "taught stopped",
        "taught old",
        "forgot old",
    ];
    keeps.heard(&all).await;
    assert_eq!(Joined { stop, done }.leave().await, Why::Asked);
    shutdown.shutdown();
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

/// What takes a slow line about two and a half seconds.
const LARGE: usize = 1600 << 10;

/// Carries what comes from one side to the other, until it is told to stop
/// or a side hangs up. A slow line takes 16 KiB every 25 milliseconds.
fn carry(mut from: TcpStream, mut to: TcpStream, slow: bool) {
    let mut piece = vec![0; 16 << 10];
    while let Ok(n @ 1..) = from.read(&mut piece) {
        if to.write_all(&piece[..n]).is_err() {
            break;
        }
        if slow {
            std::thread::sleep(Duration::from_millis(25));
        }
    }
    let _ = to.shutdown(std::net::Shutdown::Write);
}

/// A line to `server` that is slow for what goes down to the worker, or for
/// what goes up from it; where a worker reaches it.
fn slow_line(server: SocketAddr, down: bool) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        let (worker, _) = listener.accept().unwrap();
        let server = TcpStream::connect(server).unwrap();
        let (from, to) = (worker.try_clone().unwrap(), server.try_clone().unwrap());
        let up = std::thread::spawn(move || carry(from, to, !down));
        carry(server, worker, down);
        up.join().unwrap();
    });
    addr
}

/// Has a worker that leaves after a second without work teach a run over a
/// slow line, and returns what it made. It leaves all the same after that.
async fn teach_over_a_slow_line(csv: &[u8], down: bool) -> Vec<u8> {
    let server = Server::start();
    let line = slow_line(server.addr, down);
    let config = Config {
        server: format!("http://{line}"),
        exit_when_idle: Some(Duration::from_secs(1)),
        ..server.config("one")
    };
    let joined = server.join_as(config, everyone()).await;
    let run = pb::TrainTask {
        csv: csv.to_vec(),
        ..task("")
    };
    let stop = Stop::new();
    let started = Instant::now();
    let taught = within(server.pool.train("", run, &stop, |_| {})).await;
    let taught = taught.unwrap().unwrap();
    assert!(started.elapsed() > Duration::from_secs(2), "a quick line");
    assert_eq!(within(joined.done).await.unwrap(), Ok(Why::Idle));
    server.shutdown.shutdown();
    taught.result.weights
}

/// A worker that is still being sent a run isn't idle.
#[kinetio::test]
async fn a_worker_stays_while_a_run_is_on_its_way_to_it() {
    let made = teach_over_a_slow_line(&vec![b'1'; LARGE], true).await;
    assert_eq!(made.len(), 16);
}

/// Nor is one whose result is still on its way back.
#[kinetio::test]
async fn a_worker_stays_until_what_it_made_has_left() {
    let made = teach_over_a_slow_line(b"large", false).await;
    assert!(made == vec![7; LARGE]);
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

/// A large result over a slow line takes longer than a worker may be silent.
/// It is waited for as long as some of it keeps coming, and no longer.
#[kinetio::test]
async fn a_slow_line_is_no_silence() {
    let idle = Duration::from_secs(1);
    let options = Options {
        idle,
        ..Options::default()
    };
    let server = Server::with(TcpListener::bind("127.0.0.1:0").unwrap(), options);
    let mut worker = ByHand::join(&server.pool, server.addr, "one", pb::Hello::default()).await;

    let result = framed(Say::TrainResult(pb::TrainResult {
        task_id: "nobody waits for it".to_owned(),
        weights: vec![7; 500_000],
        ..pb::TrainResult::default()
    }));
    let began = Instant::now();
    for piece in result.chunks(result.len() / 15) {
        sleep(idle / 10).await;
        worker.link.write(piece).await.unwrap();
    }
    assert!(began.elapsed() > idle);
    sleep(idle / 10).await;
    assert!(server.pool.online("one"));

    // It falls silent in the middle of the next one.
    let rest = result.get(..100_000).unwrap();
    worker.link.write(rest).await.unwrap();
    let began = Instant::now();
    while within(worker.link.read(&mut worker.came)).await.unwrap() > 0 {}
    assert!(began.elapsed() > idle / 2);
    let end = Status::from_headers(&worker.link.trailers().unwrap()).unwrap();
    assert_eq!(end.code(), Code::DeadlineExceeded);
    assert_eq!(end.message(), "The worker stopped sending heartbeats.");
    assert!(!server.pool.online("one"));
    server.shutdown.shutdown();
}
