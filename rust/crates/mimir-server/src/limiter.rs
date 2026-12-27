// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What slows down password and code guessing: internal/auth/limiter.go.
//! One of each serves every core, so a guesser gets no more tries by
//! landing on another one.

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

/// Past this many keys, a failure first drops the ones that have expired,
/// so a flood can't grow the map without bound.
const BOUND: usize = 10_000;

/// A budget of failures per window for each key (an account or an
/// address). Once spent, tries are refused until the window passes.
/// Success clears the key.
pub struct Limiter {
    max: u32,
    window: Duration,
    hits: Mutex<HashMap<String, (u32, Instant)>>,
}

impl Limiter {
    /// `max` failures per `window` for each key.
    pub fn new(max: u32, window: Duration) -> Limiter {
        Limiter {
            max,
            window,
            hits: Mutex::new(HashMap::new()),
        }
    }

    /// How long the keys are locked out; zero when they may try.
    pub fn wait(&self, keys: &[&str], now: Instant) -> Duration {
        let mut hits = self.hits.lock().unwrap_or_else(PoisonError::into_inner);
        let mut wait = Duration::ZERO;
        for k in keys {
            let Some(&(n, reset)) = hits.get(*k) else {
                continue;
            };
            if now >= reset {
                hits.remove(*k);
                continue;
            }
            if n >= self.max {
                wait = wait.max(reset - now);
            }
        }
        wait
    }

    /// Record a failure for each key.
    pub fn fail(&self, keys: &[&str], now: Instant) {
        let mut hits = self.hits.lock().unwrap_or_else(PoisonError::into_inner);
        if hits.len() > BOUND {
            hits.retain(|_, (_, reset)| now < *reset);
        }
        for k in keys {
            let e = hits
                .entry((*k).to_owned())
                .or_insert((0, now + self.window));
            if now >= e.1 {
                *e = (0, now + self.window);
            }
            e.0 += 1;
        }
    }

    /// Forget the keys' failures, after a success.
    pub fn clear(&self, keys: &[&str]) {
        let mut hits = self.hits.lock().unwrap_or_else(PoisonError::into_inner);
        for k in keys {
            hits.remove(*k);
        }
    }
}

struct Streak {
    n: u32,
    until: Instant,
    last: Instant,
}

/// Slows guessing without locking anyone out. A few free failures, then
/// each failure doubles how long the key must wait, up to a cap. Keyed on
/// an account and an address together, it keeps one address's guesses
/// slow while the owner, elsewhere, signs in as usual. A key is forgotten
/// after a success or a quiet day.
pub struct Backoff {
    free: u32,
    base: Duration,
    cap: Duration,
    forget: Duration,
    keys: Mutex<HashMap<String, Streak>>,
}

impl Backoff {
    /// `free` failures per key, then `base`, twice `base` and so on, never
    /// more than `cap`.
    pub fn new(free: u32, base: Duration, cap: Duration) -> Backoff {
        Backoff {
            free,
            base,
            cap,
            forget: Duration::from_secs(24 * 3600),
            keys: Mutex::new(HashMap::new()),
        }
    }

    /// How long `key` must wait before its next try.
    pub fn wait(&self, key: &str, now: Instant) -> Duration {
        let mut keys = self.keys.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(s) = keys.get(key) else {
            return Duration::ZERO;
        };
        if now.saturating_duration_since(s.last) >= self.forget {
            keys.remove(key);
            return Duration::ZERO;
        }
        s.until.saturating_duration_since(now)
    }

    /// Record a failed try for `key`.
    pub fn fail(&self, key: &str, now: Instant) {
        let mut keys = self.keys.lock().unwrap_or_else(PoisonError::into_inner);
        if keys.len() > BOUND {
            let (forget, free, cap) = (self.forget, self.free, self.cap);
            keys.retain(|_, s| {
                let quiet = now.saturating_duration_since(s.last);
                !(quiet >= forget || (s.n <= free && quiet >= cap))
            });
        }
        let s = keys.entry(key.to_owned()).or_insert(Streak {
            n: 0,
            until: now,
            last: now,
        });
        if now.saturating_duration_since(s.last) >= self.forget {
            *s = Streak {
                n: 0,
                until: now,
                last: now,
            };
        }
        s.n += 1;
        s.last = now;
        if let Some(over) = s.n.checked_sub(self.free).filter(|&o| o > 0) {
            let wait = self
                .base
                .checked_mul(1u32.checked_shl(over - 1).unwrap_or(u32::MAX))
                .map_or(self.cap, |w| w.min(self.cap));
            s.until = now + wait;
        }
    }

    /// Forget `key`, after a success.
    pub fn clear(&self, key: &str) {
        self.keys
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(key);
    }
}

/// The Go server's: 10 failures per 15 minutes for an account or address.
pub fn sign_in_limiter() -> &'static Limiter {
    static L: std::sync::OnceLock<Limiter> = std::sync::OnceLock::new();
    L.get_or_init(|| Limiter::new(10, Duration::from_secs(15 * 60)))
}

/// The Go server's: 5 free failures, then from a second up to 15 minutes.
pub fn sign_in_backoff() -> &'static Backoff {
    static B: std::sync::OnceLock<Backoff> = std::sync::OnceLock::new();
    B.get_or_init(|| Backoff::new(5, Duration::from_secs(1), Duration::from_secs(15 * 60)))
}

/// The Go server's message while a limiter holds the caller back.
pub fn too_many(wait: Duration) -> String {
    if wait < Duration::from_secs(60) {
        format!(
            "Too many attempts. Try again in {} seconds.",
            wait.as_secs() + 1
        )
    } else {
        format!(
            "Too many attempts. Try again in {} minutes.",
            wait.as_secs() / 60 + 1
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn budget_then_lockout() {
        let l = Limiter::new(3, Duration::from_secs(60));
        let t = Instant::now();
        for _ in 0..3 {
            assert_eq!(l.wait(&["a"], t), Duration::ZERO);
            l.fail(&["a", "b"], t);
        }
        assert_eq!(
            l.wait(&["a"], t + Duration::from_secs(10)),
            Duration::from_secs(50)
        );
        assert_eq!(l.wait(&["a"], t + Duration::from_secs(60)), Duration::ZERO);
        l.clear(&["b"]);
        assert_eq!(l.wait(&["b"], t), Duration::ZERO);
    }

    #[test]
    fn backoff_doubles_to_its_cap() {
        let b = Backoff::new(2, Duration::from_secs(1), Duration::from_secs(5));
        let t = Instant::now();
        b.fail("k", t);
        b.fail("k", t);
        assert_eq!(b.wait("k", t), Duration::ZERO);
        let waits: Vec<u64> = (0..4)
            .map(|_| {
                b.fail("k", t);
                b.wait("k", t).as_secs()
            })
            .collect();
        assert_eq!(waits, [1, 2, 4, 5]);
        b.clear("k");
        assert_eq!(b.wait("k", t), Duration::ZERO);
    }

    #[test]
    fn messages() {
        assert_eq!(
            too_many(Duration::from_millis(1500)),
            "Too many attempts. Try again in 2 seconds."
        );
        assert_eq!(
            too_many(Duration::from_secs(14 * 60 + 3)),
            "Too many attempts. Try again in 15 minutes."
        );
    }
}
