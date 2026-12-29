// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Joining single questions that arrive together into one batch.
//!
//! Questions queue per model and a few runners take them in turn: each
//! takes every waiting question, up to [`Batching::max`], and runs them
//! together. While the model is idle a question runs at once, alone; once
//! questions come faster than the runners answer them, they wait for a
//! runner and go through in batches, which a small model answers in little
//! more time than one question.
//!
//! The runners are threads of the cache's, one per processor, which all
//! models share: a model takes a turn of one batch and goes to the back of
//! the line. They start when there is work and end after ten idle seconds.
//!
//! A small model answers in less time than it takes to wake a runner and be
//! woken by it. So once a model has shown to be that quick, whoever awaits
//! an answer runs the batch itself, after letting the other tasks of its
//! thread put their questions in it too.

use std::collections::VecDeque;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::task::{Context, Poll, Waker};
use std::time::{Duration, Instant};

use crate::cancel::{lock, Cancel, Hook, Watched};
use crate::error::{Error, Result};
use crate::safe;

/// How predictions to one model are put together into batches, which run
/// as one pass with a row per question.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Batching {
    /// The most questions in a batch; 1 turns batching off.
    pub max: usize,
    /// How long a runner that found fewer than `max` questions waits for
    /// more, trading latency for bigger batches; zero runs at once.
    pub wait: Duration,
}

impl Default for Batching {
    /// Up to 32 questions, without waiting for them.
    fn default() -> Batching {
        Batching {
            max: 32,
            wait: Duration::ZERO,
        }
    }
}

static DEFAULT: Mutex<Option<Batching>> = Mutex::new(None);

/// Sets the batching of every cache that has none of its own (see
/// [`crate::Cache::set_batching`]), such as from the server's flags
/// `-predict-batch` and `-predict-batch-wait`.
pub fn set_default_batching(b: Batching) {
    *lock(&DEFAULT) = Some(b);
}

/// Is told about each batch a cache runs and each model it loads, for
/// metrics. Its methods are called from many threads at once, and should
/// return quickly.
pub trait Observer: Send + Sync {
    /// A batch of `size` questions that `engine` ("interpreter" or
    /// "mimir") ran in `took`, each question having waited in the queue for
    /// the matching duration of `waited`.
    fn observe_batch(
        &self,
        engine: &str,
        size: usize,
        waited: &[Duration],
        took: Duration,
        failed: bool,
    );

    /// A model loaded in `took`: a "language", "speech", "photos", "text",
    /// "file" or "built" one.
    fn observe_load(&self, kind: &str, took: Duration, failed: bool);
}

/// The most bytes of questions that wait for a runner at once, in a whole
/// cache. More are turned away rather than run the machine out of memory.
const MOST_QUEUED: usize = 256 << 20;

/// How long a runner without work stays.
const IDLE: Duration = Duration::from_secs(10);

/// The longest a batch may take on the thread of whoever asked, which
/// answers nobody else meanwhile.
const QUICK: Duration = Duration::from_micros(500);

/// The longest one may take for other reasons than the model: a busy
/// machine sets a thread aside for some milliseconds now and then.
const SET_ASIDE: Duration = Duration::from_millis(10);

/// A model's quick runs are counted up to `SURE`, and a slow one takes
/// `DOUBT` of them back. From `SHOWN` on they are counted on, so a slow run
/// now and then changes nothing.
const SURE: u32 = 16;
const SHOWN: u32 = 8;
const DOUBT: u32 = 4;

/// Something that answers rows of numbers.
pub(crate) trait Rows: Send + Sync {
    /// What runs it, for metrics: "interpreter" or "mimir".
    fn engine(&self) -> &'static str;

    /// The most rows one run takes, 0 for any number.
    fn most(&self) -> usize {
        0
    }

    /// Whether a run looks at its stop flag.
    fn stops(&self) -> bool {
        false
    }

    /// Answers n rows laid end to end in x, one after another. It may give
    /// up once stop is set.
    fn run(&self, x: &[f32], n: usize, stop: &AtomicBool) -> Result<Vec<f32>>;
}

/// What the models of one cache share.
#[derive(Default)]
pub(crate) struct Shared {
    batching: Mutex<Option<Batching>>,
    observer: Mutex<Option<Arc<dyn Observer>>>,
    queued: AtomicUsize,
    runners: Runners,
}

impl Shared {
    pub fn set_batching(&self, b: Batching) {
        *lock(&self.batching) = Some(b);
    }

    fn batching(&self) -> Batching {
        let own = *lock(&self.batching);
        own.or(*lock(&DEFAULT)).unwrap_or_default()
    }

    pub fn set_observer(&self, o: Arc<dyn Observer>) {
        *lock(&self.observer) = Some(o);
    }

    pub fn observer(&self) -> Option<Arc<dyn Observer>> {
        lock(&self.observer).clone()
    }
}

/// Who is to run a question that was queued.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Run {
    /// Another runner, which has to be found.
    Runner,
    /// Whoever awaits the answer.
    Here,
    /// The runners that are already at it.
    Going,
}

/// Queues the questions to one loaded model and runs them in batches.
pub(crate) struct Batcher {
    rows: Box<dyn Rows>,
    shared: Arc<Shared>,
    queue: Mutex<Queue>,
}

#[derive(Default)]
struct Queue {
    waiting: VecDeque<Question>,
    /// How many of them only a runner answers: nobody was asked to run them
    /// while awaiting them.
    for_runners: usize,
    /// Runners at this model's questions, or about to be.
    running: usize,
    pace: Pace,
}

/// How long a model's answers have taken of late.
#[derive(Clone, Copy, Default)]
struct Pace {
    /// One row's share of its batch.
    row: Duration,
    /// The quick runs that count.
    quick: u32,
}

impl Pace {
    fn ran(&mut self, rows: usize, took: Duration) {
        let row = took / u32::try_from(rows.max(1)).unwrap_or(u32::MAX);
        self.row = if self.quick == 0 {
            row
        } else {
            // One slow run moves it by a quarter at most.
            let most = self.row.max(Duration::from_micros(1)) * 2;
            (self.row * 3 + row.min(most)) / 4
        };
        self.quick = if row > SET_ASIDE {
            0
        } else if row > QUICK {
            self.quick.saturating_sub(DOUBT)
        } else {
            (self.quick + 1).min(SURE)
        };
    }

    /// How many rows are answered quickly together; 0 when even one isn't,
    /// or that isn't known yet.
    fn quick_rows(self) -> usize {
        if self.quick < SHOWN {
            return 0;
        }
        let row = self.row.as_nanos().max(1);
        usize::try_from(QUICK.as_nanos() / row).unwrap_or(usize::MAX)
    }
}

/// One input waiting for its answer.
struct Question {
    x: Vec<f32>,
    queued: Instant,
    cancel: Cancel,
    slot: Arc<Slot>,
    /// Whoever awaits it runs it.
    here: bool,
}

impl Question {
    /// Whether nobody waits for the answer any more.
    fn left(&self) -> bool {
        self.cancel.is_cancelled() || self.slot.lock().gone
    }
}

/// Where a question's answer goes.
type Slot = Watched<Waiting>;

#[derive(Default)]
struct Waiting {
    answer: Option<Result<Vec<f32>>>,
    waker: Option<Waker>,
    /// The asker has gone.
    gone: bool,
    /// The askers of the batch that runs, if the run can be stopped.
    askers: Option<Arc<Askers>>,
}

/// The askers of a batch that is running: once the last has gone, the run
/// is told to stop.
struct Askers {
    left: AtomicUsize,
    stop: AtomicBool,
}

impl Askers {
    fn leave(&self) {
        if self.left.fetch_sub(1, Ordering::AcqRel) == 1 {
            self.stop.store(true, Ordering::Release);
        }
    }
}

/// The answer to come to a question that was asked. Await it, or
/// [`wait`](Reply::wait) for it on a thread that may block. Dropping it
/// takes the question back.
///
/// It fails with [`Error::Cancelled`] as soon as the question is
/// cancelled; a deadline is only seen by `wait`, since a future has no
/// clock, so race it with a timer.
#[must_use = "dropping a reply takes the question back"]
pub struct Reply {
    slot: Arc<Slot>,
    cancel: Cancel,
    hook: Option<Hook>,
    /// The quick model that whoever awaits this runs, if no one else has
    /// by then.
    here: Option<Arc<Batcher>>,
    /// Whether the other tasks of this thread have had a turn to ask too.
    waited: bool,
}

impl Reply {
    /// Blocks until the answer is there.
    pub fn wait(mut self) -> Result<Vec<f32>> {
        while let Some(b) = self.here.take() {
            if !self.answered() && b.turn_here() {
                self.here = Some(b);
            }
        }
        self.slot.wait(&self.cancel, |w| w.answer.take())?
    }

    fn answered(&self) -> bool {
        self.slot.lock().answer.is_some()
    }
}

impl Future for Reply {
    type Output = Result<Vec<f32>>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        if self.hook.is_none() {
            let slot = Arc::clone(&self.slot);
            let wake = move || {
                let waker = slot.lock().waker.take();
                if let Some(w) = waker {
                    w.wake();
                }
            };
            self.hook = Some(self.cancel.on_cancel(Arc::new(wake)));
        }
        if let Some(b) = self.here.take() {
            let mine = std::mem::replace(&mut self.waited, true);
            if !mine || (!self.answered() && b.turn_here() && !self.answered()) {
                self.here = Some(b);
            }
        }
        let mut w = self.slot.lock();
        if let Some(a) = w.answer.take() {
            return Poll::Ready(a);
        }
        if self.here.is_some() {
            // Once more, after the other tasks of this thread.
            drop(w);
            self.cancel.check()?;
            cx.waker().wake_by_ref();
            return Poll::Pending;
        }
        match &w.waker {
            Some(old) if old.will_wake(cx.waker()) => {}
            _ => w.waker = Some(cx.waker().clone()),
        }
        drop(w);
        // After leaving the waker, so a word given meanwhile isn't missed.
        self.cancel.check()?;
        Poll::Pending
    }
}

impl Drop for Reply {
    fn drop(&mut self) {
        let mut w = self.slot.lock();
        w.gone = true;
        if let Some(a) = w.askers.take() {
            a.leave();
        }
        drop(w);
        if let Some(b) = self.here.take() {
            b.tidy();
        }
    }
}

impl Batcher {
    pub fn new(rows: Box<dyn Rows>, shared: Arc<Shared>) -> Arc<Batcher> {
        Arc::new(Batcher {
            rows,
            shared,
            queue: Mutex::default(),
        })
    }

    /// Queues x and returns where its answer will be. The model stays in
    /// memory for as long as a question to it waits or runs.
    pub fn ask(self: &Arc<Self>, x: Vec<f32>, cancel: &Cancel) -> Result<Reply> {
        let quick = self.shared.batching().wait.is_zero();
        let (mut reply, run) = self.enqueue(x, cancel, quick)?;
        match run {
            Run::Runner => self.shared.runners.add(Arc::clone(self)),
            Run::Here => reply.here = Some(Arc::clone(self)),
            Run::Going => {}
        }
        Ok(reply)
    }

    /// Answers x, on this thread when the model has a runner to spare.
    pub fn answer(self: &Arc<Self>, x: Vec<f32>, cancel: &Cancel) -> Result<Vec<f32>> {
        cancel.check()?;
        let (reply, run) = self.enqueue(x, cancel, false)?;
        if run == Run::Runner && self.turn() {
            self.shared.runners.add(Arc::clone(self));
        }
        reply.wait()
    }

    /// Queues x, and says who is to run it, which the caller has to see to.
    /// With `here`, that may be whoever awaits it.
    fn enqueue(&self, x: Vec<f32>, cancel: &Cancel, here: bool) -> Result<(Reply, Run)> {
        let bytes = size(&x);
        let waiting = self.shared.queued.fetch_add(bytes, Ordering::Relaxed);
        if waiting > MOST_QUEUED {
            self.shared.queued.fetch_sub(bytes, Ordering::Relaxed);
            return Err(Error::LowMemory(": too many questions wait".into()));
        }
        let slot = Arc::new(Slot::default());
        let mut q = lock(&self.queue);
        let here = here && q.pace.quick_rows() > 0;
        q.for_runners += usize::from(!here);
        q.waiting.push_back(Question {
            x,
            queued: Instant::now(),
            cancel: cancel.clone(),
            slot: Arc::clone(&slot),
            here,
        });
        let run = if here {
            Run::Here
        } else if q.running < *MOST {
            q.running += 1;
            Run::Runner
        } else {
            Run::Going
        };
        drop(q);
        let reply = Reply {
            slot,
            cancel: cancel.clone(),
            hook: None,
            here: None,
            waited: false,
        };
        Ok((reply, run))
    }

    /// Runs one batch on the thread of whoever asked, no larger than is
    /// quick, and says whether there was one.
    fn turn_here(self: &Arc<Self>) -> bool {
        let mut q = lock(&self.queue);
        let quick = q.pace.quick_rows();
        if quick == 0 && !q.waiting.is_empty() {
            // The model has turned slow meanwhile, and no runner knows of
            // these questions yet.
            q.waiting.iter_mut().for_each(|one| one.here = false);
            q.for_runners = q.waiting.len();
            let start = q.running < *MOST;
            q.running += usize::from(start);
            drop(q);
            if start {
                self.shared.runners.add(Arc::clone(self));
            }
            return false;
        }
        drop(q);
        let most = self.most(self.shared.batching()).min(quick);
        let mut batch = Vec::new();
        self.pop(&mut batch, most);
        if batch.is_empty() {
            return false;
        }
        self.run(batch);
        true
    }

    /// Lets go of the questions nobody waits for any more.
    fn tidy(&self) {
        let mut queue = lock(&self.queue);
        let q = &mut *queue;
        q.waiting.retain(|one| {
            let left = one.left();
            if left {
                q.for_runners = q.for_runners.saturating_sub(usize::from(!one.here));
                let queued = &self.shared.queued;
                queued.fetch_sub(size(&one.x), Ordering::Relaxed);
            }
            !left
        });
    }

    /// The most questions that go in one batch.
    fn most(&self, how: Batching) -> usize {
        match self.rows.most() {
            0 => how.max.max(1),
            n => how.max.clamp(1, n),
        }
    }

    /// Runs one batch, and says whether there is more for this runner to
    /// do. A model nobody asks has no runner.
    fn turn(&self) -> bool {
        let batch = self.take();
        if !batch.is_empty() {
            self.run(batch);
        }
        let mut q = lock(&self.queue);
        if q.for_runners > 0 {
            return true;
        }
        q.running = q.running.saturating_sub(1);
        q.waiting.shrink_to(64);
        false
    }

    /// Takes the next batch from the queue, waiting for more questions as
    /// [`Batching::wait`] says.
    fn take(&self) -> Vec<Question> {
        let how = self.shared.batching();
        let most = self.most(how);
        let mut batch = Vec::new();
        self.pop(&mut batch, most);
        if !how.wait.is_zero() && !batch.is_empty() && batch.len() < most {
            std::thread::sleep(how.wait);
            self.pop(&mut batch, most);
        }
        batch
    }

    /// Fills batch up to most questions, dropping those whose asker has
    /// gone.
    fn pop(&self, batch: &mut Vec<Question>, most: usize) {
        let mut q = lock(&self.queue);
        while batch.len() < most {
            let Some(next) = q.waiting.pop_front() else {
                return;
            };
            q.for_runners = q.for_runners.saturating_sub(usize::from(!next.here));
            self.shared
                .queued
                .fetch_sub(size(&next.x), Ordering::Relaxed);
            if !next.left() {
                batch.push(next);
            }
        }
    }

    /// Runs batch and gives each question its answer. A batch of several
    /// that fails runs again one question at a time, so that one bad
    /// question fails alone.
    fn run(&self, batch: Vec<Question>) {
        let start = Instant::now();
        let got = self.answers(&batch);
        let took = start.elapsed();
        lock(&self.queue).pace.ran(batch.len(), took);
        if let Some(o) = self.shared.observer() {
            let waited: Vec<Duration> = batch
                .iter()
                .map(|q| start.saturating_duration_since(q.queued))
                .collect();
            let engine = self.rows.engine();
            o.observe_batch(engine, batch.len(), &waited, took, got.is_err());
        }
        match got {
            Err(_) if batch.len() > 1 => batch.into_iter().for_each(|q| self.run(vec![q])),
            Err(e) => batch.iter().for_each(|q| give(&q.slot, Err(e.clone()))),
            Ok(all) if batch.len() == 1 => batch
                .iter()
                .zip(std::iter::once(all))
                .for_each(|(q, a)| give(&q.slot, Ok(a))),
            Ok(all) => {
                let width = (all.len() / batch.len()).max(1);
                for (q, a) in batch.iter().zip(all.chunks(width)) {
                    give(&q.slot, Ok(a.to_vec()));
                }
            }
        }
    }

    /// The answers to batch, end to end.
    fn answers(&self, batch: &[Question]) -> Result<Vec<f32>> {
        let askers = Arc::new(Askers {
            left: AtomicUsize::new(batch.len()),
            stop: AtomicBool::new(false),
        });
        if self.rows.stops() {
            for q in batch {
                let mut w = q.slot.lock();
                if w.gone {
                    askers.leave();
                } else {
                    w.askers = Some(Arc::clone(&askers));
                }
            }
        }
        let joined: Vec<f32>;
        let x = match batch {
            [one] => &one.x,
            many => {
                let mut all = Vec::with_capacity(many.iter().map(|q| q.x.len()).sum());
                many.iter().for_each(|q| all.extend_from_slice(&q.x));
                joined = all;
                &joined
            }
        };
        // A model that panics on some input fails that batch, which then
        // runs again one question at a time; the server keeps answering.
        let what = || format!("running a {} batch", self.rows.engine());
        let out = safe::run(what, || self.rows.run(x, batch.len(), &askers.stop))?;
        if out.is_empty() || !out.len().is_multiple_of(batch.len()) {
            let n = batch.len();
            return Err(Error::Other(format!(
                "runtime: 0 answers for {n} questions"
            )));
        }
        Ok(out)
    }
}

fn size(x: &[f32]) -> usize {
    std::mem::size_of_val(x)
}

fn give(slot: &Slot, a: Result<Vec<f32>>) {
    let mut w = slot.lock();
    w.askers = None;
    w.answer = Some(a);
    let waker = w.waker.take();
    drop(w);
    slot.ring();
    if let Some(w) = waker {
        w.wake();
    }
}

/// The most threads that run batches: one per processor. It is found once,
/// because Linux answers it from files, which costs more than a small
/// model's answer.
static MOST: LazyLock<usize> =
    LazyLock::new(|| std::thread::available_parallelism().map_or(1, usize::from));

/// The threads that run batches, started as they are needed.
#[derive(Default)]
struct Runners(Arc<Watched<Work>>);

#[derive(Default)]
struct Work {
    models: VecDeque<Arc<Batcher>>,
    threads: usize,
    idle: usize,
    closed: bool,
}

impl Runners {
    /// Has a thread give b a turn.
    fn add(&self, b: Arc<Batcher>) {
        let most = *MOST;
        let mut w = self.0.lock();
        w.models.push_back(b);
        if w.models.len() <= w.idle || w.threads >= most {
            drop(w);
            return self.0.ring_one();
        }
        w.threads += 1;
        drop(w);
        let work = Arc::clone(&self.0);
        let thread = std::thread::Builder::new().name("mimir-runner".into());
        if thread.spawn(move || runner(&work)).is_err() {
            // No more threads to be had: this one does the work.
            runner(&self.0);
        }
    }
}

impl Drop for Runners {
    fn drop(&mut self) {
        self.0.lock().closed = true;
        self.0.ring();
    }
}

/// Gives models turns until there are none for a while.
fn runner(work: &Arc<Watched<Work>>) {
    let mut w = work.lock();
    let mut since = Instant::now();
    loop {
        if let Some(b) = w.models.pop_front() {
            drop(w);
            let more = b.turn();
            w = work.lock();
            if more {
                w.models.push_back(b);
            } else {
                // Not under the lock: this may be the last to hold a model
                // of gigabytes.
                drop(w);
                drop(b);
                w = work.lock();
            }
            since = Instant::now();
            continue;
        }
        if w.closed || since.elapsed() >= IDLE {
            w.threads = w.threads.saturating_sub(1);
            return;
        }
        w.idle += 1;
        w = work.sleep(w, Some(since + IDLE));
        w.idle = w.idle.saturating_sub(1);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use std::thread;

    /// Answers each row with its sum, and does whatever a test asks.
    struct Sums<F>(F);

    impl<F: Fn(&[f32], usize, &AtomicBool) -> Result<()> + Send + Sync> Rows for Sums<F> {
        fn engine(&self) -> &'static str {
            "test"
        }

        fn stops(&self) -> bool {
            true
        }

        fn run(&self, x: &[f32], n: usize, stop: &AtomicBool) -> Result<Vec<f32>> {
            (self.0)(x, n, stop)?;
            Ok(x.chunks(x.len() / n).map(|r| r.iter().sum()).collect())
        }
    }

    fn batcher(
        how: Batching,
        f: impl Fn(&[f32], usize, &AtomicBool) -> Result<()> + Send + Sync + 'static,
    ) -> Arc<Batcher> {
        let shared = Shared::default();
        shared.set_batching(how);
        Batcher::new(Box::new(Sums(f)), Arc::new(shared))
    }

    #[test]
    fn questions_that_arrive_together_share_batches() {
        let sizes = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&sizes);
        let how = Batching {
            max: 8,
            wait: Duration::from_millis(5),
        };
        let b = batcher(how, move |_, n, _| {
            lock(&seen).push(n);
            Ok(())
        });
        thread::scope(|s| {
            for i in 0..64 {
                let b = &b;
                s.spawn(move || {
                    let x = vec![i as f32, 1.0];
                    let got = b.answer(x, &Cancel::new()).unwrap();
                    assert_eq!(got, [i as f32 + 1.0]);
                });
            }
        });
        let sizes = lock(&sizes);
        assert_eq!(sizes.iter().sum::<usize>(), 64);
        assert!(sizes.iter().all(|&n| n <= 8) && sizes.iter().any(|&n| n > 1));
        assert_eq!(b.shared.queued.load(Ordering::Relaxed), 0);
        assert_eq!(lock(&b.queue).running, 0);
    }

    #[test]
    fn a_bad_question_fails_alone() {
        let how = Batching {
            max: 8,
            wait: Duration::from_millis(20),
        };
        let b = batcher(how, |x, _, _| {
            assert!(!x.contains(&13.0), "thirteen");
            if x.contains(&7.0) {
                return Err(Error::Other("seven".into()));
            }
            Ok(())
        });
        let replies: Vec<_> = (0..16)
            .map(|i| b.ask(vec![i as f32], &Cancel::new()).unwrap())
            .collect();
        for (i, r) in replies.into_iter().enumerate() {
            match (i, r.wait()) {
                (7, Err(e)) => assert_eq!(e, Error::Other("seven".into())),
                (13, Err(e)) => assert_eq!(
                    e.to_string(),
                    "internal error in running a test batch: thirteen"
                ),
                (_, got) => assert_eq!(got.unwrap(), [i as f32]),
            }
        }
    }

    #[test]
    fn a_run_stops_once_every_asker_has_gone() {
        let stopped = Arc::new(Watched::new((false, false)));
        let told = Arc::clone(&stopped);
        let b = batcher(Batching::default(), move |_, _, stop| {
            told.lock().0 = true;
            told.ring();
            let end = Instant::now() + Duration::from_secs(10);
            while !stop.load(Ordering::Acquire) && Instant::now() < end {
                thread::sleep(Duration::from_millis(1));
            }
            told.lock().1 = stop.load(Ordering::Acquire);
            told.ring();
            Err(Error::Cancelled)
        });
        let cancel = Cancel::new();
        let reply = b.ask(vec![1.0], &cancel).unwrap();
        let late = Cancel::until(Instant::now() + Duration::from_secs(10));
        stopped.wait(&late, |s| s.0.then_some(())).unwrap();
        cancel.cancel();
        assert_eq!(reply.wait(), Err(Error::Cancelled));
        stopped.wait(&late, |s| s.1.then_some(())).unwrap();
    }

    #[test]
    fn a_reply_can_be_awaited() {
        struct Unpark(thread::Thread);
        impl std::task::Wake for Unpark {
            fn wake(self: Arc<Self>) {
                self.0.unpark();
            }
        }
        fn block_on(mut r: Reply) -> Result<Vec<f32>> {
            let waker = Arc::new(Unpark(thread::current())).into();
            let mut cx = Context::from_waker(&waker);
            loop {
                match Pin::new(&mut r).poll(&mut cx) {
                    Poll::Ready(a) => return a,
                    Poll::Pending => thread::park(),
                }
            }
        }
        let b = batcher(Batching::default(), |x, _, _| {
            if x == [2.0] {
                thread::sleep(Duration::from_millis(200));
            }
            Ok(())
        });
        let r = b.ask(vec![1.0, 2.0], &Cancel::new()).unwrap();
        assert_eq!(block_on(r), Ok(vec![3.0]));
        let cancel = Cancel::new();
        let r = b.ask(vec![2.0], &cancel).unwrap();
        thread::scope(|s| {
            s.spawn(|| {
                thread::sleep(Duration::from_millis(20));
                cancel.cancel();
            });
            assert_eq!(block_on(r), Err(Error::Cancelled));
        });
    }

    /// Counts how often it is woken.
    #[derive(Default)]
    struct Woken(AtomicUsize);

    impl std::task::Wake for Woken {
        fn wake(self: Arc<Self>) {
            self.0.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Polls r once.
    fn poll(r: &mut Reply, woken: &Arc<Woken>) -> Poll<Result<Vec<f32>>> {
        let waker = Arc::clone(woken).into();
        Pin::new(r).poll(&mut Context::from_waker(&waker))
    }

    /// A model that has shown to be quick, with the threads and the sizes
    /// of its runs.
    #[allow(clippy::type_complexity)]
    fn quick() -> (Arc<Batcher>, Arc<Mutex<Vec<(thread::ThreadId, usize)>>>) {
        let runs = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&runs);
        let b = batcher(Batching::default(), move |x, n, _| {
            lock(&seen).push((thread::current().id(), n));
            if x.contains(&99.0) {
                thread::sleep(QUICK * 4);
            }
            Ok(())
        });
        while lock(&b.queue).pace.quick < SURE || lock(&b.queue).pace.quick_rows() < 4 {
            b.answer(vec![1.0], &Cancel::new()).unwrap();
        }
        lock(&runs).clear();
        (b, runs)
    }

    #[test]
    fn a_quick_model_is_run_by_who_awaits_it() {
        let (b, runs) = quick();
        let cancel = Cancel::new();
        let mut asked: Vec<_> = (0..3)
            .map(|i| b.ask(vec![i as f32], &cancel).unwrap())
            .collect();
        let woken = Arc::default();
        // Each lets the others ask first, and has itself polled again.
        for (i, r) in asked.iter_mut().enumerate() {
            assert!(poll(r, &woken).is_pending());
            assert_eq!(woken.0.load(Ordering::Relaxed), i + 1);
        }
        assert!(lock(&runs).is_empty());
        for (i, r) in asked.iter_mut().enumerate() {
            assert_eq!(poll(r, &woken), Poll::Ready(Ok(vec![i as f32])));
        }
        // The first ran them all, here.
        assert_eq!(*lock(&runs), [(thread::current().id(), 3)]);
        // And one that blocks does as well.
        let r = b.ask(vec![5.0], &cancel).unwrap();
        assert_eq!(r.wait(), Ok(vec![5.0]));
        assert_eq!(lock(&runs).last(), Some(&(thread::current().id(), 1)));
        assert_eq!(b.shared.queued.load(Ordering::Relaxed), 0);
        assert_eq!(lock(&b.queue).running, 0);
    }

    /// A runner that has done what only it could do leaves the rest to those
    /// who await them, however many keep coming.
    #[test]
    fn a_runner_leaves_quick_questions_to_who_awaits_them() {
        let (b, runs) = quick();
        let cancel = Cancel::new();
        let (first, run) = b.enqueue(vec![1.0], &cancel, false).unwrap();
        assert_eq!(run, Run::Runner);
        let most = Batching::default().max;
        let asked: Vec<_> = (0..most)
            .map(|i| b.ask(vec![i as f32], &cancel).unwrap())
            .collect();
        // The first batch takes it and all but one of the others.
        assert!(!b.turn());
        assert_eq!(first.wait(), Ok(vec![1.0]));
        assert_eq!(lock(&b.queue).waiting.len(), 1);
        for (i, r) in asked.into_iter().enumerate() {
            assert_eq!(r.wait(), Ok(vec![i as f32]));
        }
        assert_eq!(lock(&runs).len(), 2);
        assert_eq!(lock(&b.queue).running, 0);
    }

    #[test]
    fn a_question_given_up_leaves_no_trace() {
        let (b, runs) = quick();
        let gone = b.ask(vec![1.0], &Cancel::new()).unwrap();
        assert_eq!(lock(&b.queue).waiting.len(), 1);
        drop(gone);
        assert_eq!(lock(&b.queue).waiting.len(), 0);
        assert_eq!(b.shared.queued.load(Ordering::Relaxed), 0);
        let cancel = Cancel::new();
        let mut r = b.ask(vec![1.0], &cancel).unwrap();
        cancel.cancel();
        assert_eq!(
            poll(&mut r, &Arc::default()),
            Poll::Ready(Err(Error::Cancelled))
        );
        assert!(lock(&runs).is_empty());
    }

    #[test]
    fn a_model_that_turns_slow_goes_to_a_runner() {
        let (b, runs) = quick();
        let (cancel, woken) = (Cancel::new(), Arc::default());
        let mut runs_slow = || {
            let mut slow = b.ask(vec![99.0], &cancel).unwrap();
            assert!(poll(&mut slow, &woken).is_pending());
            assert_eq!(poll(&mut slow, &woken), Poll::Ready(Ok(vec![99.0])));
        };
        for _ in 0..(SURE - SHOWN) / DOUBT {
            // Once or twice may be the machine's doing.
            assert!(lock(&b.queue).pace.quick_rows() > 0);
            runs_slow();
        }
        runs_slow();
        assert_eq!(lock(&b.queue).pace.quick_rows(), 0);
        // Those who were to run it themselves leave it to a runner.
        let (mut left, _) = b.enqueue(vec![2.0], &cancel, true).unwrap();
        lock(&b.queue).running = 0;
        left.here = Some(Arc::clone(&b));
        assert_eq!(left.wait(), Ok(vec![2.0]));
        assert_ne!(lock(&runs).last().unwrap().0, thread::current().id());
    }

    #[test]
    fn a_hiccup_is_not_a_slow_model() {
        let us = Duration::from_micros;
        let mut p = Pace::default();
        for _ in 0..SURE {
            p.ran(1, us(50));
        }
        assert_eq!(p.quick_rows(), 10);
        for _ in 0..20 {
            p.ran(1, us(4_000));
            assert!(p.quick_rows() > 0);
            (0..DOUBT).for_each(|_| p.ran(2, us(100)));
        }
        assert!(p.quick_rows() >= 8, "{:?}", p.row);
        // One that takes much longer than a hiccup is slow at once.
        p.ran(1, us(20_000));
        assert_eq!(p.quick_rows(), 0);
    }

    #[test]
    fn too_many_questions_are_turned_away() {
        let b = batcher(Batching::default(), |_, _, _| Ok(()));
        b.shared.queued.store(MOST_QUEUED + 1, Ordering::Relaxed);
        let got = b.answer(vec![1.0], &Cancel::new());
        assert!(matches!(got, Err(Error::LowMemory(_))));
    }
}
