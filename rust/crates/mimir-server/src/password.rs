// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Passwords and tokens: argon2id hashes in the PHC form Go writes, and random
//! secrets whose SHA-256 the store keeps.
//!
//! What bounds the work: one hash at a time for each CPU, and a line of
//! [`WAITING`] for each of those ([`turn`]).

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::LazyLock;

use argon2::{Algorithm, Argon2, Params, Version};
use base64::engine::general_purpose::{STANDARD_NO_PAD, URL_SAFE_NO_PAD};
use base64::Engine;
use mimir_os::cpus;

use crate::auth::hash_token;
use crate::predict::places::{Place, Places};

// Argon2id parameters, per the OWASP 2024 recommendation.
const TIME: u32 = 2;
const MEMORY: u32 = 19 * 1024; // KiB
const THREADS: u32 = 1;
const KEY_LEN: usize = 32;
const SALT_LEN: usize = 16;

/// The shortest password accepted.
pub const MIN_PASSWORD: usize = 10;
/// The longest, so a request can't make the server hash megabytes.
pub const MAX_PASSWORD: usize = 1024;

/// What starts every API key.
pub const KEY_PREFIX: &str = "mimir_";

/// A hash to check against when there is no account, so a missing one
/// takes as long as a wrong password.
pub const DUMMY_HASH: &str =
    "$argon2id$v=19$m=19456,t=2,p=1$AAAAAAAAAAAAAAAAAAAAAA$AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";

/// Why a password can't be hashed.
#[derive(Debug, PartialEq, Eq)]
pub enum PasswordError {
    TooShort,
    TooLong,
    /// Too many wait for a CPU already.
    Busy,
    Failed,
}

/// How many wait for each CPU before the next is turned away. It works
/// through them in about five seconds; a longer line would only have more
/// people wait for an answer they have given up on.
const WAITING: usize = 100;

/// Those who want a CPU for a while. Waiting for one takes no thread, so a
/// burst of sign-ins leaves the helper threads to the rest of the server.
struct Line {
    /// One for each CPU: a hash takes a whole CPU and 19 MiB, so more at once
    /// would only add memory.
    places: Places,
    waiting: AtomicUsize,
    most: usize,
}

impl Line {
    fn new(places: usize, most: usize) -> Line {
        Line {
            places: Places::new(places),
            waiting: AtomicUsize::new(0),
            most,
        }
    }

    /// The next place, first come first; `None` when the line is full.
    async fn place(&self) -> Option<Place> {
        let _waiting = Waiting::join(self)?;
        Some(self.places.take().await)
    }
}

/// One of those in line, until it has a place or gives up.
struct Waiting<'a>(&'a AtomicUsize);

impl Waiting<'_> {
    fn join(line: &Line) -> Option<Waiting<'_>> {
        let more = |n| (n < line.most).then_some(n + 1);
        let joined = line
            .waiting
            .try_update(Ordering::AcqRel, Ordering::Acquire, more);
        joined.ok().map(|_| Waiting(&line.waiting))
    }
}

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

/// A turn to hash one password.
pub struct Turn(Place);

/// Waits for a turn to hash a password.
///
/// # Errors
/// [`PasswordError::Busy`] when too many wait already.
pub async fn turn() -> Result<Turn, PasswordError> {
    static LINE: LazyLock<Line> = LazyLock::new(|| {
        let cpus = cpus::count();
        Line::new(cpus, cpus.saturating_mul(WAITING))
    });
    LINE.place().await.map(Turn).ok_or(PasswordError::Busy)
}

impl Turn {
    /// Does `work` on a thread that may block. The turn is given on when that
    /// is done, also when nobody waits for it any more.
    async fn take<T: Send + 'static>(self, work: impl FnOnce() -> T + Send + 'static) -> T {
        let Turn(place) = self;
        let working = cpus::aside(move || {
            let done = work();
            drop(place);
            done
        });
        working.await
    }

    /// Whether `password` matches `encoded`.
    pub async fn check(self, encoded: String, password: String) -> bool {
        if password.len() > MAX_PASSWORD {
            return false; // never stored, so never matches; and not worth hashing
        }
        self.take(move || check_now(&encoded, &password)).await
    }
}

fn id_key(password: &[u8], salt: &[u8], m: u32, t: u32, p: u32, len: usize) -> Option<Vec<u8>> {
    let params = Params::new(m, t, p, Some(len)).ok()?;
    let mut out = vec![0u8; len];
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
        .hash_password_into(password, salt, &mut out)
        .ok()?;
    Some(out)
}

/// An argon2id hash of `password`, encoded as Go encodes it, made when its
/// [`turn`] comes.
pub async fn hash(password: String) -> Result<String, PasswordError> {
    if password.len() < MIN_PASSWORD {
        return Err(PasswordError::TooShort);
    }
    if password.len() > MAX_PASSWORD {
        return Err(PasswordError::TooLong);
    }
    let mut salt = [0u8; SALT_LEN];
    getrandom::fill(&mut salt).map_err(|_| PasswordError::Failed)?;
    let key = turn()
        .await?
        .take(move || id_key(password.as_bytes(), &salt, MEMORY, TIME, THREADS, KEY_LEN))
        .await
        .ok_or(PasswordError::Failed)?;
    Ok(format!(
        "$argon2id$v=19$m={MEMORY},t={TIME},p={THREADS}${}${}",
        STANDARD_NO_PAD.encode(salt),
        STANDARD_NO_PAD.encode(key)
    ))
}

fn check_now(encoded: &str, password: &str) -> bool {
    let parts: Vec<&str> = encoded.split('$').collect();
    let [_, "argon2id", _, params, salt, want] = parts.as_slice() else {
        return false;
    };
    let Some((m, t, p)) = parse_params(params) else {
        return false;
    };
    let (Ok(salt), Ok(want)) = (STANDARD_NO_PAD.decode(salt), STANDARD_NO_PAD.decode(want)) else {
        return false;
    };
    let Some(got) = id_key(password.as_bytes(), &salt, m, t, p, want.len()) else {
        return false;
    };
    // The same length always; compare every byte so timing says nothing.
    got.len() == want.len() && got.iter().zip(&want).fold(0u8, |acc, (a, b)| acc | (a ^ b)) == 0
}

/// `m=..,t=..,p=..` as Go's Sscanf reads it.
fn parse_params(s: &str) -> Option<(u32, u32, u32)> {
    let mut it = s.split(',');
    let m = it.next()?.strip_prefix("m=")?.parse().ok()?;
    let t = it.next()?.strip_prefix("t=")?.parse().ok()?;
    let p: u8 = it.next()?.strip_prefix("p=")?.parse().ok()?;
    Some((m, t, u32::from(p)))
}

/// A new random secret and the hash the store keeps for it: an API key
/// with `prefix`, a session token without.
pub fn new_token(prefix: &str) -> Option<(String, String)> {
    let mut b = [0u8; 32];
    getrandom::fill(&mut b).ok()?;
    let secret = format!("{prefix}{}", URL_SAFE_NO_PAD.encode(b));
    let hash = hash_token(&secret);
    Some((secret, hash))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::future::{poll_fn, Future};
    use std::pin::{pin, Pin};
    use std::rc::Rc;
    use std::task::Poll;
    use std::time::Duration;

    use kinetio::time::timeout;

    use super::*;

    /// Whether `password` matches `encoded`, once it has its turn.
    async fn check(encoded: String, password: String) -> bool {
        turn().await.unwrap().check(encoded, password).await
    }

    /// Whether `place` is still waited for after another look.
    async fn waits(mut place: Pin<&mut impl Future<Output = Option<Place>>>) -> bool {
        poll_fn(|cx| Poll::Ready(place.as_mut().poll(cx).is_pending())).await
    }

    /// Whether whoever comes to `line` now is turned away at once.
    async fn is_full(line: &Line) -> bool {
        let mut place = pin!(line.place());
        let looked = poll_fn(|cx| Poll::Ready(place.as_mut().poll(cx)));
        matches!(looked.await, Poll::Ready(None))
    }

    #[test]
    fn a_full_line_turns_callers_away() {
        kinetio::block_on(async {
            let line = Line::new(1, 2);
            let first = line.place().await.unwrap();
            let mut second = Box::pin(line.place());
            let mut third = Box::pin(line.place());
            assert!(waits(second.as_mut()).await && waits(third.as_mut()).await);
            assert!(is_full(&line).await);
            // One that gives up leaves its place in the line to another.
            drop(third);
            let mut fourth = Box::pin(line.place());
            assert!(waits(fourth.as_mut()).await);
            assert!(is_full(&line).await);
            drop(first);
            assert!(waits(fourth.as_mut()).await, "it isn't its turn yet");
            drop(second.await.unwrap());
            drop(fourth.await.unwrap());
            assert_eq!(line.waiting.load(Ordering::Acquire), 0);
        });
    }

    #[test]
    fn those_in_line_keep_no_thread() {
        // More than there are helper threads.
        const MANY: usize = 600;
        kinetio::block_on(async {
            let line = Rc::new(Line::new(1, MANY));
            let first = line.place().await.unwrap();
            let mut waiting = Vec::new();
            for _ in 0..MANY {
                let line = Rc::clone(&line);
                waiting.push(kinetio::spawn(async move { line.place().await.is_some() }));
            }
            while line.waiting.load(Ordering::Acquire) < MANY {
                kinetio::yield_now().await;
            }
            // Other work gets a thread as if nobody waited.
            let other = timeout(Duration::from_secs(5), cpus::aside(|| 7)).await;
            assert_eq!(other.unwrap(), 7);
            drop(first);
            for one in waiting {
                assert!(one.await.unwrap());
            }
        });
    }

    #[test]
    fn hashes_check_and_refuse() {
        kinetio::block_on(async {
            let h = hash("correct horse battery".into()).await.unwrap();
            assert!(h.starts_with("$argon2id$v=19$m=19456,t=2,p=1$"));
            assert!(check(h.clone(), "correct horse battery".into()).await);
            assert!(!check(h, "wrong horse battery".into()).await);
            assert_eq!(hash("short".into()).await, Err(PasswordError::TooShort));
            assert_eq!(hash("x".repeat(1025)).await, Err(PasswordError::TooLong));
            assert!(!check(DUMMY_HASH.into(), "anything at all".into()).await);
            assert!(!check("garbage".into(), "anything at all".into()).await);
        });
    }

    #[test]
    fn checks_what_go_hashed() {
        // internal/auth.HashPassword("correct horse battery")
        let go = "$argon2id$v=19$m=19456,t=2,p=1$FSFOv+QjgvNnEX/liB0h2Q$wL0HRFplx9Tff1EeBf1wDZKcvDt/cC1E2pRJ6S0uV7I";
        kinetio::block_on(async {
            assert!(check(go.into(), "correct horse battery".into()).await);
            assert!(!check(go.into(), "correct horse batterx".into()).await);
        });
    }

    #[test]
    fn tokens() {
        let (s, h) = new_token(KEY_PREFIX).unwrap();
        assert!(s.starts_with("mimir_"));
        assert_eq!(s.len(), 6 + 43);
        assert_eq!(h, hash_token(&s));
    }
}
