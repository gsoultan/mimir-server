// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The workers, as the queue of training jobs sees them: Go's `Train` and
//! `TrainGroup` of internal/cluster with the runs as internal/training
//! describes them.
//!
//! The queue waits for a run on a thread of its own, so each run here has
//! a small runtime of its own on that thread; the pool is shared by all.

use std::fmt;
use std::pin::pin;
use std::time::Duration;

use kinetio::future::{select, Either};
use kinetio::time::sleep;
use mimir_api::mimir::v1 as pb;
use mimir_arch::Architecture;
use mimir_cluster::{Failed, Pool, Split, Stop, Trained, Why, MAX_TASK_BYTES};
use mimir_training::jobs::Ran;
use mimir_training::{Error, Follow, Task, Workers};

use super::tasks;

/// How often whoever follows a run is asked whether to stop it.
const LOOK: Duration = Duration::from_millis(100);

/// Finds the kind of model a name stands for that someone described, for
/// their own workers to run.
type Kinds = Box<dyn Fn(&str) -> Option<Architecture> + Send + Sync>;

/// Hands runs of the queue to the connected workers.
pub struct Teachers {
    pool: Pool,
    kinds: Kinds,
}

impl fmt::Debug for Teachers {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Teachers").finish_non_exhaustive()
    }
}

impl Teachers {
    /// Those of `pool`. `kinds` looks up the kinds of model people
    /// described themselves (Settings → Model types).
    pub fn new(
        pool: Pool,
        kinds: impl Fn(&str) -> Option<Architecture> + Send + Sync + 'static,
    ) -> Teachers {
        Teachers {
            pool,
            kinds: Box::new(kinds),
        }
    }
}

/// Why a run has no result, in the queue's words.
fn why(failed: mimir_cluster::Error) -> Error {
    use mimir_cluster::Error as Lost;
    match failed {
        Lost::LinkLost => Error::WorkerLost(String::new()),
        Lost::MemberLost(name) => Error::WorkerLost(name),
        Lost::LowMemory(name) => Error::LowMemory(name),
        Lost::WaitForWorkers => Error::WaitForWorkers,
        Lost::Stopped => Error::Stopped,
        Lost::TimedOut => Error::TimedOut,
        other => Error::Other(other.to_string()),
    }
}

fn ran(end: Result<Option<Trained>, Failed>) -> Ran {
    match end {
        Ok(taught) => taught.map(|t| (t.worker, Ok(tasks::made(t.result)))),
        Err(failed) => Some((failed.worker, Err(why(failed.error)))),
    }
}

/// Waits for a run on this thread, passing on how far it is, and stops it
/// when `follow` says so.
fn follow_to_end(
    follow: &dyn Follow,
    teach: impl AsyncFnOnce(&Stop, &mut dyn FnMut(pb::TrainProgress)) -> Result<Option<Trained>, Failed>,
) -> Ran {
    let stop = Stop::new();
    let mut tell = |p: pb::TrainProgress| {
        let count = |n| usize::try_from(n).unwrap_or(0);
        let history = tasks::history(&p.history);
        follow.progress(
            count(p.epoch),
            count(p.step),
            count(p.steps_per_epoch),
            &history,
        );
    };
    let end = kinetio::block_on(async {
        let mut run = pin!(teach(&stop, &mut tell));
        let watch = pin!(async {
            while !follow.stopped() {
                sleep(LOOK).await;
            }
            stop.stop(Why::Asked);
        });
        match select(run.as_mut(), watch).await {
            Either::Left(end) => end,
            // It ends once its workers said that they stopped.
            Either::Right(()) => run.await,
        }
    });
    ran(end)
}

impl Workers for Teachers {
    fn can_train(&self, architecture: &str, worker: &str) -> bool {
        self.pool.can_train(architecture, worker)
    }

    fn train(&self, job: &str, worker: &str, t: &Task<'_>, follow: &dyn Follow) -> Ran {
        // The task holds a copy of the examples: make none for nobody.
        if tasks::weight(t) > MAX_TASK_BYTES || !self.can_train(&t.arch.name, worker) {
            return None;
        }
        let task = tasks::to_link(job, t);
        follow_to_end(follow, async |stop, tell| {
            self.pool.train(worker, task, stop, tell).await
        })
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
        if tasks::weight(t) > MAX_TASK_BYTES || could < 2 {
            return None;
        }
        let task = tasks::to_link(job, t);
        let split = Split { most, least };
        follow_to_end(follow, async |stop, tell| {
            self.pool.train_group(split, task, stop, tell).await
        })
    }

    fn custom(&self, architecture: &str) -> Option<Architecture> {
        (self.kinds)(architecture)
    }

    fn training_only(&self, worker: &str) -> bool {
        self.pool.training_only(worker)
    }
}
