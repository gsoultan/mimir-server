// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! How much of this server's memory what it sends to workers may take.

use mimir_cluster::{Memory, Need, Spare};

use crate::memguard::{share_of, Guard, Level, CRITICAL_AT, HIGH_AT};

/// The server's memory budget. A run or a model on its way to a worker stops
/// short of the high level, from which on nothing new is taught here either.
/// What someone waits for may go on up to the critical one.
pub(super) struct Budget(pub(super) Guard);

impl Memory for Budget {
    fn spare(&self, need: Need) -> Spare {
        let (share, short) = match need {
            Need::Later => (HIGH_AT, Level::High),
            Need::Now => (CRITICAL_AT, Level::Critical),
        };
        // The level counts besides the bytes: once memory was short, it has
        // to ease a little further before anything is let in again.
        let level = self.0.measure();
        let most = share_of(self.0.limit(), share);
        let free = match level < short {
            true => most.saturating_sub(self.0.used()),
            false => 0,
        };
        let bytes = |n: i64| u64::try_from(n).unwrap_or(0);
        Spare {
            free: bytes(free),
            most: bytes(most),
        }
    }

    /// What the server only keeps for later, such as the caches of chats
    /// that have ended, stays below the high level for ever otherwise.
    fn ease(&self, need: Need, bytes: u64) {
        let missing = bytes.saturating_sub(self.spare(need).free);
        if missing > 0 {
            self.0.lacks(missing);
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::sync::atomic::{AtomicI64, Ordering};
    use std::sync::{Arc, Mutex};

    use super::*;

    #[test]
    fn what_is_missing_is_asked_for() {
        let guard = Guard::reading(1000, || 700);
        let asked = Arc::new(Mutex::new(Vec::new()));
        let heard = asked.clone();
        guard.on_lack(move |bytes| heard.lock().unwrap().push(bytes));
        let budget = Budget(guard);
        budget.ease(Need::Later, 100);
        budget.ease(Need::Later, 130);
        budget.ease(Need::Now, 220);
        budget.ease(Need::Now, 230);
        assert_eq!(*asked.lock().unwrap(), [30, 10]);
    }

    #[test]
    fn what_is_sent_keeps_within_the_budget() {
        let used = Arc::new(AtomicI64::new(300));
        let read = used.clone();
        let budget = Budget(Guard::reading(1000, move || read.load(Ordering::Relaxed)));
        let spare = |used_now: i64, need| {
            used.store(used_now, Ordering::Relaxed);
            let Spare { free, most } = budget.spare(need);
            (free, most)
        };
        // It is measured each time it is asked for.
        assert_eq!(spare(300, Need::Later), (500, 800));
        assert_eq!(spare(700, Need::Later), (100, 800));
        assert_eq!(spare(700, Need::Now), (220, 920));
        // From the high level on, only what someone waits for goes out.
        assert_eq!(spare(850, Need::Later), (0, 800));
        assert_eq!(spare(850, Need::Now), (70, 920));
        assert_eq!(spare(950, Need::Now), (0, 920));
        assert_eq!(spare(2000, Need::Now), (0, 920));
        // A level is left a little under where it began.
        assert_eq!(spare(790, Need::Later), (0, 800));
        assert_eq!(spare(700, Need::Later), (100, 800));
    }
}
