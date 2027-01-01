// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Whether a worker has anything to do. A machine rented by the minute ends
//! once it hasn't for a while, and not before: a run still on its way to it
//! over a slow line, or what it made on its way back, is work as well.

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use kinetio::time::sleep;

/// What a worker does. Clones share it, on any thread.
#[derive(Debug, Clone)]
pub(super) struct Activity(Arc<Doing>);

#[derive(Debug)]
struct Doing {
    /// The tasks that haven't ended, and what they said that hasn't left.
    busy: AtomicUsize,
    began: Instant,
    /// When something last happened, in milliseconds since it began.
    last: AtomicU64,
}

impl Default for Activity {
    fn default() -> Activity {
        Activity(Arc::new(Doing {
            busy: AtomicUsize::new(0),
            began: Instant::now(),
            last: AtomicU64::new(0),
        }))
    }
}

/// Something to do, until it is dropped.
#[derive(Debug)]
pub(super) struct Busy(Activity);

impl Drop for Busy {
    fn drop(&mut self) {
        // In this order, so that who sees nothing to do sees since when.
        self.0.touch();
        self.0 .0.busy.fetch_sub(1, Ordering::Release);
    }
}

impl Activity {
    fn now(&self) -> u64 {
        u64::try_from(self.0.began.elapsed().as_millis()).unwrap_or(u64::MAX)
    }

    /// Notes that something happened: a piece of a message came or left.
    pub fn touch(&self) {
        self.0.last.fetch_max(self.now(), Ordering::Relaxed);
    }

    /// Notes that there is something to do.
    pub fn busy(&self) -> Busy {
        self.0.busy.fetch_add(1, Ordering::Relaxed);
        Busy(self.clone())
    }

    /// For how long there has been nothing to do.
    fn idle(&self) -> Duration {
        if self.0.busy.load(Ordering::Acquire) > 0 {
            return Duration::ZERO;
        }
        let last = self.0.last.load(Ordering::Relaxed);
        Duration::from_millis(self.now().saturating_sub(last))
    }

    /// Ends once there has been nothing to do for `limit`; never without
    /// one.
    pub async fn ends(&self, limit: Option<Duration>) {
        let Some(limit) = limit else {
            return std::future::pending().await;
        };
        let look = (limit / 4).clamp(Duration::from_millis(1), Duration::from_secs(15));
        while self.idle() < limit {
            sleep(look).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_worker_is_idle_from_when_it_last_did_something() {
        let activity = Activity::default();
        let moment = Duration::from_millis(20);
        std::thread::sleep(moment);
        assert!(activity.idle() >= moment);
        let (one, two) = (activity.busy(), activity.busy());
        std::thread::sleep(moment);
        assert_eq!(activity.idle(), Duration::ZERO);
        drop(one);
        assert_eq!(activity.idle(), Duration::ZERO);
        // The time it was busy doesn't count.
        let long = activity.0.began.elapsed();
        drop(two);
        assert!(activity.idle() < long);
        std::thread::sleep(moment);
        assert!(activity.idle() >= moment);
        let long = activity.0.began.elapsed();
        activity.touch();
        assert!(activity.idle() < long);
    }
}
