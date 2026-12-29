// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Starts the server's loops and stops them: what cmd/mimir-server's
//! main.go does between opening the store and answering calls, and again
//! once the last call is answered.
//!
//! A loop with work for the processor (a runner) has a thread and a kinetio
//! runtime of its own, so that it never holds up a call. The rest mostly
//! wait, and share one thread. An area gives its loop as a function of what
//! the server shares and when to stop ([`Loops::own`]), or starts threads
//! of its own and says how they are told to end ([`Loops::join`]).
//!
//! A server with a Go server behind it starts none: that one runs them,
//! and two would do the work twice.

use std::future::Future;
use std::io;
use std::rc::Rc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use chrono::Utc;
use kinetio::future::join;
use mimir_cluster::{Stop as Told, Why};
use stormbreaker::driver::postgres::AsyncPgDb;

use super::{janitor, Background, Stop};
use crate::again::Again;
use crate::alerts::Notifier;
use crate::app::{Core, Shared};
use crate::benchmarks::store::fail_unfinished;
use crate::datasets::archives;
use crate::models::reminders;
use crate::quality::check::Checks;
use crate::webhooks::dispatch::{self, Dispatcher};
use crate::workers::{self, Workers};
use crate::{documents, log, scorings, solutions, usage, visits};

/// How long the loops have to finish what they are doing once the server
/// has answered its last call. What is cut short waits in its queue for the
/// next start.
pub const FINISH: Duration = Duration::from_secs(30);

/// How often a newer version is looked for, while automatic updates are on.
const UPDATES_EVERY: Duration = Duration::from_secs(6 * 60 * 60);

/// How much sooner a thread drops what is still busy, so that it has ended
/// by then.
const MARGIN: Duration = Duration::from_secs(5);

/// How often a thread that should end is looked at.
const LOOK: Duration = Duration::from_millis(10);

/// The threads that work beside the calls.
#[derive(Default)]
#[must_use = "the loops end when this goes"]
pub struct Loops {
    /// Given once, it ends every thread this started.
    end: Told,
    running: Vec<Running>,
}

struct Running {
    name: &'static str,
    /// Tells a thread with a way of its own to end.
    tell: Option<Box<dyn FnOnce() + Send>>,
    thread: JoinHandle<()>,
}

impl Loops {
    /// Starts every loop of a server on its own; none when a Go server is
    /// behind it.
    pub fn start(shared: &Shared) -> io::Result<Loops> {
        let mut all = Loops::default();
        if !shared.alone() {
            return Ok(all);
        }
        let with = shared.clone();
        all.thread("background", move |loops| housekeeping(loops, &with))?;
        if let Some((tell, thread)) = shared.teacher.start(shared)?.parts() {
            all.join("training", tell, thread);
        }
        all.own("scorings", shared, scorings::runner::serve)?;
        all.own("solutions", shared, solutions::runner::serve)?;
        all.own("documents", shared, documents::reader::serve)?;
        all.own("visit plans", shared, visits::planner::serve)?;
        Ok(all)
    }

    /// Runs `work` on a thread of its own with a kinetio runtime, again a
    /// second later when it panics, until its [`Stop`] says to end.
    pub fn own<F, W>(&mut self, name: &'static str, shared: &Shared, work: F) -> io::Result<()>
    where
        F: Fn(Shared, Stop) -> W + Send + 'static,
        W: Future<Output = ()> + 'static,
    {
        let shared = shared.clone();
        self.thread(name, move |loops| {
            workers::remote::through(shared.machines.pool());
            loops.start(name, move |stop| work(shared.clone(), stop));
        })
    }

    /// Looks after a thread started elsewhere: `tell` has it end, and is
    /// called at most once.
    pub fn join(
        &mut self,
        name: &'static str,
        tell: impl FnOnce() + Send + 'static,
        thread: JoinHandle<()>,
    ) {
        self.running.push(Running {
            name,
            tell: Some(Box::new(tell)),
            thread,
        });
    }

    /// Starts a thread with a runtime, whose loops `start` starts.
    fn thread(
        &mut self,
        name: &'static str,
        start: impl FnOnce(&Background) + Send + 'static,
    ) -> io::Result<()> {
        let end = self.end.clone();
        // Made on the thread: what it holds stays there.
        let work = move || async move {
            let loops = Background::new();
            start(&loops);
            end.wait().await;
            loops.finish(FINISH - MARGIN).await;
        };
        let thread = std::thread::Builder::new()
            .name(name.to_owned())
            .spawn(move || kinetio::block_on(work()))?;
        self.running.push(Running {
            name,
            tell: None,
            thread,
        });
        Ok(())
    }

    /// Tells every loop to end, all at once.
    fn tell(&mut self) {
        self.end.stop(Why::Asked);
        for r in &mut self.running {
            if let Some(tell) = r.tell.take() {
                tell();
            }
        }
    }

    /// Ends every loop and waits until all have, `limit` at most: the
    /// process ends after, and takes those still busy with it. For the
    /// thread the server ran on, once it answered its last call, so that
    /// the counts and answers of that one are written too.
    pub fn finish(mut self, limit: Duration) {
        self.tell();
        let until = Instant::now() + limit;
        for r in std::mem::take(&mut self.running) {
            while !r.thread.is_finished() && Instant::now() < until {
                std::thread::sleep(LOOK);
            }
            if !r.thread.is_finished() {
                log::warn(
                    "shutdown: still busy, left behind",
                    &[("in", r.name.into())],
                );
            } else if r.thread.join().is_err() {
                log::error("shutdown: its thread broke", &[("in", r.name.into())]);
            }
        }
    }
}

impl Drop for Loops {
    /// A server that couldn't start leaves none running.
    fn drop(&mut self) {
        self.tell();
    }
}

/// The loops that mostly wait.
fn housekeeping(loops: &Background, shared: &Shared) {
    workers::remote::through(shared.machines.pool());
    let core = Core::new(shared);
    let (db, audits) = (core.db.clone(), core.log.clone());
    let notifier = Notifier::new(db.clone(), shared.secrets.clone());

    let sender = Dispatcher::new(
        db.clone(),
        shared.secrets.clone(),
        shared.allow_private_webhooks,
        shared.webhook_workers,
        Some(notifier.clone()),
        dispatch::queued(),
    );
    loops.start("webhook dispatcher", move |stop| {
        sender.clone().run(stop, dispatch::LOOK_EVERY)
    });

    let at = db.clone();
    loops.start("janitor", move |stop| {
        janitor::run(at.clone(), audits.clone(), stop)
    });

    // Prediction counts and the answers kept for feedback are written in
    // batches, and once more on the way out.
    let (at, meter, answers) = (db.clone(), shared.meter.clone(), shared.answers.clone());
    loops.start("usage flush", move |stop| {
        let answers = answers.clone();
        let more = async move |db: &AsyncPgDb| answers.flush(db).await;
        usage::run(at.clone(), meter.clone(), stop, more)
    });

    let at = db.clone();
    loops.start("file reminders", move |stop| {
        reminders::run(at.clone(), stop, reminders::EVERY)
    });

    // How the models do on what people ask them: an alert may have one
    // taught again, which queues a run for the training thread.
    let checks = Checks::new(
        db.clone(),
        shared.data.clone(),
        Some(notifier),
        Rc::new(Again::new(&core)),
        |zip| archives::table(zip).ok(),
    );
    loops.start("quality check", move |stop| checks.clone().run(stop));

    let waiting = shared.uploads.clone();
    loops.start("unused uploads", move |stop| waiting.clone().run(stop));

    // Scores are worked out in memory, so those a stopped server left never
    // end by themselves. One begun from now on isn't one of them.
    let (at, now) = (db, Utc::now());
    loops.start("unfinished benchmark scores", move |stop| {
        let db = at.clone();
        async move {
            let closed = async {
                let db = db.get().await?;
                let closed = fail_unfinished(&db, now).await;
                closed.map_err(|e| e.message)
            };
            if let Some(Err(e)) = stop.or(closed).await {
                log::warn(
                    "couldn't close unfinished benchmark scores",
                    &[("error", e.into())],
                );
            }
        }
    });

    let fleet = Rc::new(core.workers());
    loops.start("GPU launcher", move |stop| rent(fleet.clone(), stop));

    let settings = core.settings();
    loops.start("automatic updates", move |stop| {
        let settings = settings.clone();
        async move {
            stop.or(settings.run_updates(UPDATES_EVERY)).await;
        }
    });
}

/// Looks after the rented GPUs until it is time to stop.
async fn rent(fleet: Rc<Workers>, stop: Stop) {
    let told = Told::new();
    let tell = async {
        stop.wait().await;
        told.stop(Why::Asked);
    };
    join(fleet.rent_gpus(&told), tell).await;
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    /// Waits until `seen` counts `n`, ten seconds at most.
    fn until(seen: &AtomicUsize, n: usize) {
        let end = Instant::now() + Duration::from_secs(10);
        while seen.load(Ordering::SeqCst) < n {
            assert!(Instant::now() < end, "it didn't happen in time");
            std::thread::sleep(LOOK);
        }
    }

    #[test]
    fn each_loop_has_its_thread_and_ends_when_told() {
        let shared = Shared::new(None, "/nonexistent");
        let (ran, ended) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
        let mut loops = Loops::default();
        for name in ["one", "two"] {
            let (ran, ended) = (ran.clone(), ended.clone());
            let work = move |_: Shared, stop: Stop| {
                let (ran, ended) = (ran.clone(), ended.clone());
                async move {
                    assert_eq!(std::thread::current().name(), Some(name));
                    assert!(workers::remote::is_on());
                    ran.fetch_add(1, Ordering::SeqCst);
                    stop.wait().await;
                    ended.fetch_add(1, Ordering::SeqCst);
                }
            };
            loops.own(name, &shared, work).unwrap();
        }
        // One with a way of its own to end.
        let (word, hears) = std::sync::mpsc::channel::<()>();
        let over = ended.clone();
        let thread = std::thread::spawn(move || {
            hears.recv().unwrap();
            over.fetch_add(1, Ordering::SeqCst);
        });
        loops.join("three", move || word.send(()).unwrap(), thread);
        until(&ran, 2);
        assert_eq!(ended.load(Ordering::SeqCst), 0);
        loops.finish(FINISH);
        assert_eq!(ended.load(Ordering::SeqCst), 3);
    }

    #[test]
    fn a_stuck_thread_is_left_behind_and_dropping_tells_the_rest() {
        let mut loops = Loops::default();
        let stuck = std::thread::spawn(|| std::thread::sleep(Duration::from_secs(3)));
        loops.join("stuck", || (), stuck);
        let began = Instant::now();
        loops.finish(Duration::from_millis(50));
        assert!(began.elapsed() < Duration::from_secs(2));

        let told = Arc::new(AtomicUsize::new(0));
        let mut loops = Loops::default();
        let seen = told.clone();
        let tell = move || {
            seen.fetch_add(1, Ordering::SeqCst);
        };
        loops.join("early", tell, std::thread::spawn(|| ()));
        drop(loops);
        assert_eq!(told.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn none_run_beside_a_go_server() {
        let mut shared = Shared::new(None, "/nonexistent");
        shared.upstream = Some("http://127.0.0.1:1".into());
        assert!(Loops::start(&shared).unwrap().running.is_empty());
    }
}
