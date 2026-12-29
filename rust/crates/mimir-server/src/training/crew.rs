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
use super::wire;
use crate::asking::kind;

/// How often a run on a worker looks whether it should stop.
const LOOK: Duration = Duration::from_millis(100);

/// The workers linked to this server. A run on one is followed on the
/// thread the queue gave it; the links themselves are on the cores.
pub struct Crew {
    pub pool: Pool,
    pub side: Arc<Side>,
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
) -> Ran {
    let done = kinetio::block_on(async {
        match select(std::pin::pin!(run), std::pin::pin!(watch(follow, stop))).await {
            Either::Left(done) => done,
            Either::Right(never) => match never {},
        }
    });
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
        Why::WaitForWorkers => Error::WaitForWorkers,
        Why::Stopped => Error::Stopped,
        Why::TimedOut => Error::TimedOut,
        why => Error::other(why.to_string()),
    }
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
        // The task holds a copy of the examples: make none for nobody.
        if wire::weight(t) > MAX_TASK_BYTES || !self.can_train(&t.arch.name, worker) {
            return None;
        }
        let stop = Stop::new();
        let task = wire::task(job, t);
        let run = self.pool.train(worker, task, &stop, follower(follow));
        wait(follow, &stop, run)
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
        let task = wire::task(job, t);
        let run = self.pool.train_group(split, task, &stop, follower(follow));
        wait(follow, &stop, run)
    }

    fn custom(&self, architecture: &str) -> Option<Architecture> {
        let name = architecture.to_owned();
        let found = self.side.ask(SOON, async move |desk| {
            let found = kind(&desk.db().await?, &name).await;
            found.map_err(from_api)
        });
        found.ok().flatten()
    }

    fn training_only(&self, worker: &str) -> bool {
        self.pool.training_only(worker)
    }
}
