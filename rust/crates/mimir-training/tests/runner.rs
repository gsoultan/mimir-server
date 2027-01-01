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
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Barrier, Mutex, OnceLock, Weak};
use std::thread;
use std::time::{Duration, Instant};

use mimir_training::jobs::{Job, JobStatus, Origin, Ran};
use mimir_training::runner::{
    MAX_LOST_WORKERS, MAX_LOW_MEMORY_STOPS, MAX_SERVER_STOPS, MAX_WITHOUT_ROOM,
};
use mimir_training::{
    Epoch, Error, Follow, Jobs, Outcome, Result, Runner, Settings, Task, Workers,
};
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

/// Has a queue stop when its test ends, however it does: a scope waits for
/// the thread it is on.
struct Stops<'a>(&'a Runner);

impl Drop for Stops<'_> {
    fn drop(&mut self) {
        self.0.stop();
    }
}

/// Workers that do as a test says with a run, and count how many they had
/// at once.
struct Pool<F> {
    at_once: AtomicUsize,
    peak: AtomicUsize,
    /// The most and the least workers each run was offered to.
    groups: Mutex<Vec<(usize, usize)>>,
    /// For each run that is over, whether what it made is stored.
    settled: Mutex<Vec<bool>>,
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
        settled: Mutex::default(),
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

    fn settled(&self, _: &str, stored: bool) {
        self.settled.lock().unwrap().push(stored);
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

fn fails_on_w1(why: Error) -> Ran {
    Some(("w1".into(), Err(why)))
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

/// A second server on the same database puts runs back in the queue that it
/// doesn't know of. The one that teaches them doesn't begin again.
#[test]
fn a_run_put_back_by_another_server_isnt_taught_twice() {
    let o = office();
    o.local.store(false, Ordering::SeqCst);
    let id = o.queue("table-mlp", |_| {});
    let runs = Arc::new(AtomicUsize::new(0));
    let (n, other) = (Arc::clone(&runs), Arc::clone(&o));
    let w = pool(move |_: &dyn Follow| {
        n.fetch_add(1, Ordering::SeqCst);
        other.reset_running(&[]).unwrap();
        let looks = other.looks.load(Ordering::SeqCst);
        wait_for(|| other.looks.load(Ordering::SeqCst) > looks + 1);
        on_w1()
    });
    let r = o.runner(Some(w)).jobs_at_once(3);
    thread::scope(|s| {
        s.spawn(|| r.run());
        let _stops = Stops(&r);
        wait_for(|| {
            r.kick();
            o.status(&id) == JobStatus::Succeeded
        });
    });
    assert_eq!(runs.load(Ordering::SeqCst), 1);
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

/// Nor is it left running for ever while the server goes on.
#[test]
fn a_run_whose_end_cant_be_stored_runs_again() {
    let o = office();
    let id = o.queue("table-mlp", |_| {});
    let refused = [JobStatus::Succeeded, JobStatus::Failed];
    o.refuses.lock().unwrap().extend(refused);
    let r = o.taught_by(Box::new(|_, _| Ok(made())));
    thread::scope(|s| {
        s.spawn(|| r.run());
        let _stops = Stops(&r);
        // It is back in the queue once it was taught, if not taken again at
        // once.
        wait_for(|| o.shelf().models.len() == 1 && o.status(&id) == JobStatus::Queued);
        o.refuses.lock().unwrap().clear();
        o.later(Duration::from_secs(10));
        r.kick();
        wait_for(|| o.status(&id) == JobStatus::Succeeded);
    });
    assert_eq!(*o.done.lock().unwrap(), [JobStatus::Succeeded]);
}

/// Telling everyone that a run is over may take minutes, and a person may
/// resume it meanwhile. It is followed like any other.
#[test]
fn a_run_resumed_while_everyone_is_told_can_be_stopped() {
    let o = office();
    o.local.store(false, Ordering::SeqCst);
    let id = o.queue("table-mlp", |_| {});
    let (tell, told) = mpsc::channel();
    let telling = move || told.recv().unwrap();
    *o.telling.lock().unwrap() = Some(Box::new(telling));
    let runs = Arc::new(AtomicUsize::new(0));
    let nth = Arc::clone(&runs);
    let w = pool(move |follow: &dyn Follow| {
        match nth.fetch_add(1, Ordering::SeqCst) {
            0 => return fails_on_w1(Error::other("no luck")),
            1 => wait_for(|| follow.stopped()),
            _ => return on_w1(),
        }
        fails_on_w1(Error::Stopped)
    });
    let r = o.runner(Some(w)).jobs_at_once(2);
    thread::scope(|s| {
        s.spawn(|| r.run());
        let _stops = Stops(&r);
        wait_for(|| o.status(&id) == JobStatus::Failed);
        assert!(o
            .move_on(&id, JobStatus::Failed, JobStatus::Queued)
            .unwrap());
        r.kick();
        wait_for(|| runs.load(Ordering::SeqCst) == 2);
        // Another only finds a place once everyone has been told.
        let next = o.queue("table-mlp", |_| {});
        tell.send(()).unwrap();
        wait_for(|| o.status(&next) == JobStatus::Succeeded);
        assert!(r.cancel(&id), "nobody follows it any more");
        wait_for(|| o.status(&id) == JobStatus::Cancelled);
    });
}

/// A run is over once that is stored, whatever breaks after.
#[test]
fn a_run_keeps_its_end_when_telling_of_it_breaks() {
    let o = office();
    let id = o.queue("table-mlp", |_| {});
    *o.telling.lock().unwrap() = Some(Box::new(|| panic!("a bug")));
    o.taught_by(Box::new(|_, _| Ok(made()))).tick();
    assert_eq!(o.status(&id), JobStatus::Succeeded);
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

/// A run that takes the server down with it isn't started at every start: the
/// server would never be there for long. One that gets further each time is,
/// and so is one that somebody asks for again.
#[test]
fn a_run_the_server_keeps_going_down_with_fails() {
    let o = office();
    let all = std::env::temp_dir().join(format!("mimir-runs-{}", std::process::id()));
    *o.folders.lock().unwrap() = Some(all.clone());
    let id = o.queue("table-mlp", |_| {});
    let note = all.join(&id).join("tries");
    let (starts, seen) = (Arc::new(AtomicUsize::new(0)), note.clone());
    let started = Arc::clone(&starts);
    let noted = Arc::new(Mutex::new(String::new()));
    let left = Arc::clone(&noted);
    let r = o.taught_by(Box::new(move |_, _| {
        started.fetch_add(1, Ordering::SeqCst);
        *left.lock().unwrap() = std::fs::read_to_string(&seen).unwrap();
        Ok(made())
    }));
    // The server is killed while the run goes: what it had noted stays, and
    // the job, which was running, is put back in the queue at the next start.
    let killed = |epochs: usize| {
        r.tick();
        std::fs::create_dir_all(all.join(&id)).unwrap();
        std::fs::write(&note, &*noted.lock().unwrap()).unwrap();
        let j = &mut o.shelf().jobs[0];
        j.status = JobStatus::Queued;
        j.history = vec![Epoch::default(); epochs];
    };
    let stops = MAX_SERVER_STOPS as usize;
    for epochs in 1..=stops + 2 {
        killed(epochs);
    }
    assert_eq!(starts.load(Ordering::SeqCst), stops + 2);
    for _ in 0..stops {
        killed(stops + 2);
    }
    assert_eq!(starts.load(Ordering::SeqCst), 2 * stops + 2);
    r.tick();
    let j = o.job(&id).unwrap();
    assert_eq!(j.status, JobStatus::Failed);
    let says = "The server stopped 2 times during this run, so it wasn't started again.";
    assert!(j.error.starts_with(says), "{}", j.error);
    assert_eq!(starts.load(Ordering::SeqCst), 2 * stops + 2);
    assert!(!note.exists());

    // Resumed by a person, it has all its tries again.
    o.shelf().jobs[0].status = JobStatus::Queued;
    r.tick();
    assert_eq!(o.status(&id), JobStatus::Succeeded);
    assert!(!all.join(&id).exists());
    std::fs::remove_dir_all(&all).unwrap();
}

/// How many of the runs with a folder in there the server going down now would
/// be held against.
fn blamed(all: &Path) -> usize {
    let runs = std::fs::read_dir(all).unwrap();
    let noted = runs.filter(|r| r.as_ref().unwrap().path().join("tries").exists());
    noted.count()
}

/// The server going down is held against the run that learns here then: not
/// against one that waits for its turn or that a worker teaches, nor when it
/// was told to stop.
#[test]
fn only_the_run_that_learns_here_is_blamed() {
    let o = office();
    let all = std::env::temp_dir().join(format!("mimir-waits-{}", std::process::id()));
    *o.folders.lock().unwrap() = Some(all.clone());
    let ids = two_jobs(&o);
    let (started, starts) = mpsc::channel();
    let (go_on, goes_on) = mpsc::channel::<()>();
    let goes_on = Mutex::new(goes_on);
    let r = o.taught_by(Box::new(move |_, _| {
        started.send(()).unwrap();
        goes_on.lock().unwrap().recv().unwrap();
        Ok(made())
    }));
    thread::scope(|s| {
        s.spawn(|| r.tick());
        // Both have begun, and one of them waits for the other.
        starts.recv_timeout(Duration::from_secs(10)).unwrap();
        wait_for(|| ids.iter().all(|id| all.join(id).exists()));
        wait_for(|| blamed(&all) == 1);
        go_on.send(()).unwrap();
        starts.recv_timeout(Duration::from_secs(10)).unwrap();
        wait_for(|| blamed(&all) == 1);
        go_on.send(()).unwrap();
    });

    // It is offered to the workers first, and then learns here after all.
    let (at, here) = (all.clone(), all.clone());
    let w = pool(move |_| {
        assert_eq!(blamed(&at), 0);
        None
    });
    let r = o.runner(Some(w)).taught_by(Box::new(move |_, _| {
        assert_eq!(blamed(&here), 1);
        Ok(made())
    }));
    let id = o.queue("table-mlp", |_| {});
    r.tick();
    assert_eq!(o.status(&id), JobStatus::Succeeded);

    // One that is slow to notice that the server stops may be cut off.
    let at = all.clone();
    let r = o.taught_by(Box::new(move |_, follow| {
        wait_for(|| follow.stopped());
        wait_for(|| blamed(&at) == 0);
        Err(Error::Stopped)
    }));
    let id = o.queue("table-mlp", |_| {});
    thread::scope(|s| {
        s.spawn(|| r.tick());
        wait_for(|| blamed(&all) == 1);
        r.stop();
    });
    assert_eq!(o.status(&id), JobStatus::Queued);
    assert_eq!(blamed(&all), 0);
    std::fs::remove_dir_all(&all).unwrap();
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

/// What stopped a run before a person did, while it waited, doesn't count
/// once it is resumed.
#[test]
fn a_run_cancelled_while_it_waits_starts_afresh() {
    let o = office();
    o.local.store(false, Ordering::SeqCst);
    let id = o.queue("table-mlp", |_| {});
    let lost = |_: &dyn Follow| fails_on_w1(Error::WorkerLost(String::new()));
    let r = o.runner(Some(pool(lost)));
    let loses_all_but_one = || {
        for _ in 1..MAX_LOST_WORKERS {
            r.tick();
            o.later(Duration::from_secs(61));
            assert_eq!(o.status(&id), JobStatus::Queued);
        }
    };
    loses_all_but_one();
    assert!(!r.cancel(&id), "it only waits");
    loses_all_but_one();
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

/// Workers that are asked for a run just as a person cancels it.
struct Late {
    office: Arc<Office>,
    can_train: bool,
    taught: AtomicUsize,
}

impl Workers for Late {
    fn can_train(&self, _: &str, _: &str) -> bool {
        let mut shelf = self.office.shelf();
        for j in &mut shelf.jobs {
            j.status = JobStatus::Cancelled;
        }
        self.can_train
    }

    fn train(&self, _: &str, _: &str, _: &Task<'_>, _: &dyn Follow) -> Ran {
        self.taught.fetch_add(1, Ordering::SeqCst);
        on_w1()
    }
}

/// Every waiting run is claimed again and again to see whether somebody can
/// take it. One that is cancelled just then stays cancelled.
#[test]
fn a_run_cancelled_as_it_is_claimed_isnt_taught() {
    for can_train in [false, true] {
        let o = office();
        o.local.store(false, Ordering::SeqCst);
        let id = o.queue("table-mlp", |_| {});
        let late = Arc::new(Late {
            office: Arc::clone(&o),
            can_train,
            taught: AtomicUsize::new(0),
        });
        o.runner(Some(late.clone())).tick();
        assert_eq!(o.status(&id), JobStatus::Cancelled);
        assert_eq!(late.taught.load(Ordering::SeqCst), 0);
        assert!(o.done.lock().unwrap().is_empty());
    }
}

/// Nor is one taught again that a person stops when it has just gone back in
/// the queue, or was stopped for memory before.
#[test]
fn a_run_a_person_stops_isnt_taught_again() {
    let o = office();
    o.local.store(false, Ordering::SeqCst);
    let id = o.queue("table-mlp", |_| {});
    let w = pool(|_: &dyn Follow| fails_on_w1(Error::LetGo));
    let r = Arc::new(o.runner(Some(w)));
    let (runner, job) = (Arc::clone(&r), id.clone());
    let stop = move || assert!(runner.cancel(&job));
    *o.back.lock().unwrap() = Some(Box::new(stop));
    r.tick();
    assert_eq!(o.status(&id), JobStatus::Cancelled);

    let o = office();
    let id = o.queue("table-mlp", |_| {});
    let (started, starts) = mpsc::channel();
    let (go, goes) = mpsc::channel();
    let goes = Mutex::new(goes);
    let r = o.taught_by(Box::new(move |t, follow| {
        started.send(()).unwrap();
        let ended = long(t, follow);
        let () = goes.lock().unwrap().recv().unwrap();
        ended
    }));
    thread::scope(|s| {
        s.spawn(|| r.tick());
        starts.recv_timeout(Duration::from_secs(10)).unwrap();
        r.stop_for_memory();
        assert!(r.cancel(&id));
        go.send(()).unwrap();
    });
    assert_eq!(o.status(&id), JobStatus::Cancelled);
}

/// How a run is left, and how many models there are, when this happens just
/// as a worker is done with it.
fn learned_when(what: impl Fn(&Runner, &str) + Send + Sync + 'static) -> (JobStatus, usize) {
    let o = office();
    o.local.store(false, Ordering::SeqCst);
    let id = o.queue("table-mlp", |_| {});
    let queue = Arc::new(OnceLock::<Weak<Runner>>::new());
    let (runner, job) = (Arc::clone(&queue), id.clone());
    let w = pool(move |follow: &dyn Follow| {
        what(&runner.get().unwrap().upgrade().unwrap(), &job);
        assert!(follow.stopped());
        on_w1()
    });
    let r = Arc::new(o.runner(Some(w)));
    queue.set(Arc::downgrade(&r)).unwrap();
    r.tick();
    let models = o.shelf().models.len();
    (o.status(&id), models)
}

/// What took hours to learn isn't thrown away for the moment that storing
/// it takes.
#[test]
fn what_a_run_has_learned_is_stored_though_the_server_stops() {
    let stopping = learned_when(|r, _| r.stop());
    assert_eq!(stopping, (JobStatus::Succeeded, 1));
    // A person who stops the run doesn't want it.
    let cancelled = learned_when(|r, job| assert!(r.cancel(job)));
    assert_eq!(cancelled, (JobStatus::Cancelled, 0));
}

/// A worker keeps what it can make a model from again until it hears that
/// the model is stored, or won't be.
#[test]
fn a_worker_hears_what_became_of_a_run() {
    let heard = |ran: fn() -> Ran, before: fn(&Office)| {
        let o = office();
        o.local.store(false, Ordering::SeqCst);
        o.queue("table-mlp", |_| {});
        before(&o);
        let w = pool(move |_: &dyn Follow| ran());
        o.runner(Some(w.clone())).tick();
        let settled = w.settled.lock().unwrap().clone();
        settled
    };
    assert_eq!(heard(on_w1, |_| {}), [true]);
    // There was no room for it: resumed, the run needn't learn again.
    let full = |o: &Office| o.full.store(true, Ordering::SeqCst);
    assert_eq!(heard(on_w1, full), [false]);
    // It will run again.
    let away = |o: &Office| {
        let ends = [JobStatus::Succeeded, JobStatus::Failed];
        o.refuses.lock().unwrap().extend(ends);
    };
    assert!(heard(on_w1, away).is_empty());
    assert!(heard(|| fails_on_w1(Error::LetGo), |_| {}).is_empty());
}

fn no_room() -> Error {
    Error::NoRoom("900 MB".into())
}

/// A run waits for the memory that sending it takes, but not for one it may
/// never get: it fails then, and says how much it is.
#[test]
fn a_run_never_sent_for_lack_of_memory_fails() {
    // A minute passes between two tries.
    let tries = usize::try_from(MAX_WITHOUT_ROOM.as_secs() / 61).unwrap() + 2;
    let mut left = left_by(vec![no_room(); tries + 1]);
    let again = (JobStatus::Queued, String::new());
    // Run again, it may wait as long as at first.
    assert_eq!(left.pop(), Some(again.clone()));
    let (status, says) = left.pop().unwrap();
    assert_eq!(status, JobStatus::Failed);
    let begins = "Sending this run to a worker takes about 900 MB of the server's memory, ";
    assert!(says.starts_with(begins), "{says}");
    assert!(left.iter().all(|end| *end == again), "{left:?}");

    // One that was sent meanwhile has only begun to. One that found no
    // worker for a moment still waits for the same.
    let half = vec![no_room(); tries / 2 + 1];
    let failed = |between: Error| {
        let left = left_by([half.clone(), vec![between], half.clone()].concat());
        left.iter().any(|(status, _)| *status == JobStatus::Failed)
    };
    assert!(!failed(Error::LetGo));
    assert!(failed(Error::NoWorker));
}

/// Where runs are taught on the server too, one that never gets that memory
/// is, once it has waited as long. One that is to run on a certain worker
/// isn't.
#[test]
fn a_run_never_sent_for_lack_of_memory_is_taught_here() {
    for (run_on, ends) in [("", JobStatus::Succeeded), ("w1", JobStatus::Failed)] {
        let o = office();
        let id = o.queue("table-mlp", |j| j.run_on = run_on.into());
        let sent = Arc::new(AtomicUsize::new(0));
        let n = Arc::clone(&sent);
        let w = pool(move |_: &dyn Follow| {
            n.fetch_add(1, Ordering::SeqCst);
            fails_on_w1(no_room())
        });
        let r = o.runner(Some(w)).taught_by(Box::new(|_, _| Ok(made())));
        let tick = || {
            r.tick();
            o.later(Duration::from_secs(6));
            (o.status(&id), sent.load(Ordering::SeqCst))
        };
        assert_eq!(tick(), (JobStatus::Queued, 1));
        o.later(MAX_WITHOUT_ROOM / 2);
        assert_eq!(tick(), (JobStatus::Queued, 2));
        o.later(MAX_WITHOUT_ROOM / 2);
        if run_on.is_empty() {
            assert_eq!(tick(), (JobStatus::Queued, 3));
            // It waits for memory here as any other does.
            o.free.store(false, Ordering::SeqCst);
            assert_eq!(tick(), (JobStatus::Queued, 3));
            o.free.store(true, Ordering::SeqCst);
        }
        assert_eq!(tick(), (ends, 3), "on {run_on:?}");
    }
}

/// What a run that learns keeps in memory comes free when it is done, so
/// others wait for as long as it takes.
#[test]
fn a_run_waits_for_the_memory_of_those_that_learn() {
    let o = office();
    o.local.store(false, Ordering::SeqCst);
    let first = o.queue("table-mlp", |_| {});
    let runs = Arc::new(AtomicUsize::new(0));
    let nth = Arc::clone(&runs);
    let w = pool(move |follow: &dyn Follow| {
        if nth.load(Ordering::SeqCst) > 0 {
            nth.fetch_add(1, Ordering::SeqCst);
            return fails_on_w1(no_room());
        }
        follow.progress(1, 0, 0, &[]);
        nth.fetch_add(1, Ordering::SeqCst);
        wait_for(|| follow.stopped());
        fails_on_w1(Error::Stopped)
    });
    let r = o.runner(Some(w)).jobs_at_once(2);
    thread::scope(|s| {
        s.spawn(|| r.run());
        let _stops = Stops(&r);
        let tried = |n| {
            wait_for(|| runs.load(Ordering::SeqCst) == n);
            wait_for(|| {
                o.shelf()
                    .jobs
                    .iter()
                    .all(|j| j.id == first || j.status != JobStatus::Running)
            });
        };
        tried(1);
        let id = o.queue("table-mlp", |_| {});
        r.kick();
        for n in 2..5 {
            tried(n);
            assert_eq!(o.status(&id), JobStatus::Queued);
            o.later(MAX_WITHOUT_ROOM);
            r.kick();
        }
        tried(5);
        assert!(r.cancel(&first));
        wait_for(|| o.status(&first) == JobStatus::Cancelled);
        o.later(MAX_WITHOUT_ROOM);
        r.kick();
        wait_for(|| o.status(&id) == JobStatus::Failed);
    });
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
