// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Tries at a password or a code. A wrong one counts only once it has been
//! looked at, which takes a while, and many may be sent at once. So each is
//! held to the limits a last time before its outcome is told: however many
//! come together, no more are told apart than if they came one after the
//! other. A right one never counts, so a whole office can sign in at once.

use std::sync::{Mutex, PoisonError};
use std::time::Instant;

use kakarot::{Error, Result};

use crate::auth;
use crate::limiter::{sign_in_backoff, sign_in_limiter, too_many, Backoff, Limiter};
use crate::password;

/// Those a try counts against when it is wrong.
pub(super) struct Tries<'a> {
    /// The accounts and addresses that may be wrong only so often.
    keys: &'a [&'a str],
    /// What must wait longer after each wrong try in a row, if anything.
    streak: Option<&'a str>,
    limiter: &'a Limiter,
    backoff: &'a Backoff,
}

impl<'a> Tries<'a> {
    pub fn of(keys: &'a [&'a str], streak: Option<&'a str>) -> Tries<'a> {
        Tries {
            keys,
            streak,
            limiter: sign_in_limiter(),
            backoff: sign_in_backoff(),
        }
    }

    /// An error while they must wait before the next try.
    pub fn allowed(&self) -> Result<()> {
        let now = Instant::now();
        let streak = self.streak.map(|key| self.backoff.wait(key, now));
        let wait = self.limiter.wait(self.keys, now);
        let wait = wait.max(streak.unwrap_or_default());
        if wait.is_zero() {
            Ok(())
        } else {
            Err(Error::new(auth::rate_limited(), too_many(wait)))
        }
    }

    /// The outcome of a try, counted when it is wrong. An error instead when
    /// they must wait by now, as others were wrong meanwhile.
    pub fn told(&self, right: bool) -> Result<bool> {
        // Counted one by one: a budget's last try goes to one of them.
        static ONE: Mutex<()> = Mutex::new(());
        let _one = ONE.lock().unwrap_or_else(PoisonError::into_inner);
        self.allowed()?;
        if !right {
            let now = Instant::now();
            self.limiter.fail(self.keys, now);
            if let Some(key) = self.streak {
                self.backoff.fail(key, now);
            }
        }
        Ok(right)
    }

    /// Whether `password` is the one kept as `hash`, counted as [`told`]
    /// says.
    ///
    /// [`told`]: Tries::told
    pub async fn password(&self, hash: String, password: String) -> Result<bool> {
        let turn = password::turn().await.map_err(|_| too_busy())?;
        // Others may have been wrong while this one was in line, and it need
        // not be looked at then.
        self.allowed()?;
        self.told(turn.check(hash, password).await)
    }
}

/// What someone is told while too many passwords wait to be hashed.
pub(super) fn too_busy() -> Error {
    Error::new(
        auth::rate_limited(),
        "Too many people are signing in right now. Try again in a few seconds.",
    )
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::sync::Barrier;
    use std::time::Duration;

    use super::*;

    const LONG: Duration = Duration::from_secs(600);

    /// Limits of a test's own: `most` wrong ones in all, and `free` in a
    /// row before the next must wait.
    fn limits(most: u32, free: u32) -> (Limiter, Backoff) {
        (Limiter::new(most, LONG), Backoff::new(free, LONG, LONG))
    }

    fn tries<'a>((limiter, backoff): &'a (Limiter, Backoff)) -> Tries<'a> {
        Tries {
            keys: &["ip:192.0.2.1"],
            streak: Some("ann|192.0.2.1"),
            limiter,
            backoff,
        }
    }

    #[test]
    fn no_more_are_told_than_one_after_the_other() {
        for (most, free, told) in [(3, 100, 3), (100, 4, 5)] {
            let limits = limits(most, free);
            let tries = tries(&limits);
            // All of them began while none was wrong yet.
            assert!((0..20).all(|_| tries.allowed().is_ok()));
            let wrong = (0..20).filter(|_| tries.told(false).is_ok_and(|right| !right));
            assert_eq!(wrong.count(), told);
            // And a right one doesn't stand out among those that must wait.
            assert!(tries.told(true).is_err());
            let why = tries.allowed().unwrap_err().message;
            assert!(why.starts_with("Too many attempts. Try again in "), "{why}");
        }
    }

    #[test]
    fn right_ones_never_count() {
        let limits = limits(3, 1);
        let tries = tries(&limits);
        for _ in 0..20 {
            assert!(tries.told(true).unwrap());
        }
        assert!(!tries.told(false).unwrap());
        tries.allowed().unwrap();
    }

    #[test]
    fn the_last_try_goes_to_one_of_many_threads() {
        const THREADS: usize = 8;
        for _ in 0..50 {
            let limits = limits(3, 100);
            let start = Barrier::new(THREADS);
            let told = std::thread::scope(|s| {
                let one = || {
                    start.wait();
                    tries(&limits).told(false).is_ok()
                };
                let all: Vec<_> = (0..THREADS).map(|_| s.spawn(one)).collect();
                let told = all.into_iter().map(|thread| thread.join().unwrap());
                told.filter(|told| *told).count()
            });
            assert_eq!(told, 3);
        }
    }
}
