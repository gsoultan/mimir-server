// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What this server allows the queue of runs, and what it is told of them.

use std::sync::Arc;
use std::time::Duration;

use mimir_training::jobs::{Job, Level};
use mimir_training::Host;

use super::done;
use super::setting::Kept;
use super::side::Side;
use crate::log;
use crate::memguard::{self, Guard};

/// How long telling everyone that a run is over may take: the audit log,
/// the webhooks and the alerts.
const TELL: Duration = Duration::from_secs(2 * 60);

/// The least a step is cut to while memory is critical. Go's
/// `minThrottled`.
const LEAST_ROOM: usize = 64 << 20;

pub struct Here {
    pub side: Arc<Side>,
    pub setting: Kept,
    pub memory: Guard,
    /// Whether this process runs models itself.
    pub standalone: bool,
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
        Some(self.memory.limit()).filter(|&n| n > 0)
    }

    /// A quarter of what computing may take, three quarters of the limit,
    /// while memory is critical, so a run goes on in smaller pieces rather
    /// than being stopped. Go's `ComputeBudgetAt`.
    fn room(&self) -> Option<usize> {
        if self.memory.level() != memguard::Level::Critical {
            return None;
        }
        let usual = usize::try_from(self.memory.limit() / 4 * 3).ok()?;
        (usual > 0).then(|| usual.min(LEAST_ROOM.max(usual / 4)))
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
