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

use std::collections::VecDeque;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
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

/// Queues the questions to one loaded model and runs them in batches.
pub(crate) struct Batcher {
    rows: Box<dyn Rows>,
    shared: Arc<Shared>,
    queue: Mutex<Queue>,
}

#[derive(Default)]
struct Queue {
    waiting: VecDeque<Question>,
    /// Runners at this model's questions, or about to be.
    running: usize,
}

/// One input waiting for its answer.
struct Question {
    x: Vec<f32>,
    queued: Instant,
    cancel: Cancel,
    slot: Arc<Slot>,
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
}

impl Reply {
    /// Blocks until the answer is there.
    pub fn wait(self) -> Result<Vec<f32>> {
        self.slot.wait(&self.cancel, |w| w.answer.take())?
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
        let mut w = self.slot.lock();
        if let Some(a) = w.answer.take() {
            return Poll::Ready(a);
        }
        match &w.waker {
            Some(old) if old.will_wake(cx.waker()) => {}
            _ => w.waker = Some(cx.waker().clone()),
        }
        drop(w);
        // After leaving the waker, so a word given meanwhile isn't missed.
        match self.cancel.check() {
            Err(e) => Poll::Ready(Err(e)),
            Ok(()) => Poll::Pending,
        }
    }
}

impl Drop for Reply {
    fn drop(&mut self) {
        let mut w = self.slot.lock();
        w.gone = true;
        if let Some(a) = w.askers.take() {
            a.leave();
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
        let (reply, start) = self.enqueue(x, cancel)?;
        if start {
            self.shared.runners.add(Arc::clone(self));
        }
        Ok(reply)
    }

    /// Answers x, on this thread when the model has a runner to spare.
    pub fn answer(self: &Arc<Self>, x: Vec<f32>, cancel: &Cancel) -> Result<Vec<f32>> {
        cancel.check()?;
        let (reply, start) = self.enqueue(x, cancel)?;
        if start && self.turn() {
            self.shared.runners.add(Arc::clone(self));
        }
        reply.wait()
    }

    /// Queues x, and says whether it takes another runner, which the
    /// caller has to provide.
    fn enqueue(&self, x: Vec<f32>, cancel: &Cancel) -> Result<(Reply, bool)> {
        let bytes = size(&x);
        let waiting = self.shared.queued.fetch_add(bytes, Ordering::Relaxed);
        if waiting > MOST_QUEUED {
            self.shared.queued.fetch_sub(bytes, Ordering::Relaxed);
            return Err(Error::LowMemory(": too many questions wait".into()));
        }
        let slot = Arc::new(Slot::default());
        let mut q = lock(&self.queue);
        q.waiting.push_back(Question {
            x,
            queued: Instant::now(),
            cancel: cancel.clone(),
            slot: Arc::clone(&slot),
        });
        let start = q.running < self.shared.runners.most();
        q.running += usize::from(start);
        drop(q);
        let reply = Reply {
            slot,
            cancel: cancel.clone(),
            hook: None,
        };
        Ok((reply, start))
    }

    /// Runs one batch, and says whether there is more for this runner to
    /// do. A model nobody asks has no runner.
    fn turn(&self) -> bool {
        let batch = self.take();
        if !batch.is_empty() {
            self.run(batch);
        }
        let mut q = lock(&self.queue);
        if !q.waiting.is_empty() {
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
        let most = match self.rows.most() {
            0 => how.max.max(1),
            n => how.max.clamp(1, n),
        };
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
        if let Some(o) = self.shared.observer() {
            let waited: Vec<Duration> = batch
                .iter()
                .map(|q| start.saturating_duration_since(q.queued))
                .collect();
            let engine = self.rows.engine();
            o.observe_batch(engine, batch.len(), &waited, start.elapsed(), got.is_err());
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
    /// The most threads there are: one per processor.
    fn most(&self) -> usize {
        std::thread::available_parallelism().map_or(1, usize::from)
    }

    /// Has a thread give b a turn.
    fn add(&self, b: Arc<Batcher>) {
        let most = self.most();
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

    #[test]
    fn too_many_questions_are_turned_away() {
        let b = batcher(Batching::default(), |_, _, _| Ok(()));
        b.shared.queued.store(MOST_QUEUED + 1, Ordering::Relaxed);
        let got = b.answer(vec![1.0], &Cancel::new());
        assert!(matches!(got, Err(Error::LowMemory(_))));
    }
}
