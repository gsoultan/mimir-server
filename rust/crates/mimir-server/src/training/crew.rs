// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Runs taught by the connected workers.

use std::convert::Infallible;
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use kinetio::future::{select, Either};
use kinetio::time::sleep;
use mimir_api::mimir::v1 as pb;
use mimir_arch::Architecture;
use mimir_cluster::{Failed, Pool, Split, Stop, Trained, Why, MAX_TASK_BYTES};
use mimir_training::jobs::Ran;
use mimir_training::{Error, Follow, Task, Workers};

use super::datasets::from_api;
use super::side::{Side, SOON};
use super::{wire, Teacher};
use crate::asking::kind;
use crate::log;
use crate::memguard::format_bytes;

/// How often a run on a worker looks whether it should stop.
const LOOK: Duration = Duration::from_millis(100);

/// Why a run fails that no worker can be sent and this server won't teach.
const TOO_LARGE: &str = "the examples and the model it starts from are over 1 GB together, which is too large to send to a worker. Turn on \"Training on this console\" under Settings → Workers and train again on Automatic, or start from a smaller model.";

/// The workers linked to this server. A run on one is followed on the
/// thread the queue gave it; the links themselves are on the cores.
pub struct Crew {
    pub pool: Pool,
    pub side: Arc<Side>,
    /// Says whether runs are taught here too.
    pub teacher: Teacher,
}

/// Tells a worker to stop once the run is to.
async fn watch(follow: &dyn Follow, stop: &Stop) -> Infallible {
    while !follow.stopped() {
        sleep(LOOK).await;
    }
    stop.stop(Why::Asked);
    std::future::pending().await
}

/// Waits for a run on a worker, on this thread.
fn wait(
    follow: &dyn Follow,
    stop: &Stop,
    run: impl Future<Output = Result<Option<Trained>, Failed>>,
) -> Result<Option<Trained>, Failed> {
    kinetio::block_on(async {
        match select(std::pin::pin!(run), std::pin::pin!(watch(follow, stop))).await {
            Either::Left(done) => done,
            Either::Right(never) => match never {},
        }
    })
}

/// What came of it, in the queue's words.
fn ran(done: Result<Option<Trained>, Failed>) -> Ran {
    match done {
        Ok(None) => None,
        Ok(Some(t)) => Some((t.worker, Ok(wire::outcome(t.result)))),
        Err(f) => {
            let why = failed(&f);
            Some((f.worker, Err(why)))
        }
    }
}

fn failed(f: &Failed) -> Error {
    use mimir_cluster::Error as Why;
    match &f.error {
        Why::LowMemory(worker) => Error::LowMemory(worker.clone()),
        Why::LinkLost => Error::WorkerLost(String::new()),
        Why::MemberLost(worker) => Error::WorkerLost(worker.clone()),
        Why::LetGo => Error::LetGo,
        Why::OutOfHours(limit) => Error::OutOfHours(limit.as_secs() / 3600),
        Why::WaitForWorkers => Error::WaitForWorkers,
        Why::NoRoom(need) => Error::NoRoom(size(*need)),
        Why::OverBudget { need, most } => Error::other(format!("sending this run to a worker takes about {} of the server's memory, which can spare {} at most. Raise -memory-limit or give the server more memory, or use fewer rows or a smaller model.", size(*need), size(*most))),
        Why::Stopped => Error::Stopped,
        Why::TimedOut => Error::TimedOut,
        why => Error::other(why.to_string()),
    }
}

/// So many bytes, for people.
fn size(bytes: u64) -> String {
    format_bytes(i64::try_from(bytes).unwrap_or(i64::MAX))
}

/// Whether this server can't spare the memory that sending a run takes, not
/// even with nothing else in it.
fn over_budget(f: &Failed) -> bool {
    matches!(f.error, mimir_cluster::Error::OverBudget { .. })
}

/// Passes on how far a worker says it is.
fn follower(follow: &dyn Follow) -> impl FnMut(pb::TrainProgress) + '_ {
    |p| {
        let at = |n: i32| usize::try_from(n).unwrap_or(0);
        let history = wire::history(p.history);
        follow.progress(at(p.epoch), at(p.step), at(p.steps_per_epoch), &history);
    }
}

impl Workers for Crew {
    fn can_train(&self, architecture: &str, worker: &str) -> bool {
        self.pool.can_train(architecture, worker)
    }

    fn train(&self, job: &str, worker: &str, t: &Task<'_>, follow: &dyn Follow) -> Ran {
        // One that is too large to send is taught here or nowhere. Waiting
        // for another worker, it would be read again and again for ever.
        let here = worker.is_empty() && !t.arch.custom && self.teacher.trains_here();
        if wire::weight(t) > MAX_TASK_BYTES {
            return (!here).then(|| (String::new(), Err(Error::other(TOO_LARGE))));
        }
        let stop = Stop::new();
        let lesson = wire::lesson(job, t);
        let run = self.pool.train(worker, lesson, &stop, follower(follow));
        match wait(follow, &stop, run) {
            Err(f) if here && over_budget(&f) => None,
            done => ran(done),
        }
    }

    fn settled(&self, job: &str, stored: bool) {
        self.pool.settle(job, stored);
    }

    fn slots(&self) -> usize {
        self.pool.train_slots()
    }

    fn train_group(
        &self,
        job: &str,
        most: usize,
        least: usize,
        t: &Task<'_>,
        follow: &dyn Follow,
    ) -> Ran {
        let could = self.pool.group_workers(&t.arch.name).len();
        if wire::weight(t) > MAX_TASK_BYTES || could < 2 {
            return None;
        }
        let stop = Stop::new();
        let split = Split { most, least };
        let lesson = wire::lesson(job, t);
        let run = self
            .pool
            .train_group(split, lesson, &stop, follower(follow));
        match wait(follow, &stop, run) {
            // As for one worker, where it is said what becomes of it.
            Err(f) if over_budget(&f) => None,
            done => ran(done),
        }
    }

    fn custom(&self, architecture: &str) -> Option<Architecture> {
        let found = self.side.insist(|| {
            let name = architecture.to_owned();
            self.side.ask(SOON, async move |desk| {
                let found = kind(&desk.db().await?, &name).await;
                found.map_err(from_api)
            })
        });
        found.unwrap_or_else(|e| {
            let of = ("architecture", architecture.into());
            log::error("custom model type", &[of, ("error", e.to_string().into())]);
            None
        })
    }

    fn training_only(&self, worker: &str) -> bool {
        self.pool.training_only(worker)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use mimir_training::{Nobody, Settings, Source};

    use super::*;
    use crate::app::Shared;
    use crate::training::Options;

    #[test]
    fn what_memory_is_missing_is_said() {
        use mimir_cluster::Error as Why;
        let of = |error| {
            let worker = String::new();
            failed(&Failed { worker, error })
        };
        // It may be there later, so the queue says it when it gives up.
        assert_eq!(of(Why::NoRoom(3 << 29)), Error::NoRoom("1.5 GiB".into()));
        let (need, most) = (3 << 29, 1 << 30);
        let never = of(Why::OverBudget { need, most });
        let says = "sending this run to a worker takes about 1.5 GiB of the server's memory, which can spare 1.0 GiB at most. Raise -memory-limit or give the server more memory, or use fewer rows or a smaller model.";
        assert_eq!(never, Error::other(says));
    }

    /// A run whose file alone is over what a worker takes. Its bytes are
    /// never touched, so the system gives them no memory.
    #[test]
    fn a_run_too_large_to_send_is_taught_here_or_fails() {
        let (side, thread) = Side::start(Shared::new(None, "/nonexistent")).unwrap();
        let mut crew = Crew {
            pool: Pool::new(mimir_cluster::Options::default()),
            side: Arc::new(side),
            teacher: Teacher::new(Options::default()),
        };
        let source = Source {
            file: vec![0; MAX_TASK_BYTES + 1].into(),
            ..Source::default()
        };
        let task = Task {
            arch: mimir_arch::lookup("language-model").unwrap(),
            source: &source,
            settings: Settings::default(),
            history: Vec::new(),
            checkpoints: None,
            base: None,
            ready: None,
            group: None,
        };
        let (worker, made) = crew.train("run", "", &task, &Nobody).unwrap();
        let why = made.unwrap_err().to_string();
        assert!(why.contains("too large to send to a worker"), "{why}");
        assert_eq!(worker, "");
        // Where runs are taught here too, it is left to this server.
        crew.teacher = Teacher::new(Options {
            standalone: true,
            train_here: true,
            ..Options::default()
        });
        assert!(crew.train("run", "", &task, &Nobody).is_none());
        // Placed on a worker, it can go nowhere else.
        assert!(crew.train("run", "gpu", &task, &Nobody).is_some());
        crew.side.end();
        thread.join().unwrap();
    }
}
