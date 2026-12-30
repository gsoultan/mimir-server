// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The queue of jobs, over a store in memory: how jobs share the slots,
//! wait for workers and memory, and end.
#![allow(clippy::unwrap_used, clippy::panic)]

mod common;
mod shelf;

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Barrier, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use mimir_training::jobs::{Job, JobStatus, Origin, Ran};
use mimir_training::runner::{MAX_LOST_WORKERS, MAX_LOW_MEMORY_STOPS};
use mimir_training::{Epoch, Error, Follow, Jobs, Outcome, Result, Settings, Task, Workers};
use shelf::{ends, Office};

fn kinds() -> String {
    format!("x,kind\n{}", "1,a\n2,b\n".repeat(10))
}

fn office() -> Arc<Office> {
    Office::with(kinds(), "kind", Origin::Upload)
}

fn two_jobs(o: &Office) -> Vec<String> {
    (0..2).map(|_| o.queue("table-mlp", |_| {})).collect()
}

fn made() -> Outcome {
    Outcome {
        weights: b"weights".to_vec(),
        history: vec![Epoch {
            epoch: 1,
            accuracy: 0.9,
            ..Epoch::default()
        }],
        ..Outcome::default()
    }
}

fn wait_for(what: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_secs(10);
    while !what() {
        assert!(Instant::now() < end, "it never happened");
        thread::sleep(Duration::from_millis(5));
    }
}

/// Runs until something stops it.
fn long(_: &Task<'_>, follow: &dyn Follow) -> Result<Outcome> {
    wait_for(|| follow.stopped());
    Err(Error::Stopped)
}

/// Workers that do as a test says with a run, and count how many they had
/// at once.
struct Pool<F> {
    at_once: AtomicUsize,
    peak: AtomicUsize,
    /// The most and the least workers each run was offered to.
    groups: Mutex<Vec<(usize, usize)>>,
    does: F,
}

fn pool<F>(does: F) -> Arc<Pool<F>>
where
    F: Fn(&dyn Follow) -> Ran + Send + Sync + 'static,
{
    Arc::new(Pool {
        at_once: AtomicUsize::new(0),
        peak: AtomicUsize::new(0),
        groups: Mutex::default(),
        does,
    })
}

impl<F: Fn(&dyn Follow) -> Ran + Send + Sync> Workers for Pool<F> {
    fn can_train(&self, _: &str, worker: &str) -> bool {
        worker != "away"
    }

    fn train(&self, _: &str, _: &str, _: &Task<'_>, follow: &dyn Follow) -> Ran {
        let n = self.at_once.fetch_add(1, Ordering::SeqCst) + 1;
        self.peak.fetch_max(n, Ordering::SeqCst);
        let ran = (self.does)(follow);
        self.at_once.fetch_sub(1, Ordering::SeqCst);
        ran
    }

    fn train_group(&self, _: &str, most: usize, least: usize, _: &Task<'_>, _: &dyn Follow) -> Ran {
        self.groups.lock().unwrap().push((most, least));
        (least > 4).then(|| (String::new(), Err(Error::WaitForWorkers)))
    }

    fn training_only(&self, worker: &str) -> bool {
        worker == "gpu"
    }
}

fn on_w1() -> Ran {
    Some(("w1".into(), Ok(made())))
}

#[test]
fn jobs_run_at_once() {
    let o = office();
    let ids = two_jobs(&o);
    o.local.store(false, Ordering::SeqCst);
    // Each returns only once both are in.
    let both = Barrier::new(2);
    let w = pool(move |_: &dyn Follow| {
        both.wait();
        on_w1()
    });
    o.runner(Some(w.clone())).jobs_at_once(2).tick();
    assert_eq!(w.peak.load(Ordering::SeqCst), 2);
    assert_eq!(ends(&o, &ids), HashSet::from([JobStatus::Succeeded]));
    assert_eq!(o.done.lock().unwrap().len(), 2);
    let shelf = o.shelf();
    assert_eq!(shelf.workers[&ids[0]], "w1");
    assert_eq!(shelf.models.len(), 2);
    assert!(shelf.jobs.iter().all(|j| !j.model_id.is_empty()));
    assert!((shelf.models[0].0.accuracy - 0.9).abs() < 1e-12);
}

#[test]
fn no_more_run_at_once_than_asked() {
    let o = office();
    let ids = two_jobs(&o);
    o.local.store(false, Ordering::SeqCst);
    let w = pool(|_: &dyn Follow| on_w1());
    o.runner(Some(w.clone())).jobs_at_once(1).tick();
    assert_eq!(w.peak.load(Ordering::SeqCst), 1);
    assert_eq!(ends(&o, &ids), HashSet::from([JobStatus::Succeeded]));
}

/// Stopping the server waits for the runs, which stop and go back in the
/// queue.
#[test]
fn stopping_puts_runs_back_in_the_queue() {
    let o = office();
    let ids = two_jobs(&o);
    o.local.store(false, Ordering::SeqCst);
    let w = pool(|follow: &dyn Follow| {
        wait_for(|| follow.stopped());
        Some(("w1".into(), Err(Error::Stopped)))
    });
    let r = o.runner(Some(w.clone())).jobs_at_once(2);
    thread::scope(|s| {
        let run = s.spawn(|| r.run());
        wait_for(|| w.at_once.load(Ordering::SeqCst) == 2);
        r.stop();
        wait_for(|| run.is_finished());
    });
    assert_eq!(w.at_once.load(Ordering::SeqCst), 0);
    assert_eq!(ends(&o, &ids), HashSet::from([JobStatus::Queued]));
    assert!(o.done.lock().unwrap().is_empty());
}

/// With nothing queued it looks once and then waits, and it looks again
/// when asked to.
#[test]
fn an_empty_queue_is_left_alone() {
    let o = office();
    let r = o.taught_by(Box::new(|_, _| Ok(made())));
    let looks = || o.looks.load(Ordering::SeqCst);
    thread::scope(|s| {
        s.spawn(|| r.run());
        thread::sleep(Duration::from_millis(500));
        assert!(looks() <= 2, "{} looks", looks());
        let id = o.queue("table-mlp", |_| {});
        r.kick();
        wait_for(|| o.status(&id) == JobStatus::Succeeded);
        r.stop();
    });
}

#[test]
fn a_run_that_breaks_fails_alone() {
    let o = office();
    let ids = two_jobs(&o);
    let first = AtomicBool::new(true);
    let r = o.taught_by(Box::new(move |_, _| {
        if first.swap(false, Ordering::SeqCst) {
            panic!("a bug");
        }
        Ok(made())
    }));
    r.tick();
    let both = HashSet::from([JobStatus::Failed, JobStatus::Succeeded]);
    assert_eq!(ends(&o, &ids), both);
    let shelf = o.shelf();
    let failed = shelf.jobs.iter().find(|j| j.status == JobStatus::Failed);
    let says = &failed.unwrap().error;
    assert!(says.contains("internal error"), "{says}");
}

/// Nothing starts here while memory is short.
#[test]
fn an_end_the_store_refuses_is_a_failure_of_the_server() {
    let o = office();
    let refuse = |status| o.refuses.lock().unwrap().insert(status);
    let teach = || o.taught_by(Box::new(|_, _| Ok(made()))).tick();
    let id = o.queue("table-mlp", |_| {});
    refuse(JobStatus::Succeeded);
    teach();
    let j = o.job(&id).unwrap();
    assert_eq!(j.status, JobStatus::Failed);
    assert!(j.error.starts_with("Training stopped with an internal"));
    assert_eq!(*o.done.lock().unwrap(), [JobStatus::Failed]);

    // One that can't be stored at all is left for the next start, and nobody
    // hears that it is over.
    let id = o.queue("table-mlp", |_| {});
    refuse(JobStatus::Failed);
    teach();
    assert_eq!(o.status(&id), JobStatus::Running);
    assert_eq!(o.done.lock().unwrap().len(), 1);
}

#[test]
fn a_job_claimed_with_the_answer_lost_waits_again() {
    let o = office();
    let id = o.queue("table-mlp", |_| {});
    o.loses.store(true, Ordering::SeqCst);
    let runner = o.taught_by(Box::new(|_, _| Ok(made())));
    thread::scope(|s| {
        s.spawn(|| runner.run());
        wait_for(|| o.looks.load(Ordering::SeqCst) > 0);
        runner.kick();
        wait_for(|| o.status(&id) == JobStatus::Succeeded);
        runner.stop();
    });
    assert_eq!(o.shelf().models.len(), 1);
}

#[test]
fn runs_wait_for_memory() {
    let o = office();
    let ids = two_jobs(&o);
    let r = o.taught_by(Box::new(|_, _| Ok(made())));
    o.free.store(false, Ordering::SeqCst);
    r.tick();
    assert_eq!(ends(&o, &ids), HashSet::from([JobStatus::Queued]));
    assert!(o.shelf().models.is_empty());
    o.free.store(true, Ordering::SeqCst);
    r.tick();
    assert_eq!(ends(&o, &ids), HashSet::from([JobStatus::Succeeded]));
}

/// A run stopped for memory goes back in the queue, and fails with a
/// reason once it has been stopped too often.
#[test]
fn a_run_stopped_for_memory_too_often_fails() {
    let o = office();
    let id = o.queue("table-mlp", |_| {});
    let (started, starts) = mpsc::channel();
    let r = o.taught_by(Box::new(move |t, follow| {
        started.send(()).unwrap();
        long(t, follow)
    }));
    // Nothing runs, so nothing is stopped.
    r.stop_for_memory();
    for stop in 1..=MAX_LOW_MEMORY_STOPS {
        thread::scope(|s| {
            s.spawn(|| r.tick());
            starts.recv_timeout(Duration::from_secs(10)).unwrap();
            r.stop_for_memory();
        });
        let j = o.shelf().jobs[0].clone();
        if stop < MAX_LOW_MEMORY_STOPS {
            assert_eq!((j.status, &*j.error), (JobStatus::Queued, ""));
            // Right after a stop nothing starts here for a while.
            r.tick();
            assert!(starts.try_recv().is_err());
            o.later(Duration::from_secs(61));
        } else {
            assert_eq!(j.status, JobStatus::Failed);
            let says = "This run needed more memory than could be spared, and was stopped 3 times";
            assert!(j.error.starts_with(says), "{}", j.error);
        }
    }
    assert_eq!(o.status(&id), JobStatus::Failed);
    // The next one waits too.
    let next = o.queue("table-mlp", |_| {});
    r.tick();
    assert_eq!(o.status(&next), JobStatus::Queued);
}

/// What a worker hands back is put in the queue, not failed, and isn't
/// offered to it again at once.
#[test]
fn runs_a_worker_hands_back_are_queued() {
    for e in [
        Error::LowMemory("on w1".into()),
        Error::WorkerLost(String::new()),
        Error::NoWorker,
    ] {
        let o = office();
        o.local.store(false, Ordering::SeqCst);
        let id = o.queue("table-mlp", |_| {});
        let handed = (e.clone(), Arc::new(AtomicUsize::new(0)));
        let calls = Arc::clone(&handed.1);
        let r = o.runner(Some(pool(move |_: &dyn Follow| {
            handed.1.fetch_add(1, Ordering::SeqCst);
            Some(("w1".into(), Err(handed.0.clone())))
        })));
        thread::scope(|s| {
            s.spawn(|| r.run());
            thread::sleep(Duration::from_millis(300));
            r.stop();
        });
        assert_eq!(calls.load(Ordering::SeqCst), 1, "{e}");
        assert_eq!(o.status(&id), JobStatus::Queued, "{e}");
        assert!(o.done.lock().unwrap().is_empty());
    }
}

/// How a run is left by each of these ends of it on a worker, one after the
/// other with a while between. A person has it run again when it failed.
fn left_by(ends: Vec<Error>) -> Vec<(JobStatus, String)> {
    let o = office();
    o.local.store(false, Ordering::SeqCst);
    o.queue("table-mlp", |_| {});
    let times = ends.len();
    let ends = Mutex::new(ends.into_iter());
    let r = o.runner(Some(pool(move |_: &dyn Follow| {
        let end = ends.lock().unwrap().next().unwrap();
        Some(("w1".into(), Err(end)))
    })));
    let mut left = Vec::new();
    for _ in 0..times {
        r.tick();
        o.later(Duration::from_secs(61));
        let j = &mut o.shelf().jobs[0];
        left.push((j.status, std::mem::take(&mut j.error)));
        j.status = JobStatus::Queued;
    }
    left
}

/// A run that keeps losing its worker isn't taught from the beginning for
/// ever: it fails, and says what to look at.
#[test]
fn a_run_that_keeps_losing_its_worker_fails() {
    let lost = Error::WorkerLost(String::new());
    let mut left = left_by(vec![lost; MAX_LOST_WORKERS + 1]);
    let again = (JobStatus::Queued, String::new());
    // Run again, it may lose as many as at first.
    assert_eq!(left.pop(), Some(again.clone()));
    let (status, says) = left.pop().unwrap();
    assert_eq!(status, JobStatus::Failed);
    let begins = "The worker teaching this run went away 3 times before it was done.";
    assert!(says.starts_with(begins), "{says}");
    assert!(left.iter().all(|end| *end == again), "{left:?}");
}

/// A worker the server let go itself isn't one that went away, and stops
/// for memory are counted apart from those that did.
#[test]
fn only_a_worker_that_went_away_counts() {
    let lost = Error::WorkerLost("w1".into());
    let short = Error::LowMemory("w1".into());
    let ends = [
        vec![Error::LetGo; MAX_LOST_WORKERS + 1],
        vec![lost.clone(), short.clone(), lost, short],
        vec![Error::LetGo, Error::NoWorker],
    ];
    let left = left_by(ends.concat());
    let queued = |end: &(JobStatus, String)| end.0 == JobStatus::Queued;
    assert!(left.iter().all(queued), "{left:?}");
}

/// Another machine for as many hours would get no further, so one is
/// enough.
#[test]
fn a_run_longer_than_its_machine_may_be_up_fails_once() {
    let left = left_by(vec![Error::OutOfHours(6)]);
    let [(status, says)] = &left[..] else {
        panic!("{left:?}");
    };
    assert_eq!(*status, JobStatus::Failed);
    let begins = "The rented GPU reached its limit of 6 hours before this run was done. ";
    assert!(says.starts_with(begins), "{says}");
}

#[test]
fn a_person_can_stop_a_run() {
    let o = office();
    let ids = two_jobs(&o);
    let (started, starts) = mpsc::channel();
    let r = o.taught_by(Box::new(move |t, follow| {
        started.send(()).unwrap();
        long(t, follow)
    }));
    thread::scope(|s| {
        s.spawn(|| r.tick());
        starts.recv_timeout(Duration::from_secs(10)).unwrap();
        // One is taught, the other waits for its turn here.
        wait_for(|| ids.iter().all(|id| o.status(id) == JobStatus::Running));
        assert!(!r.cancel("another"));
        assert!(ids.iter().all(|id| r.cancel(id)));
    });
    assert_eq!(ends(&o, &ids), HashSet::from([JobStatus::Cancelled]));
    assert!(ids.iter().all(|id| !r.cancel(id)));
    assert_eq!(o.done.lock().unwrap().len(), 2);
}

/// A job for one worker waits for it and doesn't hold up the others; what
/// it makes stays there, unless that worker only teaches.
#[test]
fn a_job_waits_for_the_worker_it_asks_for() {
    let o = office();
    let asks = |w: &'static str| o.queue("table-mlp", move |j: &mut Job| j.run_on = w.into());
    let (away, there, gpu) = (asks("away"), asks("w1"), asks("gpu"));
    o.runner(Some(pool(|_: &dyn Follow| on_w1()))).tick();
    assert_eq!(o.status(&away), JobStatus::Queued);
    assert_eq!(o.status(&there), JobStatus::Succeeded);
    assert_eq!(o.status(&gpu), JobStatus::Succeeded);
    let shelf = o.shelf();
    let on = |id: &str| {
        let m = shelf.models.iter().find(|(m, _)| m.job_id == id);
        m.unwrap().0.worker_id.clone()
    };
    assert_eq!((&*on(&there), &*on(&gpu)), ("w1", ""));
}

/// How many workers a run is split between.
#[test]
fn big_tables_are_split_between_workers() {
    let offered = |kind: &str, workers: usize, rows: i64, server: usize| {
        let o = office();
        o.group.store(server, Ordering::SeqCst);
        o.shelf().datasets.get_mut("d").unwrap().0.rows = rows;
        let id = o.queue(kind, |j| {
            j.settings = Settings {
                workers,
                ..j.settings.clone()
            }
        });
        let w = pool(|_: &dyn Follow| on_w1());
        let r = o.runner(Some(w.clone()));
        r.tick();
        let offers = w.groups.lock().unwrap().clone();
        (offers, o.status(&id))
    };
    let done = JobStatus::Succeeded;
    let forest = "table-forest";
    assert_eq!(offered(forest, 0, 1_000_000, 4), (vec![(4, 0)], done));
    assert_eq!(offered(forest, 0, 1000, 4), (vec![], done));
    assert_eq!(offered(forest, 3, 1000, 4), (vec![(3, 3)], done));
    assert_eq!(offered(forest, 1, 1_000_000, 4), (vec![], done));
    assert_eq!(offered("table-svm", 5, 1_000_000, 4), (vec![], done));
    assert_eq!(offered(forest, 0, 1_000_000, 1), (vec![], done));
}

/// A run that asked for more workers than are free waits for them.
#[test]
fn a_split_run_waits_for_its_workers() {
    let o = office();
    let id = o.queue("table-forest", |j| j.settings.workers = 5);
    let w = pool(|_: &dyn Follow| on_w1());
    o.runner(Some(w.clone())).tick();
    assert_eq!(*w.groups.lock().unwrap(), [(5, 5)]);
    assert_eq!(o.status(&id), JobStatus::Queued);
    assert_eq!(w.peak.load(Ordering::SeqCst), 0);
}
