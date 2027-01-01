// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The connected workers and who gets which work. One [`Pool`] is shared by
//! every core. What it knows sits behind one mutex, held only to look and to
//! count, never while waiting or while a message is made.

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use kinetio::sync::mpsc::{self, Receiver, Sender, TrySendError};
use kinetio::time::sleep_until;
use mimir_api::mimir::v1 as pb;
use pb::link_request::Body as Reply;
use pb::link_response::Body as Order;

use crate::ahead::Ahead;
use crate::error::Error;
use crate::event::{lock, Bell, Stop, Why};
use crate::parcel::{Parcel, LARGE};
use crate::room::{Memory, Need, Promise, Room, LOOK};

/// How long a link may stay silent before its worker is taken for dead:
/// three missed heartbeats.
pub const DEFAULT_IDLE: Duration = Duration::from_secs(45);

/// How many messages wait for a link's writer before callers wait too.
pub(crate) const ORDERS: usize = 16;

/// How many of a task's replies wait for its caller before the link does.
const REPLIES: usize = 16;

/// How long something large is held up by what its worker was sent before,
/// at most. That has long left by then, though the worker says nothing of
/// it.
const HELD_UP: Duration = Duration::from_secs(600);

/// Memory pressure as a worker reports it in its stats.
const PRESSURE_HIGH: i32 = 1;
const PRESSURE_CRITICAL: i32 = 2;

/// How often a worker's stats are kept for its charts.
const SAMPLE_EVERY: Duration = Duration::from_secs(60);

/// How long the pool waits for things.
#[derive(Debug, Clone, Copy)]
pub struct Options {
    /// How long a link may go without a message before it is dropped.
    pub idle: Duration,
    /// How long a read waits for one of its workers to connect.
    pub read_wait: Duration,
    /// How long one worker may take over a read.
    pub read_limit: Duration,
}

impl Default for Options {
    fn default() -> Options {
        Options {
            idle: DEFAULT_IDLE,
            read_wait: crate::read::READ_WAIT,
            read_limit: crate::read::READ_LIMIT,
        }
    }
}

/// What the pool has to know of a registered worker.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Worker {
    pub id: String,
    pub name: String,
    /// What the console tells it to take: "all", "train", "serve", or ""
    /// to leave it to the worker.
    pub tasks: String,
    /// Whether it reads databases for the connections that name it.
    pub read_data: bool,
}

/// Who is on the other end of a new link.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Join {
    pub worker: Worker,
    pub addr: String,
    /// How the link is protected, for display.
    pub security: String,
    pub tls_version: String,
}

/// What a worker is doing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Work {
    /// Answering with a model.
    Predict { model_id: String },
    /// Teaching one.
    Train { job_id: String },
}

/// Something a worker is doing, and since when.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Task {
    pub work: Work,
    pub started: DateTime<Utc>,
}

/// What the pool knows about one connected worker.
#[derive(Debug, Clone)]
pub struct Status {
    pub join: Join,
    pub hello: Arc<pb::Hello>,
    pub busy: usize,
    pub since: DateTime<Utc>,
    pub stats: Option<pb::Stats>,
    pub tasks: Vec<Task>,
    /// What the worker takes now: what it said, narrowed by what the
    /// console told it to take.
    pub trains: bool,
    pub training_only: bool,
    /// The version of each model the worker is known to hold, by model id.
    pub loaded: HashMap<String, String>,
}

/// One minute of a worker's stats.
#[derive(Debug, Clone, PartialEq)]
pub struct Sample {
    pub time: DateTime<Utc>,
    pub cpu_percent: f64,
    pub memory_used: i64,
    pub memory_total: i64,
    pub disk_used: i64,
    pub disk_total: i64,
    pub busy: usize,
    pub capacity: i32,
}

/// The set of connected workers. Clones share it.
#[derive(Clone)]
pub struct Pool(pub(crate) Arc<Shared>);

pub(crate) struct Shared {
    pub options: Options,
    /// Lets in what is large and goes to workers.
    room: Arc<Room>,
    state: Mutex<State>,
    /// Rings whenever a slot may have come free or a worker changed.
    freed: Bell,
    closing: Stop,
}

#[derive(Default)]
struct State {
    seq: u64,
    links: BTreeMap<u64, Link>,
    /// Why the runs ended that this side ended itself, by link and task,
    /// until whoever waited for them has heard.
    ended: BTreeMap<(u64, u64), Error>,
}

/// What a worker was sent of a model.
struct Sent {
    version: String,
    /// It has answered with this version, or said that it is loaded.
    sure: bool,
}

/// Whether a worker has a version of a model.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Has {
    Yes,
    /// It was sent it, and no word came back. A question that names the
    /// version finds out.
    Perhaps,
    /// It is on its way to it.
    Soon,
    No,
}

/// One worker's link, as every core sees it. The stream itself stays with
/// the task that serves it.
struct Link {
    join: Join,
    hello: Arc<pb::Hello>,
    since: DateTime<Utc>,
    /// To the task that writes the stream.
    orders: Sender<Parcel>,
    /// Messages that found `orders` full and whose sender can't wait,
    /// such as a cancel from a caller that is gone. At most one for each
    /// task, model and unsettled run the link has.
    late: Vec<Parcel>,
    /// What it was sent and may not have read yet.
    ahead: Ahead,
    /// Told when the worker is deleted.
    deleted: Stop,
    /// Its machine is about to be removed: it gets no more work.
    retired: bool,
    busy: usize,
    seq: u64,
    /// What the worker has of each model.
    sent: HashMap<String, Sent>,
    /// The version of each that is on its way to it.
    loading: HashMap<String, String>,
    waiting: HashMap<u64, Sender<Reply>>,
    tasks: HashMap<u64, Task>,
    /// The runs whose result came and isn't stored yet, by job, and the
    /// task each was. The worker can make it again until it is told.
    unsettled: HashMap<String, u64>,
    reads: usize,
    stats: Option<pb::Stats>,
    sampled: Option<Instant>,
}

impl Link {
    /// Whether it takes training runs.
    fn trains(&self) -> bool {
        self.hello.trains && self.join.worker.tasks != "serve" && !self.retired
    }

    /// Whether it takes no predictions.
    fn training_only(&self) -> bool {
        self.hello.training_only || self.join.worker.tasks == "train"
    }

    fn runs(&self, architecture: &str) -> bool {
        self.hello.architectures.iter().any(|a| a == architecture)
    }

    /// Whether it could take work of this kind if it had room.
    fn could(&self, want: &Want<'_>) -> bool {
        !self.retired
            && (want.worker_id.is_empty() || self.join.worker.id == want.worker_id)
            && self.runs(want.architecture)
            && (if want.train {
                self.trains()
            } else {
                !self.training_only()
            })
    }

    fn capacity(&self) -> usize {
        usize::try_from(self.hello.capacity).unwrap_or(0)
    }

    fn pressure(&self) -> i32 {
        self.stats.as_ref().map_or(0, |s| s.memory_pressure)
    }

    fn is(&self, worker_id: &str) -> bool {
        self.join.worker.id == worker_id
    }

    /// Whether its worker has this version of a model.
    fn has(&self, model_id: &str, version: &str) -> Has {
        match self.sent.get(model_id).filter(|s| s.version == version) {
            Some(sent) if sent.sure => Has::Yes,
            Some(_) => Has::Perhaps,
            None if self.loading.get(model_id).is_some_and(|v| v == version) => Has::Soon,
            None => Has::No,
        }
    }

    /// Registers a listener for replies and returns its number.
    fn listen(&mut self, replies: usize) -> (u64, Receiver<Reply>) {
        let (tx, rx) = mpsc::channel(replies);
        self.seq = self.seq.wrapping_add(1);
        self.waiting.insert(self.seq, tx);
        (self.seq, rx)
    }
}

/// The work a link is wanted for.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Want<'a> {
    pub architecture: &'a str,
    pub train: bool,
    /// Only this worker, when set.
    pub worker_id: &'a str,
}

/// How well a link suits: the larger, the better.
type Rank = (bool, i32, std::cmp::Reverse<usize>);

/// The link to give work to: of those that have room, one whose memory
/// isn't running out, then (for a run) an idle one with the most GPUs,
/// since a run trains on all of them at once, then the least busy. One
/// short of memory takes no runs.
fn best(state: &State, want: &Want<'_>) -> Option<u64> {
    let mut best: Option<(u64, Rank)> = None;
    for (&id, link) in &state.links {
        let pressure = link.pressure();
        if !link.could(want)
            || link.busy >= link.capacity()
            || (want.train && pressure >= PRESSURE_HIGH)
        {
            continue;
        }
        let gpus = if want.train && link.busy == 0 {
            link.hello.gpus
        } else {
            0
        };
        let rank = (
            pressure < PRESSURE_CRITICAL,
            gpus,
            std::cmp::Reverse(link.busy),
        );
        if best.as_ref().is_none_or(|(_, b)| rank > *b) {
            best = Some((id, rank));
        }
    }
    best.map(|(id, _)| id)
}

/// Whether a run had its machine for most of the `hours` one may be up.
/// Another would give it a third more at best.
fn had_most(run: &Task, now: DateTime<Utc>, hours: Duration) -> bool {
    let had = (now - run.started).to_std().unwrap_or_default();
    had >= hours / 4 * 3
}

/// Ends the training runs of a link for `why`, which whoever waits for them
/// hears in place of that the link was lost. Dropping what it returns,
/// outside the lock, wakes them.
fn end_runs(
    ended: &mut BTreeMap<(u64, u64), Error>,
    (id, link): (u64, &mut Link),
    why: impl Fn(&Task) -> Error,
) -> Vec<Sender<Reply>> {
    let runs = link.tasks.iter();
    let runs = runs.filter(|(_, t)| matches!(t.work, Work::Train { .. }));
    let mut waiting = Vec::new();
    for (&task, run) in runs {
        if let Some(caller) = link.waiting.remove(&task) {
            ended.insert((id, task), why(run));
            waiting.push(caller);
        }
    }
    waiting
}

/// What asking for a slot came to.
pub(crate) enum Reserved {
    Slot(Slot),
    /// Every link that could is full.
    Full,
    /// No connected worker could.
    Nobody,
}

impl fmt::Debug for Pool {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Pool").finish_non_exhaustive()
    }
}

impl Default for Pool {
    fn default() -> Pool {
        Pool::new(Options::default())
    }
}

impl Pool {
    /// A pool without workers. What it sends them may take any memory.
    pub fn new(options: Options) -> Pool {
        Pool::with(options, Room::default())
    }

    /// A pool without workers that makes what is large, such as a run or a
    /// model for one of them, only when `memory` has room for it.
    pub fn within(options: Options, memory: Arc<dyn Memory>) -> Pool {
        Pool::with(options, Room::within(memory))
    }

    fn with(options: Options, room: Room) -> Pool {
        Pool(Arc::new(Shared {
            options,
            room: Arc::new(room),
            state: Mutex::default(),
            freed: Bell::default(),
            closing: Stop::new(),
        }))
    }

    /// Ends every link and refuses new ones, for a server shutting down.
    /// Workers reconnect once it is back.
    pub fn close(&self) {
        let runs: Vec<Sender<Reply>> = self.change(|s| {
            let State { links, ended, .. } = s;
            let links = links.iter_mut().map(|(id, l)| (*id, l));
            links
                .flat_map(|link| end_runs(ended, link, |_| Error::LetGo))
                .collect()
        });
        drop(runs);
        self.0.closing.stop(Why::Asked);
    }

    /// Told when the pool closes.
    pub(crate) fn closing(&self) -> &Stop {
        &self.0.closing
    }

    /// Where to ask for the memory of something large.
    pub(crate) fn room(&self) -> &Arc<Room> {
        &self.0.room
    }

    fn read<T>(&self, f: impl FnOnce(&State) -> T) -> T {
        f(&lock(&self.0.state))
    }

    fn change<T>(&self, f: impl FnOnce(&mut State) -> T) -> T {
        f(&mut lock(&self.0.state))
    }

    /// Whether any link passes `test`.
    fn any(&self, test: impl Fn(&Link) -> bool) -> bool {
        self.read(|s| s.links.values().any(test))
    }

    /// Whether a connected worker with room answers with this
    /// architecture; with a worker id, whether that worker does.
    pub fn can_predict(&self, architecture: &str, worker_id: &str) -> bool {
        self.has_room(architecture, false, worker_id)
    }

    /// Whether a connected worker with room trains this architecture;
    /// with a worker id, whether that worker does.
    pub fn can_train(&self, architecture: &str, worker_id: &str) -> bool {
        self.has_room(architecture, true, worker_id)
    }

    fn has_room(&self, architecture: &str, train: bool, worker_id: &str) -> bool {
        let want = Want {
            architecture,
            train,
            worker_id,
        };
        self.read(|s| best(s, &want).is_some())
    }

    /// The connected workers that train this architecture in groups, busy
    /// or not, each once.
    pub fn group_workers(&self, architecture: &str) -> Vec<String> {
        self.read(|s| {
            let mut out: Vec<String> = Vec::new();
            for link in s.links.values().filter(|l| in_groups(l, architecture)) {
                if !out.contains(&link.join.worker.id) {
                    out.push(link.join.worker.id.clone());
                }
            }
            out
        })
    }

    /// Whether a worker has a link open.
    pub fn online(&self, worker_id: &str) -> bool {
        self.any(|l| l.is(worker_id))
    }

    /// How many training tasks the connected workers take at once.
    pub fn train_slots(&self) -> usize {
        self.read(|s| {
            s.links
                .values()
                .filter(|l| l.trains())
                .fold(0usize, |n, l| n.saturating_add(l.capacity()))
        })
    }

    /// Whether a connected worker takes training runs and no predictions.
    /// A model it trains must run elsewhere.
    pub fn training_only(&self, worker_id: &str) -> bool {
        self.any(|l| l.is(worker_id) && l.training_only())
    }

    /// Every connected worker, the longest connected first.
    pub fn statuses(&self) -> Vec<Status> {
        self.read(|s| s.links.values().map(status).collect())
    }

    /// Changes what a connected worker takes, at once. Work already on it
    /// finishes.
    pub fn set_tasks(&self, worker_id: &str, tasks: &str) {
        self.update(worker_id, |w| w.tasks = tasks.to_owned());
    }

    /// Turns on or off whether a connected worker reads databases. A read
    /// already running finishes.
    pub fn set_read_data(&self, worker_id: &str, on: bool) {
        self.update(worker_id, |w| w.read_data = on);
    }

    fn update(&self, worker_id: &str, set: impl Fn(&mut Worker)) {
        self.change(|s| {
            for link in s.links.values_mut().filter(|l| l.is(worker_id)) {
                set(&mut link.join.worker);
            }
        });
        // One told to answer may take predictions that wait.
        self.0.freed.ring();
    }

    /// Lets go of a worker whose machine is about to be removed: it gets no
    /// more work, and its training runs end now rather than with its link.
    /// `hours` is how long the machine was allowed, when it goes because
    /// they are up. A run that had it for most of them has no use for
    /// another, and says so. One it took on later starts again on the next,
    /// which counts as a lost worker: it can't go on like that for ever.
    pub fn retire(&self, worker_id: &str, hours: Option<Duration>) {
        let now = Utc::now();
        let why = |run: &Task| match hours {
            None => Error::LetGo,
            Some(hours) if had_most(run, now, hours) => Error::OutOfHours(hours),
            Some(_) => Error::LinkLost,
        };
        let runs: Vec<Sender<Reply>> = self.change(|s| {
            let State { links, ended, .. } = s;
            let mut runs = Vec::new();
            for (&id, link) in links.iter_mut().filter(|(_, l)| l.is(worker_id)) {
                link.retired = true;
                runs.extend(end_runs(ended, (id, link), why));
            }
            runs
        });
        drop(runs);
        self.0.freed.ring();
    }

    /// Ends every link of a worker, for one that was deleted.
    pub fn drop_worker(&self, worker_id: &str) {
        let gone: Vec<(Link, Vec<Sender<Reply>>)> = self.change(|s| {
            let State { links, ended, .. } = s;
            let ids: Vec<u64> = links
                .iter()
                .filter(|(_, l)| l.is(worker_id))
                .map(|(id, _)| *id)
                .collect();
            let mut gone = Vec::with_capacity(ids.len());
            for id in ids {
                if let Some(mut link) = links.remove(&id) {
                    let runs = end_runs(ended, (id, &mut link), |_| Error::LetGo);
                    gone.push((link, runs));
                }
            }
            gone
        });
        // Dropping a link ends the wait of everyone it owed a reply.
        for (link, _runs) in gone {
            link.deleted.stop(Why::Asked);
        }
        self.0.freed.ring();
    }

    /// Adds a link whose worker was told welcome.
    pub(crate) fn join(&self, join: Join, hello: pb::Hello, orders: Sender<Parcel>) -> Seat {
        let deleted = Stop::new();
        let mut link = Link {
            join,
            since: Utc::now(),
            orders,
            late: Vec::new(),
            ahead: Ahead::default(),
            deleted: deleted.clone(),
            retired: false,
            busy: 0,
            seq: 0,
            sent: HashMap::new(),
            loading: HashMap::new(),
            waiting: HashMap::new(),
            tasks: HashMap::new(),
            unsettled: HashMap::new(),
            reads: 0,
            stats: None,
            sampled: None,
            hello: Arc::new(hello),
        };
        let first = note(&mut link, None);
        let id = self.change(|s| {
            s.seq = s.seq.wrapping_add(1);
            s.links.insert(s.seq, link);
            s.seq
        });
        self.0.freed.ring();
        Seat {
            pool: self.clone(),
            id,
            deleted,
            first,
        }
    }

    /// Takes a slot for `work` on the best link for it. Choosing and
    /// taking are one step, so two callers can't both take the last slot.
    pub(crate) fn reserve(&self, want: &Want<'_>, work: impl FnOnce() -> Work) -> Reserved {
        self.change(|s| {
            let Some(link) = best(s, want).and_then(|id| Some((id, s.links.get_mut(&id)?))) else {
                return if s.links.values().any(|l| l.could(want)) {
                    Reserved::Full
                } else {
                    Reserved::Nobody
                };
            };
            Reserved::Slot(self.open(link, work()))
        })
    }

    /// Takes a slot like [`Pool::reserve`], waiting while every link that
    /// could is full, so a burst queues rather than fails. `None` when
    /// nobody could. The caller bounds the wait.
    pub(crate) async fn reserve_wait(
        &self,
        want: &Want<'_>,
        work: impl Fn() -> Work,
    ) -> Option<Slot> {
        loop {
            let heard = self.0.freed.rings();
            match self.reserve(want, &work) {
                Reserved::Slot(slot) => return Some(slot),
                Reserved::Nobody => return None,
                Reserved::Full => self.0.freed.after(heard).await,
            }
        }
    }

    /// Takes a slot of the link for `work`.
    fn open(&self, (id, link): (u64, &mut Link), work: Work) -> Slot {
        let (task, replies) = link.listen(REPLIES);
        link.busy += 1;
        link.tasks.insert(
            task,
            Task {
                work,
                started: Utc::now(),
            },
        );
        self.line(id, link, task, replies, Holds::Slot)
    }

    fn line(
        &self,
        id: u64,
        link: &Link,
        task: u64,
        replies: Receiver<Reply>,
        holds: Holds,
    ) -> Slot {
        Slot {
            pool: self.clone(),
            link: id,
            task,
            worker: link.join.worker.name.clone(),
            orders: link.orders.clone(),
            replies,
            holds,
            tell: false,
        }
    }

    /// Whether [`Pool::reserve_group`] would find workers now, and how many
    /// connected ones could take the run, free or not.
    pub(crate) fn can_group(&self, architecture: &str, least: usize) -> (bool, usize) {
        self.read(|s| {
            let (free, could) = group(s, architecture, least);
            (!free.is_empty(), could)
        })
    }

    /// Takes a slot on up to `most` workers that train `architecture` in
    /// groups, the least busy first, one link for each worker, when at
    /// least `least` of them are free, or every one connected that could
    /// when fewer are, and at least two. It takes none otherwise. The
    /// number is how many connected workers could take the run, free or
    /// not.
    pub(crate) fn reserve_group(
        &self,
        architecture: &str,
        most: usize,
        least: usize,
        work: &Work,
    ) -> (Vec<Slot>, usize) {
        self.change(|s| {
            let (free, could) = group(s, architecture, least);
            let slots = free
                .into_iter()
                .take(most)
                .filter_map(|id| Some(self.open((id, s.links.get_mut(&id)?), work.clone())))
                .collect();
            (slots, could)
        })
    }

    /// Whether the worker of a link has this version of a model.
    pub(crate) fn has(&self, link: u64, model_id: &str, version: &str) -> Has {
        self.read(|s| {
            let link = s.links.get(&link);
            link.map_or(Has::No, |l| l.has(model_id, version))
        })
    }

    /// Notes that this version of a model is on its way to a link's worker,
    /// for as long as what it returns is kept.
    pub(crate) fn sending(&self, link: u64, model_id: &str, version: &str) -> Sending {
        self.change(|s| {
            if let Some(l) = s.links.get_mut(&link) {
                l.loading.insert(model_id.to_owned(), version.to_owned());
            }
        });
        Sending {
            pool: self.clone(),
            link,
            model_id: model_id.to_owned(),
            version: version.to_owned(),
        }
    }

    /// A line to each worker that answers with this architecture (with a
    /// worker id, that one only) and neither has nor is being sent this
    /// version of the model. It counts as on its way from now on.
    pub(crate) fn cold(
        &self,
        architecture: &str,
        worker_id: &str,
        model_id: &str,
        version: &str,
    ) -> Vec<Slot> {
        let want = Want {
            architecture,
            train: false,
            worker_id,
        };
        self.change(|s| {
            let mut out = Vec::new();
            for (&id, link) in s.links.iter_mut().filter(|(_, l)| l.could(&want)) {
                if link.has(model_id, version) != Has::No {
                    continue;
                }
                link.loading.insert(model_id.to_owned(), version.to_owned());
                let (task, replies) = link.listen(1);
                let sending = Sending {
                    pool: self.clone(),
                    link: id,
                    model_id: model_id.to_owned(),
                    version: version.to_owned(),
                };
                out.push(self.line(id, link, task, replies, Holds::Loading(sending)));
            }
            out
        })
    }

    /// Tells every connected worker that was sent a model to let go of
    /// it, for one deleted or moved, so its weights don't sit in workers'
    /// memory until their caches fill. `keep`, when set, is the worker it
    /// runs on now, which is left alone.
    pub fn forget(&self, model_id: &str, keep: &str) {
        self.change(|s| {
            for link in s.links.values_mut() {
                if !keep.is_empty() && link.is(keep) {
                    continue;
                }
                let sent = link.sent.remove(model_id).is_some();
                if sent || link.loading.contains_key(model_id) {
                    let forget = pb::ForgetModel {
                        model_id: model_id.to_owned(),
                    };
                    post(link, Order::Forget(forget));
                }
            }
        });
    }

    /// Says what became of the result of a run that [`Pool::train`] brought:
    /// whether it is `stored`, or not wanted any more. Until then its worker
    /// keeps what it would make the result from again, should this server go
    /// down before it has stored it. One that isn't told, as its link ended
    /// or the result was lost, goes on from there when it gets the run again.
    pub fn settle(&self, job_id: &str, stored: bool) {
        self.change(|s| {
            for (&id, link) in &mut s.links {
                let Some(task) = link.unsettled.remove(job_id) else {
                    continue;
                };
                if stored {
                    let done = pb::CancelTask {
                        task_id: task_id(id, task),
                        received: true,
                    };
                    post(link, Order::Cancel(done));
                }
            }
        });
    }

    /// The link to read through: of the workers named, the connected ones
    /// that can read data, are told to and weren't tried yet, the one with
    /// the fewest reads running, earlier names first on a tie. With none
    /// it waits a while for one to connect.
    pub(crate) async fn read_line(
        &self,
        workers: &[String],
        tried: &mut Vec<u64>,
        replies: usize,
    ) -> Result<Slot, Error> {
        let look = async {
            loop {
                let heard = self.0.freed.rings();
                if let Some(slot) = self.reader(workers, tried, replies) {
                    return Ok(slot);
                }
                if self.0.closing.asked().is_some() {
                    return Err(Error::NoReader);
                }
                self.0.freed.after(heard).await;
            }
        };
        kinetio::time::timeout(self.0.options.read_wait, look)
            .await
            .unwrap_or(Err(Error::NoReader))
    }

    fn reader(&self, workers: &[String], tried: &mut Vec<u64>, replies: usize) -> Option<Slot> {
        self.change(|s| {
            let ranked = s.links.iter().filter_map(|(&id, l)| {
                let rank = workers.iter().position(|w| *w == l.join.worker.id)?;
                let reads = l.hello.reads_data && l.join.worker.read_data && !tried.contains(&id);
                reads.then_some((l.reads, rank, id))
            });
            let (_, _, id) = ranked.min()?;
            let link = s.links.get_mut(&id)?;
            tried.push(id);
            link.reads += 1;
            let (task, rx) = link.listen(replies);
            Some(self.line(id, link, task, rx, Holds::Read))
        })
    }
}

/// How a task is named on the wire.
fn task_id(link: u64, task: u64) -> String {
    format!("{link}-{task}")
}

/// Whether a link trains `architecture` together with others. A worker of
/// the Go version doesn't: it goes through the examples in another order and
/// averages other numbers, so what the two made together would be a model of
/// neither. Only workers of this version say that they check versions, which
/// is how one is told from the other.
fn in_groups(link: &Link, architecture: &str) -> bool {
    link.trains()
        && link.hello.checks_version
        && link.runs(architecture)
        && link
            .hello
            .group_architectures
            .iter()
            .any(|a| a == architecture)
}

/// The free links to teach `architecture` over together, the least busy
/// first and one for each worker, if they are as many as
/// [`Pool::reserve_group`] wants. The number is how many workers could.
fn group(state: &State, architecture: &str, least: usize) -> (Vec<u64>, usize) {
    let mut seen: Vec<&str> = Vec::new();
    let mut free: Vec<(usize, &str, u64)> = Vec::new();
    let links = state.links.iter();
    for (&id, link) in links.filter(|(_, l)| in_groups(l, architecture)) {
        let worker = &link.join.worker;
        if seen.contains(&worker.id.as_str()) {
            continue;
        }
        seen.push(&worker.id);
        if link.busy < link.capacity() && link.pressure() < PRESSURE_HIGH {
            free.push((link.busy, &worker.name, id));
        }
    }
    let could = seen.len();
    if free.len() < 2 || free.len() < least.min(could) {
        return (Vec::new(), could);
    }
    free.sort_unstable();
    (free.into_iter().map(|(_, _, id)| id).collect(), could)
}

fn status(link: &Link) -> Status {
    let mut tasks: Vec<Task> = link.tasks.values().cloned().collect();
    tasks.sort_by_key(|t| t.started);
    Status {
        join: link.join.clone(),
        hello: link.hello.clone(),
        busy: link.busy,
        since: link.since,
        stats: link.stats.clone(),
        tasks,
        trains: link.trains(),
        training_only: link.training_only(),
        loaded: link
            .sent
            .iter()
            .filter(|(_, sent)| sent.sure)
            .map(|(id, sent)| (id.clone(), sent.version.clone()))
            .collect(),
    }
}

/// Hands a link a message without waiting: into its queue, or beside it
/// when that is full, where the writer looks after every message.
fn post(link: &mut Link, order: Order) {
    if let Err(TrySendError::Full(parcel)) = link.orders.try_send(order.into()) {
        link.late.push(parcel);
        // The writer may have emptied the queue since: an empty message
        // has it look. A queue still full has it look anyway.
        let _ = link.orders.try_send(Parcel::default());
    }
}

/// Keeps a worker's latest stats, or those of its hello, and makes a
/// sample of them once a minute.
fn note(link: &mut Link, stats: Option<pb::Stats>) -> Option<Sample> {
    let stats = stats.or_else(|| match &link.stats {
        None => link.hello.stats.clone(),
        Some(_) => None,
    })?;
    let now = Instant::now();
    let due = link
        .sampled
        .is_none_or(|t| now.duration_since(t) >= SAMPLE_EVERY);
    let sample = due.then(|| Sample {
        time: Utc::now(),
        cpu_percent: stats.cpu_percent,
        memory_used: stats.memory_used_bytes,
        memory_total: stats.memory_total_bytes,
        disk_used: stats.disk_used_bytes,
        disk_total: stats.disk_total_bytes,
        busy: link.busy,
        capacity: link.hello.capacity,
    });
    if due {
        link.sampled = Some(now);
    }
    link.stats = Some(stats);
    sample
}

/// A link's place in the pool, held by the task that serves its stream.
/// Dropping it takes the link out and ends every wait for its replies.
pub(crate) struct Seat {
    pool: Pool,
    id: u64,
    /// Told when the worker is deleted.
    pub deleted: Stop,
    /// The sample its hello made.
    pub first: Option<Sample>,
}

impl Seat {
    /// Keeps the worker's stats; the sample to store, about once a minute.
    pub fn note(&self, stats: Option<pb::Stats>) -> Option<Sample> {
        self.pool
            .change(|s| note(s.links.get_mut(&self.id)?, Some(stats?)))
    }

    /// Notes that the worker said something of the task named, which it has
    /// read then. Returns who waits for that, if anyone still does.
    pub fn replied(&self, task_id: &str) -> Option<Sender<Reply>> {
        let task = self.task(task_id)?;
        self.pool.change(|s| {
            let link = s.links.get_mut(&self.id)?;
            link.ahead.read(task);
            link.waiting.get(&task).cloned()
        })
    }

    fn task(&self, task_id: &str) -> Option<u64> {
        let (link, task) = task_id.split_once('-')?;
        (link.parse() == Ok(self.id))
            .then(|| task.parse().ok())
            .flatten()
    }

    /// Whether a message is still worth sending: a task nobody waits for
    /// any more isn't, nor is a message with nothing in it. One that is
    /// counts as sent.
    pub fn sends(&self, parcel: &Parcel) -> bool {
        let Some(task_id) = parcel.task() else {
            return !parcel.is_empty();
        };
        let Some(task) = self.task(task_id) else {
            return false;
        };
        self.pool.change(|s| {
            let link = s.links.get_mut(&self.id);
            let Some(link) = link.filter(|l| l.waiting.contains_key(&task)) else {
                return false;
            };
            link.ahead.sent(task, parcel.size());
            true
        })
    }

    /// Whether someone still waits for the task of a message, and it would
    /// be sent behind something that may not have left yet.
    fn held_up(&self, parcel: &Parcel) -> bool {
        let Some(task) = parcel.task().and_then(|id| self.task(id)) else {
            return false;
        };
        self.pool.read(|s| {
            let link = s.links.get(&self.id);
            link.is_some_and(|l| l.ahead.waits() && l.waiting.contains_key(&task))
        })
    }

    /// Waits until a large message can be sent as it is. Behind what hasn't
    /// left yet it would be copied, so it goes once that has, or once there
    /// is memory for the copy: keep what this returns until it was sent.
    /// What comes after it on this link waits with it, [`HELD_UP`] at most.
    pub async fn turn(&self, parcel: &Parcel) -> Option<Promise> {
        let size = parcel.size();
        let until = Instant::now() + HELD_UP;
        while size >= LARGE && self.held_up(parcel) {
            let look = Instant::now() + LOOK;
            if look > until {
                break;
            }
            if let Ok(copy) = self.pool.room().wait(size, Need::Now, look).await {
                return Some(copy);
            }
            // One that there can never be memory for is refused at once.
            sleep_until(look).await;
        }
        None
    }

    /// The messages that didn't fit the queue.
    pub fn late(&self) -> Vec<Parcel> {
        self.pool.change(|s| {
            s.links
                .get_mut(&self.id)
                .map(|l| std::mem::take(&mut l.late))
                .unwrap_or_default()
        })
    }
}

impl Drop for Seat {
    fn drop(&mut self) {
        let gone = self.pool.change(|s| s.links.remove(&self.id));
        drop(gone); // outside the lock: it wakes whoever waits
        self.pool.0.freed.ring();
    }
}

/// A version of a model on its way to a worker, until this is dropped.
/// Meanwhile nobody else sends it. The worker counts as having it only once
/// it has said so, not because it was sent: the message may never leave, or
/// the worker may not be able to load it, and then goes on answering with
/// the version it had.
pub(crate) struct Sending {
    pool: Pool,
    link: u64,
    model_id: String,
    version: String,
}

impl Sending {
    /// Notes that the worker has it: it said so, or answered with it.
    pub fn arrived(&self) {
        self.settle(true);
    }

    fn settle(&self, sure: bool) {
        self.pool.change(|s| {
            let Some(link) = s.links.get_mut(&self.link) else {
                return;
            };
            // Another version may be on its way since, which then counts.
            if link.loading.get(&self.model_id) != Some(&self.version) {
                return;
            }
            link.loading.remove(&self.model_id);
            // One that checks the version of a question can be asked
            // whether it has it, which spares it the weights if it does.
            if sure || link.hello.checks_version {
                let sent = Sent {
                    version: self.version.clone(),
                    sure,
                };
                link.sent.insert(self.model_id.clone(), sent);
            } else {
                link.sent.remove(&self.model_id);
            }
        });
    }
}

impl Drop for Sending {
    fn drop(&mut self) {
        self.settle(false); // nothing is left to do once it arrived
    }
}

/// What a line to a worker holds until it is hung up.
enum Holds {
    /// One of the worker's places for work.
    Slot,
    /// A read, which takes no slot.
    Read,
    /// A model on its way to the worker.
    Loading(Sending),
}

/// A task's line to its worker: where it sends and where replies arrive.
/// Dropping it frees what it holds, and tells the worker to stop when it
/// still works on the task.
pub(crate) struct Slot {
    pool: Pool,
    pub link: u64,
    task: u64,
    /// The worker's name.
    pub worker: String,
    orders: Sender<Parcel>,
    replies: Receiver<Reply>,
    holds: Holds,
    /// Whether the worker has work of ours that nobody would wait for.
    tell: bool,
}

/// Where a task's messages to its worker go in, for one who sends them while
/// another waits for the replies.
pub(crate) struct Inlet {
    pub task_id: String,
    orders: Sender<Parcel>,
}

impl Inlet {
    /// Sends the worker a message, waiting while the link is behind. Why a
    /// link has ended is for whoever waits for the replies to hear.
    pub async fn send(&self, parcel: Parcel) -> Result<(), Error> {
        let sent = self.orders.send(parcel).await;
        sent.map_err(|_| Error::LinkLost)
    }
}

impl Slot {
    /// The task's id on the wire.
    pub fn id(&self) -> String {
        task_id(self.link, self.task)
    }

    /// Sends the worker the task itself, waiting while the link is
    /// behind. From now on hanging up tells the worker to stop.
    pub async fn start(&mut self, task: impl Into<Parcel>) -> Result<(), Error> {
        self.begin();
        let sent = self.orders.send(task.into()).await;
        sent.map_err(|_| self.ended())
    }

    /// Notes that the task is about to be sent.
    fn begin(&mut self) {
        self.tell = !matches!(self.holds, Holds::Loading(_));
    }

    /// Where to send the task and what follows it. From now on hanging up
    /// tells the worker to stop.
    pub fn inlet(&mut self) -> Inlet {
        self.begin();
        Inlet {
            task_id: self.id(),
            orders: self.orders.clone(),
        }
    }

    /// The next reply. The link's end is the only way it ends without
    /// one, or that of a run this side ended, so the caller bounds the
    /// wait.
    pub async fn reply(&mut self) -> Result<Reply, Error> {
        let reply = self.replies.recv().await;
        reply.ok_or_else(|| self.ended())
    }

    /// [`Slot::reply`] for a caller that waits for several lines at once.
    pub fn poll_reply(
        &mut self,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Result<Reply, Error>> {
        let reply = self.replies.poll_recv(cx);
        reply.map(|r| r.ok_or_else(|| self.ended()))
    }

    /// Why no more replies come.
    fn ended(&self) -> Error {
        let why = self
            .pool
            .read(|s| s.ended.get(&(self.link, self.task)).cloned());
        why.unwrap_or(Error::LinkLost)
    }

    /// Notes that the job this task was has its result, which its worker can
    /// make again until [`Pool::settle`] says what became of it.
    pub fn made(&mut self, job_id: String) {
        self.done();
        self.pool.change(|s| {
            if let Some(link) = s.links.get_mut(&self.link) {
                link.unsettled.insert(job_id, self.task);
            }
        });
    }

    /// Asks the worker to stop the task; it still answers.
    pub fn cancel(&mut self) {
        self.tell = false;
        let cancel = pb::CancelTask {
            task_id: self.id(),
            received: false,
        };
        self.pool.change(|s| {
            if let Some(link) = s.links.get_mut(&self.link) {
                post(link, Order::Cancel(cancel));
            }
        });
    }

    /// Notes that the worker has said its last word on the task.
    pub fn done(&mut self) {
        self.tell = false;
    }

    /// Notes that the model on its way arrived.
    pub fn loaded(&self) {
        if let Holds::Loading(sending) = &self.holds {
            sending.arrived();
        }
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        if self.tell {
            self.cancel();
        }
        let freed = self.pool.change(|s| {
            s.ended.remove(&(self.link, self.task));
            let link = s.links.get_mut(&self.link)?;
            match &self.holds {
                Holds::Slot => {
                    link.tasks.remove(&self.task);
                    link.busy = link.busy.saturating_sub(1);
                }
                Holds::Read => link.reads = link.reads.saturating_sub(1),
                Holds::Loading(_) => {} // ends when it is dropped, after this
            }
            link.waiting.remove(&self.task)
        });
        drop(freed);
        self.pool.0.freed.ring();
    }
}
