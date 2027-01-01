// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What this server allows the queue of runs, and what it is told of them.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use mimir_arch::starting::Starting;
use mimir_cluster::{Stop, Why};
use mimir_training::digits::missing;
use mimir_training::jobs::{Job, Level};
use mimir_training::memory::planned_limit;
use mimir_training::{Error, Follow, Host, Result};

use super::done;
use super::setting::Kept;
use super::side::Side;
use crate::log;
use crate::memguard::{self, Guard};
use crate::workers::{digits, starting};

/// How long telling everyone that a run is over may take: the audit log,
/// the webhooks and the alerts.
const TELL: Duration = Duration::from_secs(2 * 60);

/// How often a download looks whether its run should stop.
const LOOK: Duration = Duration::from_millis(100);

/// The least a step is cut to while memory is critical.
const LEAST_ROOM: usize = 64 << 20;

pub struct Here {
    pub side: Arc<Side>,
    pub setting: Kept,
    pub memory: Guard,
    /// Whether this process runs models itself.
    pub standalone: bool,
    /// Where ready-made networks to start from are kept.
    pub ready_made: PathBuf,
}

/// Fetches something on a thread of its own, which is told to stop once
/// `follow` says so.
fn until_stopped<T: Send>(
    follow: &dyn Follow,
    fetch: impl FnOnce(&Stop) -> std::result::Result<T, String> + Send,
) -> Result<T> {
    let stop = Stop::new();
    let fetched = std::thread::scope(|scope| {
        let fetching = scope.spawn(|| fetch(&stop));
        while !fetching.is_finished() {
            if follow.stopped() {
                stop.stop(Why::Asked);
            }
            std::thread::sleep(LOOK);
        }
        fetching.join()
    });
    match fetched {
        Ok(Ok(got)) => Ok(got),
        _ if follow.stopped() => Err(Error::Stopped),
        Ok(Err(why)) => Err(Error::other(why)),
        Err(_) => Err(Error::other("fetching what the run needs broke")),
    }
}

impl Host for Here {
    fn trains_here(&self) -> bool {
        self.standalone && self.setting.now().train_here
    }

    fn group_workers(&self) -> usize {
        self.setting.now().group_workers
    }

    fn admit(&self, need: i64) -> bool {
        self.memory.admit(need)
    }

    fn memory_limit(&self) -> Option<i64> {
        Some(planned_limit(self.memory.limit())).filter(|&n| n > 0)
    }

    /// A quarter of what computing may take, three quarters of the limit,
    /// while memory is critical, so a run goes on in smaller pieces rather
    /// than being stopped.
    fn room(&self) -> Option<usize> {
        if self.memory.level() != memguard::Level::Critical {
            return None;
        }
        let usual = usize::try_from(self.memory.limit() / 4 * 3).ok()?;
        (usual > 0).then(|| usual.min(LEAST_ROOM.max(usual / 4)))
    }

    fn digits(&self, folder: &Path, follow: &dyn Follow) -> Result<()> {
        if missing(folder).is_empty() {
            return Ok(());
        }
        until_stopped(follow, |stop| digits::fetch(folder, stop))
    }

    fn ready_made(&self, known: &Starting, follow: &dyn Follow) -> Result<PathBuf> {
        until_stopped(follow, |stop| {
            starting::fetch(&self.ready_made, known, stop)
        })
    }

    fn done(&self, job: &Job) {
        let id = job.id.clone();
        let told = self
            .side
            .ask(TELL, async move |desk| done::tell(&desk, &id).await);
        if let Err(e) = told {
            self.log(
                Level::Warn,
                &job.id,
                &format!("training: telling it is over: {e}"),
            );
        }
    }

    fn log(&self, level: Level, job: &str, what: &str) {
        let of = [("job_id", job.into())];
        let fields = if job.is_empty() { &[] } else { &of[..] };
        match level {
            Level::Info => log::info(what, fields),
            Level::Warn => log::warn(what, fields),
            Level::Error => log::error(what, fields),
        }
    }
}
