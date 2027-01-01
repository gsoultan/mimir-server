// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What the server does on its own, between calls.
//!
//! Every loop runs on the core
//! that starts it, on one [`Background`], and puts its heavy work on the
//! blocking pool.

pub mod insist;
pub mod janitor;
pub mod runs;
pub mod start;
pub mod tries;

use std::any::Any;
use std::cell::RefCell;
use std::collections::HashMap;
use std::future::{poll_fn, Future};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Poll, Waker};
use std::time::{Duration, Instant};

use kinetio::future::{select, Either};
use kinetio::sync::CancellationToken;
use kinetio::JoinHandle;

use crate::log;

/// How long a loop that broke waits before it starts again.
const RESTART: Duration = Duration::from_secs(1);

static PANICS: AtomicU64 = AtomicU64::new(0);

/// How many panics were caught since the process started, for metrics.
pub fn panics() -> u64 {
    PANICS.load(Ordering::Relaxed)
}

/// Says when to stop. Clones stop together, on the core that made them.
#[derive(Clone, Default)]
pub struct Stop(CancellationToken);

impl Stop {
    pub fn new() -> Stop {
        Stop(CancellationToken::new())
    }

    pub fn stop(&self) {
        self.0.cancel();
    }

    pub fn stopped(&self) -> bool {
        self.0.is_cancelled()
    }

    /// Ends when it is time to stop.
    pub async fn wait(&self) {
        self.0.cancelled().await;
    }

    /// Runs `work` unless it is time to stop first, when `work` is dropped
    /// part way and there is no answer.
    pub async fn or<T>(&self, work: impl Future<Output = T>) -> Option<T> {
        if self.stopped() {
            return None;
        }
        match select(std::pin::pin!(self.wait()), std::pin::pin!(work)).await {
            Either::Left(()) => None,
            Either::Right(done) => Some(done),
        }
    }
}

/// Wakes a loop early, from any core: Go's one-slot channels. Kicks while
/// the loop is busy come to one.
#[derive(Clone, Default)]
pub struct Kick(Arc<Kicked>);

#[derive(Default)]
struct Kicked {
    set: AtomicBool,
    waker: Mutex<Option<Waker>>,
}

impl Kick {
    pub fn kick(&self) {
        self.0.set.store(true, Ordering::SeqCst);
        let waiting = self
            .0
            .waker
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(waker) = waiting {
            waker.wake();
        }
    }

    /// Ends at the next kick, or at once when one came before. One loop
    /// waits on a kick at a time.
    pub async fn kicked(&self) {
        poll_fn(|cx| {
            // Left before looking, so a kick in between is not missed.
            *self.0.waker.lock().unwrap_or_else(PoisonError::into_inner) = Some(cx.waker().clone());
            if self.0.set.swap(false, Ordering::SeqCst) {
                Poll::Ready(())
            } else {
                Poll::Pending
            }
        })
        .await;
    }
}

/// A queue's work going on, by id, so that a call on any core can wake the
/// queue or cut one piece of its work short.
#[derive(Clone, Default)]
pub struct Queue {
    kick: Kick,
    going: Arc<Mutex<HashMap<String, Kick>>>,
}

impl Queue {
    pub fn new() -> Queue {
        Queue::default()
    }

    /// Asks the queue's loop to look for work now.
    pub fn kick(&self) {
        self.kick.kick();
    }

    /// Cuts work short, if this process is doing it.
    pub fn cut(&self, id: &str) {
        if let Some(cut) = self.going().get(id) {
            cut.kick();
        }
    }

    /// The ids of the work going on.
    pub fn ids(&self) -> Vec<String> {
        self.going().keys().cloned().collect()
    }

    /// Lists work as going on under `id`, until what this gives is dropped.
    pub fn list<'a>(&'a self, id: &'a str) -> Listed<'a> {
        let cut = Kick::default();
        self.going().insert(id.to_owned(), cut.clone());
        Listed {
            queue: self,
            id,
            cut,
        }
    }

    /// Does `work` under `id`; nothing when it is cut short, or it is time
    /// to stop, when `work` is dropped part way.
    pub async fn work<T>(&self, id: &str, stop: &Stop, work: impl Future<Output = T>) -> Option<T> {
        stop.or(self.list(id).unless_cut(work)).await.flatten()
    }

    /// Waits for the next beat or a kick. False when it is time to stop.
    pub async fn wait(&self, every: &mut Every, stop: &Stop) -> bool {
        every.beat_or(stop, &self.kick).await
    }

    fn going(&self) -> std::sync::MutexGuard<'_, HashMap<String, Kick>> {
        self.going.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Work on the list of what goes on, taken off however it ends.
pub struct Listed<'a> {
    queue: &'a Queue,
    id: &'a str,
    cut: Kick,
}

impl Listed<'_> {
    /// Does a part of the work; nothing when it is cut short, or was before
    /// this part, when `part` is dropped part way.
    pub async fn unless_cut<T>(&self, part: impl Future<Output = T>) -> Option<T> {
        let cut = std::pin::pin!(self.cut.kicked());
        match select(cut, std::pin::pin!(part)).await {
            Either::Right(done) => Some(done),
            Either::Left(()) => None,
        }
    }
}

impl Drop for Listed<'_> {
    fn drop(&mut self) {
        self.queue.going().remove(self.id);
    }
}

/// A steady beat. Beats missed while busy are skipped.
pub struct Every {
    next: Instant,
    period: Duration,
}

impl Every {
    /// Beats every `period`, the first one `period` from now.
    pub fn new(period: Duration) -> Every {
        let period = period.max(Duration::from_millis(1));
        Every {
            next: Instant::now() + period,
            period,
        }
    }

    /// Has the next beat come within `most` from now.
    pub fn within(&mut self, most: Duration) {
        self.next = self.next.min(Instant::now() + most);
    }

    /// Waits for the next beat. False when it is time to stop.
    pub async fn beat(&mut self, stop: &Stop) -> bool {
        let on = stop.or(kinetio::time::sleep_until(self.next)).await;
        self.advance();
        on.is_some()
    }

    /// Waits for the next beat or a kick. False when it is time to stop.
    pub async fn beat_or(&mut self, stop: &Stop, kick: &Kick) -> bool {
        let beat = std::pin::pin!(kinetio::time::sleep_until(self.next));
        let kicked = std::pin::pin!(kick.kicked());
        let on = stop.or(select(beat, kicked)).await;
        self.advance();
        on.is_some()
    }

    fn advance(&mut self) {
        let now = Instant::now();
        while self.next <= now {
            let late = now.duration_since(self.next).as_nanos() / self.period.as_nanos();
            let beats = u32::try_from(late).unwrap_or(u32::MAX).saturating_add(1);
            self.next += self.period.saturating_mul(beats);
        }
    }
}

/// Runs `work` as a task of its own and gives what it came to, or `None` when
/// it panicked, which is logged as what failed and counted. Dropped part way,
/// it takes the task with it.
pub async fn run<T: 'static>(what: &str, work: impl Future<Output = T> + 'static) -> Option<T> {
    let mut task = Held(kinetio::spawn(work));
    match (&mut task.0).await {
        Ok(done) => Some(done),
        Err(e) if e.is_panic() => {
            broke(what, &*e.into_panic());
            None
        }
        Err(e) => {
            log::error(
                "a loop ended",
                &[("in", what.into()), ("error", e.to_string().into())],
            );
            None
        }
    }
}

/// [`run`] for work that borrows, without a task of its own.
pub async fn caught<T>(what: &str, work: impl Future<Output = T>) -> Option<T> {
    let mut work = std::pin::pin!(work);
    poll_fn(|cx| {
        // Whatever the work held is dropped with it, so nothing half done
        // is seen again.
        let polled = catch_unwind(AssertUnwindSafe(|| work.as_mut().poll(cx)));
        polled.map_or_else(
            |panic| {
                broke(what, &*panic);
                Poll::Ready(None)
            },
            |p| p.map(Some),
        )
    })
    .await
}

/// Counts and logs a panic that was caught.
fn broke(what: &str, panic: &(dyn Any + Send)) {
    PANICS.fetch_add(1, Ordering::Relaxed);
    log::error(
        "panic recovered; the process carries on",
        &[("in", what.into()), ("panic", message(panic).into())],
    );
}

/// A task that ends when whoever waits for it stops waiting.
struct Held<T>(JoinHandle<T>);

impl<T> Drop for Held<T> {
    fn drop(&mut self) {
        self.0.abort();
    }
}

fn message(panic: &(dyn Any + Send)) -> &str {
    panic
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| panic.downcast_ref::<String>().map(String::as_str))
        .unwrap_or("no message")
}

/// Runs what `work` makes until it is time to stop, making it again a second
/// later when it panics, so a loop such as a queue's never ends for good. The
/// work itself should end only when told to.
pub async fn keep<F, W>(what: &str, stop: Stop, work: F)
where
    F: Fn(Stop) -> W,
    W: Future<Output = ()> + 'static,
{
    while !stop.stopped() {
        if run(what, work(stop.clone())).await.is_some() {
            return;
        }
        stop.or(kinetio::time::sleep(RESTART)).await;
    }
}

/// The server's loops, started together and stopped together.
#[derive(Default)]
pub struct Background {
    stop: Stop,
    running: RefCell<Vec<(&'static str, JoinHandle<()>)>>,
}

impl Background {
    pub fn new() -> Background {
        Background {
            stop: Stop::new(),
            running: RefCell::default(),
        }
    }

    /// Starts a loop on this core, kept going until [`Background::finish`].
    pub fn start<F, W>(&self, what: &'static str, work: F)
    where
        F: Fn(Stop) -> W + 'static,
        W: Future<Output = ()> + 'static,
    {
        let stop = self.stop.clone();
        let task = kinetio::spawn(async move { keep(what, stop, work).await });
        self.running.borrow_mut().push((what, task));
    }

    /// Tells every loop to stop and waits until all have, so the last
    /// counts are written while the database is still there. Those still
    /// going after `limit` are dropped, which leaves their work queued for
    /// the next start.
    ///
    /// For after the server has answered its last request and before the database pools go.
    pub async fn finish(&self, limit: Duration) {
        self.stop.stop();
        let running = std::mem::take(&mut *self.running.borrow_mut());
        let end = Instant::now() + limit;
        for (what, task) in running {
            let mut task = Held(task);
            let rest = end.saturating_duration_since(Instant::now());
            if kinetio::time::timeout(rest, &mut task.0).await.is_err() {
                log::warn("shutdown: still busy, dropped", &[("in", what.into())]);
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::rc::Rc;

    fn on_a_core(work: impl Future<Output = ()>) {
        kinetio::Runtime::new().unwrap().block_on(work);
    }

    #[test]
    fn a_loop_that_panics_starts_again_a_second_later() {
        on_a_core(async {
            let tries = Rc::new(Cell::new(0));
            let caught = panics();
            let began = Instant::now();
            let seen = tries.clone();
            keep("a test", Stop::new(), move |_| {
                let tries = seen.clone();
                async move {
                    tries.set(tries.get() + 1);
                    assert!(tries.get() > 1, "the first try breaks");
                }
            })
            .await;
            assert_eq!(tries.get(), 2);
            assert!(began.elapsed() >= RESTART);
            assert!(panics() > caught);
        });
    }

    #[test]
    fn stopping_waits_for_every_loop_and_drops_the_stuck() {
        on_a_core(async {
            let flushed = Rc::new(Cell::new(false));
            let all = Background::new();
            let done = flushed.clone();
            all.start("flush", move |stop| {
                let done = done.clone();
                async move {
                    let mut every = Every::new(Duration::from_secs(60));
                    while every.beat(&stop).await {}
                    kinetio::time::sleep(Duration::from_millis(20)).await;
                    done.set(true);
                }
            });
            all.start("stuck", |_| std::future::pending());
            kinetio::time::sleep(Duration::from_millis(20)).await;
            let began = Instant::now();
            all.finish(Duration::from_millis(200)).await;
            assert!(flushed.get());
            assert!(began.elapsed() < Duration::from_secs(2));
        });
    }

    #[test]
    fn a_kick_from_another_thread_wakes_a_loop_once() {
        on_a_core(async {
            let kick = Kick::default();
            let far = kick.clone();
            let thread = std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(30));
                far.kick();
                far.kick();
            });
            let stop = Stop::new();
            let mut every = Every::new(Duration::from_secs(60));
            let began = Instant::now();
            assert!(every.beat_or(&stop, &kick).await);
            assert!(began.elapsed() < Duration::from_secs(5));
            thread.join().unwrap();
            // Two kicks at once may leave one more, and no more than one.
            let mut every = Every::new(Duration::from_millis(50));
            every.beat_or(&stop, &kick).await;
            let began = Instant::now();
            assert!(every.beat_or(&stop, &kick).await);
            assert!(began.elapsed() >= Duration::from_millis(20));
        });
    }

    #[test]
    fn work_is_cut_short_by_its_id_and_a_panic_stays_in_it() {
        on_a_core(async {
            let queue = Queue::new();
            let stop = Stop::new();
            let far = queue.clone();
            let cut = async {
                kinetio::time::sleep(Duration::from_millis(5)).await;
                assert_eq!(far.ids(), ["a"]);
                far.cut("b");
                far.cut("a");
            };
            let work = queue.work("a", &stop, std::future::pending::<()>());
            assert_eq!(kinetio::future::join(work, cut).await.0, None);
            assert!(queue.ids().is_empty());
            assert_eq!(queue.work("a", &stop, async { 3 }).await, Some(3));
            let text = String::from("borrowed");
            let broken = caught("a test", async {
                kinetio::yield_now().await;
                assert!(text.is_empty(), "it breaks");
                1
            });
            assert_eq!(broken.await, None);
            assert_eq!(caught("a test", async { text.len() }).await, Some(8));
            stop.stop();
            assert_eq!(queue.work("a", &stop, async { 3 }).await, None);
        });
    }
}
