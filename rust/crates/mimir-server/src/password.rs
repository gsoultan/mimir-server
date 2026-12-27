// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Passwords and tokens, as internal/auth/password.go makes them: argon2id
//! hashes in the PHC form Go writes, and random secrets whose SHA-256 the
//! store keeps.

use std::sync::{Condvar, Mutex, PoisonError};

use argon2::{Algorithm, Argon2, Params, Version};
use base64::engine::general_purpose::{STANDARD_NO_PAD, URL_SAFE_NO_PAD};
use base64::Engine;

use crate::auth::hash_token;

// Argon2id parameters, per the OWASP 2024 recommendation, as in Go.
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
    Failed,
}

/// How many hashes run at once: one per CPU, as in Go. Each takes 19 MiB
/// and a whole CPU, so more at once would only add memory.
struct Slots {
    free: Mutex<usize>,
    freed: Condvar,
}

static SLOTS: Slots = Slots {
    free: Mutex::new(0),
    freed: Condvar::new(),
};
static SLOTS_INIT: std::sync::Once = std::sync::Once::new();

fn with_slot<T>(f: impl FnOnce() -> T) -> T {
    SLOTS_INIT.call_once(|| {
        let n = std::thread::available_parallelism().map_or(1, |n| n.get());
        *SLOTS.free.lock().unwrap_or_else(PoisonError::into_inner) = n;
    });
    {
        let mut free = SLOTS.free.lock().unwrap_or_else(PoisonError::into_inner);
        while *free == 0 {
            free = SLOTS
                .freed
                .wait(free)
                .unwrap_or_else(PoisonError::into_inner);
        }
        *free -= 1;
    }
    let out = f();
    *SLOTS.free.lock().unwrap_or_else(PoisonError::into_inner) += 1;
    SLOTS.freed.notify_one();
    out
}

fn id_key(password: &[u8], salt: &[u8], m: u32, t: u32, p: u32, len: usize) -> Option<Vec<u8>> {
    let params = Params::new(m, t, p, Some(len)).ok()?;
    let mut out = vec![0u8; len];
    with_slot(|| {
        Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
            .hash_password_into(password, salt, &mut out)
            .ok()
    })?;
    Some(out)
}

/// An argon2id hash of `password`, encoded as Go encodes it. It runs on
/// kinetio's blocking pool, so the core keeps serving while it works.
pub async fn hash(password: String) -> Result<String, PasswordError> {
    if password.len() < MIN_PASSWORD {
        return Err(PasswordError::TooShort);
    }
    if password.len() > MAX_PASSWORD {
        return Err(PasswordError::TooLong);
    }
    let mut salt = [0u8; SALT_LEN];
    getrandom::fill(&mut salt).map_err(|_| PasswordError::Failed)?;
    let key = kinetio::spawn_blocking(move || {
        id_key(password.as_bytes(), &salt, MEMORY, TIME, THREADS, KEY_LEN)
    })
    .await
    .ok_or(PasswordError::Failed)?;
    Ok(format!(
        "$argon2id$v=19$m={MEMORY},t={TIME},p={THREADS}${}${}",
        STANDARD_NO_PAD.encode(salt),
        STANDARD_NO_PAD.encode(key)
    ))
}

/// Whether `password` matches `encoded`, on the blocking pool.
pub async fn check(encoded: String, password: String) -> bool {
    if password.len() > MAX_PASSWORD {
        return false; // never stored, so never matches; and not worth hashing
    }
    kinetio::spawn_blocking(move || check_now(&encoded, &password)).await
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
    use super::*;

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
