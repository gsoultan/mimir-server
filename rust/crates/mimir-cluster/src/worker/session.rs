// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! One link of a worker, from hello to its end. Everything here stays on the
//! core the worker runs on; work done on other threads speaks to it over
//! channels.

use mimir_log as log;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::future::Future;
use std::pin::pin;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use kinetio::future::{join, select, Either};
use kinetio::sync::mpsc::{self, Receiver, Sender};
use kinetio::sync::{Notify, Semaphore, SemaphorePermit};
use kinetio::time::{sleep, timeout};
use kinetio_http::grpc::{Code, Status};
use mimir_api::mimir::v1 as pb;
use mimir_os::cpus;
use pb::link_request::Body as Say;
use pb::link_response::Body as Order;

use super::activity::{Activity, Busy};
use super::cache::Cache;
use super::stats::Sampler;
use super::stream::{wants_socket, Inbox, Stream, Unsent};
use super::teach::stopped;
use super::work::aside;
use super::{Machine, Model, Tasks};
use crate::event::{Stop, Why};
use crate::memguard::Level;

/// How often the worker says it is alive.
const HEARTBEAT: Duration = Duration::from_secs(15);

/// How long the server has to take or refuse the worker.
const WELCOME: Duration = Duration::from_secs(60);

/// How long tasks told to stop have before the worker links again without
/// them.
const WIND_DOWN: Duration = Duration::from_secs(60);

/// How many messages wait for the link's writer before the work that
/// makes them does.
const MESSAGES: usize = 16;

/// How a link ended.
pub(super) struct Ended {
    pub why: String,
    /// The server doesn't take this worker.
    pub refused: bool,
}

impl From<Status> for Ended {
    fn from(status: Status) -> Ended {
        Ended {
            refused: matches!(
                status.code(),
                Code::Unauthenticated | Code::PermissionDenied
            ),
            why: status.message().to_owned(),
        }
    }
}

/// Something to tell the server. The work it is about isn't over before it
/// has left, so the worker is busy until this is dropped.
pub(super) struct Word {
    pub message: pb::LinkRequest,
    busy: Option<Busy>,
}

/// Where what a link has to say is queued, by any thread.
#[derive(Debug, Clone)]
pub(super) struct Out {
    queue: Sender<Word>,
    activity: Activity,
}

impl Out {
    pub fn new(queue: Sender<Word>, activity: Activity) -> Out {
        Out { queue, activity }
    }

    /// Queues a message, waiting while the link is behind. False once the
    /// link has ended.
    pub async fn say(&self, body: Say) -> bool {
        // That it is alive says nothing of there being work.
        let work = !matches!(body, Say::Heartbeat(_));
        let word = Word {
            message: pb::LinkRequest { body: Some(body) },
            busy: work.then(|| self.activity.busy()),
        };
        self.queue.send(word).await.is_ok()
    }

    /// Whether the link has ended.
    pub fn is_closed(&self) -> bool {
        self.queue.is_closed()
    }
}

/// A task the worker is doing, or that waits for a place.
struct Running {
    stop: Stop,
    train: bool,
}

/// What the tasks of one link share.
pub(super) struct Link {
    pub machine: Rc<Machine>,
    /// What it takes: the console's choice, else the worker's own.
    pub tasks: Tasks,
    pub models: RefCell<Cache>,
    /// Where each run taught with others gets its means.
    pub groups: RefCell<HashMap<String, Sender<pb::GroupMean>>>,
    /// The job of each run whose result the server hasn't confirmed yet, by
    /// task: one for each run that ended well over this link at most.
    pub unconfirmed: RefCell<HashMap<String, String>>,
    out: Out,
    running: RefCell<HashMap<String, Running>>,
    places: Semaphore,
    reads: Semaphore,
    /// How many tasks were started and haven't ended.
    left: Cell<usize>,
    ended: Notify,
}

/// Runs one link until it ends or `end` is given.
pub(super) async fn serve(machine: &Rc<Machine>, end: &Stop) -> Ended {
    let linking = async {
        match link_up(machine).await {
            Err(why) if wants_socket(&why) && !machine.over_socket.get() => {
                log::info(
                    "worker: the way to the console doesn't pass HTTP/2; linking with a WebSocket",
                    &[("server", (&machine.server).into())],
                );
                machine.over_socket.set(true);
                link_up(machine)
                    .await
                    .map_err(|e| match refused_socket(&e) {
                        true => Status::new(e.code(), format!("{NO_SOCKET} ({})", e.message())),
                        false => e,
                    })
            }
            linked => linked,
        }
    };
    let (stream, inbox, welcome) = match select(pin!(linking), pin!(end.wait())).await {
        Either::Left(Ok(linked)) => linked,
        Either::Left(Err(status)) => return status.into(),
        Either::Right(_) => return Status::cancelled("stopping").into(),
    };
    let (out, queue) = mpsc::channel(MESSAGES);
    let out = Out::new(out, machine.activity.clone());
    let link = Rc::new(Link::new(machine.clone(), &welcome, out));
    log::info(
        "worker: linked",
        &[
            ("server", (&machine.server).into()),
            ("as", (&welcome.name).into()),
            ("tasks", link.tasks.to_string().into()),
        ],
    );
    let ended = link.clone().hold(&stream, inbox, queue, end).await;
    stream.finish();
    drop(stream);
    link.wind_down().await;
    ended.into()
}

/// Why a link failed that went over a WebSocket after HTTP/2 was refused.
const NO_SOCKET: &str =
    "a proxy in front of the console passes the link on over HTTP/1.1, not HTTP/2, \
     and the console didn't take it as a WebSocket either: update the console, or let HTTP/2 \
     through to it (see docs/deploy.md)";

/// Whether the console answered a WebSocket with a status of its own,
/// as one too old to take the link that way does.
fn refused_socket(why: &Status) -> bool {
    why.message().starts_with("the server answered HTTP")
}

/// Opens a link, the way that last worked, and hears the welcome.
async fn link_up(machine: &Machine) -> Result<(Stream, Inbox, pb::Welcome), Status> {
    let (server, tls, secret) = (&machine.server, machine.tls.clone(), &machine.secret);
    let stream = match machine.over_socket.get() {
        true => Stream::open_socket(server, tls, secret).await?,
        false => Stream::open(server, tls, secret).await?,
    };
    let mut inbox = Inbox::default();
    let welcome = timeout(WELCOME, greet(machine, &stream, &mut inbox))
        .await
        .unwrap_or_else(|_| {
            Err(Status::deadline_exceeded(
                "worker: the server didn't say welcome",
            ))
        })?;
    Ok((stream, inbox, welcome))
}

/// Says hello, proves this is the machine the token joined from, and
/// hears whether the server takes it.
async fn greet(
    machine: &Machine,
    stream: &Stream,
    inbox: &mut Inbox,
) -> Result<pb::Welcome, Status> {
    let (_, stats) = read_stats(machine.sampler()).await;
    let hello = pb::Hello {
        stats: Some(stats),
        ..machine.hello.clone()
    };
    // None of this is work: a machine that the server doesn't take, however
    // often it asks, is idle.
    let arrived = || {};
    let say = |body| pb::LinkRequest { body: Some(body) };
    stream.send(&say(Say::Hello(hello))).await?;
    let mut first = stream.next(inbox, arrived).await?.body;
    if let Some(Order::Challenge(ask)) = &first {
        let signature = machine.key.sign(&ask.nonce);
        stream
            .send(&say(Say::Proof(pb::Proof { signature })))
            .await?;
        first = stream.next(inbox, arrived).await?.body;
    }
    match first {
        Some(Order::Welcome(welcome)) => Ok(welcome),
        _ => Err(Status::internal("worker: the server didn't say welcome")),
    }
}

/// Measures the machine off the core: a disk may be slow to answer.
async fn read_stats(mut sampler: Sampler) -> (Sampler, pb::Stats) {
    cpus::aside(move || {
        let stats = sampler.read();
        (sampler, stats)
    })
    .await
}

/// What a task says in place of a message too large for the server, and
/// which task that is. The kinds left out are never large.
fn too_large(message: pb::LinkRequest) -> Option<(String, pb::LinkRequest)> {
    let said = message.body?;
    let id = match &said {
        Say::TrainResult(r) => r.task_id.clone(),
        Say::GroupShare(r) => r.task_id.clone(),
        Say::ReadReply(r) => r.task_id.clone(),
        Say::PredictResult(r) => r.task_id.clone(),
        _ => return None,
    };
    let task_id = id.clone();
    let run = |error: &str| {
        Say::TrainResult(pb::TrainResult {
            task_id: id.clone(),
            error: error.to_owned(),
            ..pb::TrainResult::default()
        })
    };
    let body = match said {
        Say::TrainResult(_) => run("the model it made is over 256 MB, which is too large to send back. Choose a smaller model, or train this one on the console itself"),
        Say::GroupShare(_) => run("this model is over 256 MB, which is too large for workers to train together. Train it on one of them"),
        Say::ReadReply(_) => Say::ReadReply(pb::ReadReply {
            task_id: id,
            done: true,
            error: "what it read is over 256 MB in one piece, which is too large to send. Leave out the largest columns".to_owned(),
            ..pb::ReadReply::default()
        }),
        _ => Say::PredictResult(pb::PredictResult {
            task_id: id,
            error: "the answer is over 256 MB, which is too large to send".to_owned(),
            ..pb::PredictResult::default()
        }),
    };
    Some((task_id, pb::LinkRequest { body: Some(body) }))
}

impl Machine {
    fn sampler(&self) -> Sampler {
        self.sampler.borrow().clone()
    }

    /// Measures the machine, keeping when it did for the next time.
    async fn stats(&self) -> pb::Stats {
        let (sampler, stats) = read_stats(self.sampler()).await;
        self.sampler.replace(sampler);
        stats
    }
}

/// Waits for one of `places` to be free, unless told to stop first.
async fn free(places: &Semaphore, stop: &Stop) -> Result<SemaphorePermit, Why> {
    match select(pin!(places.acquire()), pin!(stop.wait())).await {
        Either::Left(Ok(place)) => Ok(place),
        Either::Left(Err(_)) => Err(Why::Asked), // closed: never done
        Either::Right(why) => Err(why),
    }
}

/// A spawned task of a link: forgotten by it when it ends, however it
/// ends.
struct Started {
    link: Rc<Link>,
    id: String,
    _busy: Busy,
}

impl Drop for Started {
    fn drop(&mut self) {
        self.link.running.borrow_mut().remove(&self.id);
        self.link.left.set(self.link.left.get().saturating_sub(1));
        self.link.ended.notify_waiters();
    }
}

impl Link {
    fn new(machine: Rc<Machine>, welcome: &pb::Welcome, out: Out) -> Link {
        let places = usize::try_from(machine.hello.capacity).unwrap_or(1).max(1);
        Link {
            tasks: match Tasks::parse(&welcome.tasks) {
                Ok(tasks) if !welcome.tasks.is_empty() => tasks,
                _ => machine.tasks,
            },
            models: RefCell::new(Cache::new(machine.cache_bytes)),
            groups: RefCell::default(),
            unconfirmed: RefCell::default(),
            out,
            running: RefCell::default(),
            places: Semaphore::new(places),
            reads: Semaphore::new(machine.reads),
            left: Cell::new(0),
            ended: Notify::new(),
            machine,
        }
    }

    /// Runs the link until either side ends it. Returning lets go of the
    /// queue, which frees whoever still waits to put something on it.
    async fn hold(
        self: Rc<Self>,
        stream: &Stream,
        inbox: Inbox,
        queue: Receiver<Word>,
        end: &Stop,
    ) -> Status {
        let hearing = pin!(self.listen(stream, inbox));
        let speaking = pin!(self.speak(stream, queue));
        let telling = pin!(join(self.beat(), self.mind_memory()));
        let working = select(select(hearing, speaking), telling);
        match select(pin!(end.wait()), working).await {
            Either::Left(_) => Status::cancelled("stopping"),
            Either::Right(Either::Left(Either::Left(status) | Either::Right(status))) => status,
            Either::Right(Either::Right(_)) => Status::internal("the link's timers ended"),
        }
    }

    /// Queues a message, waiting while the link is behind. A link that
    /// ended takes nothing: its server hears of the work's end by that.
    pub async fn say(&self, body: Say) {
        self.out.say(body).await;
    }

    /// Where other threads queue messages.
    pub fn out(&self) -> Out {
        self.out.clone()
    }

    /// Sends what the tasks have to say, in order. The server would end the
    /// link over a message larger than it reads, and with it every other
    /// task, each time this one was tried again: its task fails instead.
    async fn speak(&self, stream: &Stream, mut queue: Receiver<Word>) -> Status {
        while let Some(Word { message, busy }) = queue.recv().await {
            let sent = match stream.send(&message).await {
                Err(Unsent::TooLarge) => match too_large(message) {
                    Some((task_id, instead)) => {
                        // Made again, it would be as large.
                        self.forget(&task_id).await;
                        self.cancel(&task_id);
                        stream.send(&instead).await
                    }
                    None => Ok(()),
                },
                sent => sent,
            };
            if let Err(why) = sent {
                return why.into();
            }
            drop(busy); // it has left
        }
        Status::cancelled("nothing more to say")
    }

    /// Tells a task to stop, if it is still going on. What is kept for a
    /// run stays, even when it has ended: the server may start it again.
    fn cancel(&self, task_id: &str) {
        self.unconfirmed.borrow_mut().remove(task_id);
        if let Some(task) = self.running.borrow().get(task_id) {
            task.stop.stop(Why::Asked);
        }
    }

    /// Has what is kept for a run that ended well go: the server has its
    /// result, or never will.
    pub async fn forget(&self, task_id: &str) {
        let job = self.unconfirmed.borrow_mut().remove(task_id);
        if let Some((job, teaches)) = job.zip(self.machine.crew.teaches.clone()) {
            let _ = aside("clearing up after a run".to_owned(), move || {
                teaches.forget(&job);
                Ok(())
            })
            .await;
        }
    }

    /// Takes the server's orders until the link ends.
    async fn listen(self: &Rc<Self>, stream: &Stream, mut inbox: Inbox) -> Status {
        let arrived = || self.machine.activity.touch();
        loop {
            match stream.next(&mut inbox, arrived).await {
                Err(status) => return status,
                Ok(message) => {
                    if let Some(order) = message.body {
                        self.take(order);
                    }
                }
            }
        }
    }

    fn take(self: &Rc<Self>, order: Order) {
        match order {
            Order::Predict(t) => {
                self.start(t.task_id.clone(), false, |link, stop| async move {
                    if let Ok(_place) = free(&link.places, &stop).await {
                        link.predict(t).await;
                    }
                });
            }
            Order::Train(t) => {
                self.start(t.task_id.clone(), true, |link, stop| async move {
                    match free(&link.places, &stop).await {
                        Ok(_place) => link.train(t, &stop).await,
                        Err(why) => {
                            let result = pb::TrainResult {
                                task_id: t.task_id,
                                ..stopped(why)
                            };
                            link.say(Say::TrainResult(result)).await;
                        }
                    }
                });
            }
            // Loading takes no place: questions keep flowing, answered by
            // the version already here until this one is in.
            Order::Load(t) => {
                self.start(t.task_id.clone(), false, |link, _| async move {
                    link.load(t).await;
                });
            }
            Order::Read(t) => {
                self.start(t.task_id.clone(), false, |link, stop| async move {
                    if let Ok(_place) = free(&link.reads, &stop).await {
                        select(pin!(link.read(t)), pin!(stop.wait())).await;
                    }
                });
            }
            Order::GroupMean(mean) => {
                // A member waits for each mean it asked for, so there is
                // room; a mean nobody waits for is nobody's.
                if let Some(group) = self.groups.borrow().get(&mean.task_id) {
                    let _ = group.try_send(mean);
                }
            }
            Order::Forget(f) => {
                let gone = self.models.borrow_mut().forget(&f.model_id);
                self.unload(gone);
            }
            Order::Cancel(c) if c.received => {
                self.start(c.task_id.clone(), false, |link, _| async move {
                    link.forget(&c.task_id).await;
                });
            }
            Order::Cancel(c) => self.cancel(&c.task_id),
            Order::Welcome(_) | Order::Challenge(_) => {}
        }
    }

    /// Starts a task of its own on this core. The server hands out no more
    /// than the places this worker said it has, and some models and reads
    /// besides.
    fn start<F: Future<Output = ()> + 'static>(
        self: &Rc<Self>,
        id: String,
        train: bool,
        work: impl FnOnce(Rc<Link>, Stop) -> F,
    ) {
        let stop = Stop::new();
        let running = Running {
            stop: stop.clone(),
            train,
        };
        self.running.borrow_mut().insert(id.clone(), running);
        self.left.set(self.left.get().saturating_add(1));
        let started = Started {
            link: self.clone(),
            id,
            _busy: self.machine.activity.busy(),
        };
        let work = work(self.clone(), stop);
        kinetio::spawn(async move {
            let _started = started;
            work.await;
        });
    }

    /// Has the runtime let go of models, off the core: a large one takes
    /// a while to give back.
    pub fn unload(&self, gone: impl IntoIterator<Item = Arc<Model>>) {
        let gone: Vec<Arc<Model>> = gone.into_iter().collect();
        let Some(answers) = self.machine.crew.answers.clone() else {
            return;
        };
        if !gone.is_empty() {
            drop(cpus::aside(move || {
                for model in gone {
                    answers.unload(&model);
                }
            }));
        }
    }

    /// Says how the machine is, every so often.
    async fn beat(&self) {
        loop {
            sleep(HEARTBEAT).await;
            self.beat_once().await;
        }
    }

    async fn beat_once(&self) {
        let stats = Some(self.machine.stats().await);
        self.say(Say::Heartbeat(pb::Heartbeat { stats })).await;
    }

    /// Acts on memory running short: from high on the least recently used
    /// models go (half of them, then all but the last used when critical),
    /// and no new runs start while those here keep going. The server hears
    /// the new level at once, so it sends work elsewhere meanwhile. Memory
    /// that stays critical stops the runs here: they go back to the
    /// server's queue and resume later.
    async fn mind_memory(&self) {
        let memory = &self.machine.memory;
        loop {
            let heard = memory.changes();
            let level = memory.level();
            if level >= Level::High {
                self.shed(level);
            }
            if level == Level::Critical {
                let grace = self.machine.stop_training_after;
                if timeout(grace, memory.changed(heard)).await.is_err() {
                    self.stop_training();
                }
            }
            memory.changed(heard).await;
            self.beat_once().await;
        }
    }

    fn shed(&self, level: Level) {
        let (gone, bytes) = {
            let mut models = self.models.borrow_mut();
            let keep = match level {
                Level::High => models.used() / 2,
                _ => 0,
            };
            models.shed(keep)
        };
        if bytes > 0 {
            log::warn(
                "worker: memory is short; let go of models",
                &[("bytes", bytes.into()), ("level", level.to_string().into())],
            );
        }
        self.unload(gone);
    }

    fn stop_training(&self) {
        let running = self.running.borrow();
        let runs: Vec<&Running> = running.values().filter(|r| r.train).collect();
        for run in &runs {
            run.stop.stop(Why::LowMemory);
        }
        if !runs.is_empty() {
            log::warn(
                "worker: memory stayed critical; stopped training runs, which go back to the console's queue",
                &[("runs", runs.len().into())],
            );
        }
    }

    /// Ends the link's tasks: nobody waits for them any more.
    async fn wind_down(&self) {
        for task in self.running.borrow().values() {
            task.stop.stop(Why::Asked);
        }
        self.groups.borrow_mut().clear(); // no mean comes any more
        let all = async {
            while self.left.get() > 0 {
                self.ended.notified().await;
            }
        };
        if timeout(WIND_DOWN, all).await.is_err() {
            log::warn(
                "worker: tasks still running after their link ended",
                &[("tasks", self.left.get().into())],
            );
        }
        let gone = self.models.borrow_mut().shed_all();
        self.unload(gone);
    }
}
