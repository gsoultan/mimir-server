// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Time-based one-time passwords (RFC 6238) as authenticator apps make
//! them, and recovery codes: internal/auth/totp.go. SHA-1, six digits, a
//! new code every 30 seconds, one step either side forgiven.

use hmac::{Hmac, Mac};
use sha1::Sha1;

use crate::auth::hash_token;

const STEP: i64 = 30;
const DIGITS: usize = 6;
const SKEW: i64 = 1;

/// How many recovery codes a person gets.
pub const RECOVERY_CODES: usize = 8;

const B32: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";

fn base32(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(5) * 8);
    let (mut acc, mut bits) = (0u32, 0u32);
    for &b in bytes {
        acc = (acc << 8) | u32::from(b);
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            out.push(char::from(B32[((acc >> bits) & 31) as usize]));
        }
    }
    if bits > 0 {
        out.push(char::from(B32[((acc << (5 - bits)) & 31) as usize]));
    }
    out
}

/// Go's `base32.StdEncoding.WithPadding(NoPadding)`: strict, upper case.
fn unbase32(s: &str) -> Option<Vec<u8>> {
    // Go refuses trailing bits a whole symbol could not carry.
    if matches!(s.len() % 8, 1 | 3 | 6) {
        return None;
    }
    let mut out = Vec::with_capacity(s.len() * 5 / 8);
    let (mut acc, mut bits) = (0u32, 0u32);
    for c in s.bytes() {
        let v = B32.iter().position(|&x| x == c)? as u32;
        acc = (acc << 5) | v;
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            out.push(((acc >> bits) & 0xff) as u8);
        }
    }
    Some(out)
}

/// A random 160-bit secret in base32, as apps expect.
pub fn new_secret() -> Option<String> {
    let mut b = [0u8; 20];
    getrandom::fill(&mut b).ok()?;
    Some(base32(&b))
}

/// What a QR code holds so an app can add the account, byte for byte as
/// Go writes it.
pub fn otpauth_url(secret: &str, issuer: &str, account: &str) -> String {
    // url.Values.Encode sorts by key.
    let q = [
        ("algorithm", "SHA1"),
        ("digits", "6"),
        ("issuer", issuer),
        ("period", "30"),
        ("secret", secret),
    ]
    .iter()
    .map(|(k, v)| format!("{k}={}", query_escape(v)))
    .collect::<Vec<_>>()
    .join("&");
    format!(
        "otpauth://totp/{}?{q}",
        path_escape(&format!("{issuer}:{account}"))
    )
}

fn unreserved(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~')
}

/// Go's `url.QueryEscape`.
fn query_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if unreserved(b) {
            out.push(char::from(b));
        } else if b == b' ' {
            out.push('+');
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Go's `url.PathEscape`: a path segment, where `:` `@` `&` `=` `+` `$`
/// stay as they are.
fn path_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if unreserved(b) || matches!(b, b':' | b'@' | b'&' | b'=' | b'+' | b'$') {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// The code for one step, or `None` for a secret that isn't base32.
pub fn code(secret: &str, step: i64) -> Option<String> {
    let key = unbase32(&secret.replace(' ', "").to_ascii_uppercase())?;
    let mut mac = Hmac::<Sha1>::new_from_slice(&key).ok()?;
    mac.update(&step.to_be_bytes());
    let sum = mac.finalize().into_bytes();
    let off = usize::from(sum.last()? & 0xf);
    let word: [u8; 4] = sum.get(off..off + 4)?.try_into().ok()?;
    let n = u32::from_be_bytes(word) & 0x7fff_ffff;
    Some(format!("{:06}", n % 1_000_000))
}

/// The step a moment in Unix seconds falls in.
pub fn step_of(unix: i64) -> i64 {
    unix.div_euclid(STEP)
}

/// The step `code` matches around `unix`, so the caller can refuse the
/// same code twice; `None` when it matches none.
pub fn check(secret: &str, code_in: &str, unix: i64) -> Option<i64> {
    let c: String = code_in.trim().chars().filter(|&c| c != ' ').collect();
    if c.len() != DIGITS {
        return None;
    }
    let cur = step_of(unix);
    (-SKEW..=SKEW).map(|d| cur + d).find(|&s| {
        code(secret, s).is_some_and(|want| {
            want.bytes()
                .zip(c.bytes())
                .fold(0u8, |acc, (a, b)| acc | (a ^ b))
                == 0
        })
    })
}

/// New recovery codes like "k7f3-2m9q-x4hp" and the hashes to store.
/// Letters that look alike are left out.
pub fn new_recovery_codes() -> Option<(Vec<String>, Vec<String>)> {
    const ALPHABET: &[u8] = b"abcdefghjkmnpqrstuvwxyz23456789";
    let mut codes = Vec::with_capacity(RECOVERY_CODES);
    let mut hashes = Vec::with_capacity(RECOVERY_CODES);
    for _ in 0..RECOVERY_CODES {
        let mut b = [0u8; 12];
        getrandom::fill(&mut b).ok()?;
        let mut s = String::with_capacity(14);
        for (i, x) in b.iter().enumerate() {
            if i > 0 && i % 4 == 0 {
                s.push('-');
            }
            s.push(char::from(*ALPHABET.get(usize::from(*x) % ALPHABET.len())?));
        }
        hashes.push(hash_token(&normalize_recovery_code(&s)));
        codes.push(s);
    }
    Some((codes, hashes))
}

/// What a person typed made comparable to what was stored: lower case,
/// no spaces or dashes.
pub fn normalize_recovery_code(code: &str) -> String {
    code.trim()
        .to_lowercase()
        .chars()
        .filter(|&c| c != '-' && c != ' ')
        .collect()
}

/// Tells a recovery code from an authenticator code.
pub fn looks_like_recovery_code(code: &str) -> bool {
    normalize_recovery_code(code).len() == 12
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn rfc_6238_vectors() {
        // RFC 6238's SHA-1 seed, "12345678901234567890", in base32.
        let secret = base32(b"12345678901234567890");
        assert_eq!(secret, "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ");
        assert_eq!(code(&secret, step_of(59)).unwrap(), "287082");
        assert_eq!(code(&secret, step_of(1_111_111_109)).unwrap(), "081804");
        assert_eq!(code(&secret, step_of(2_000_000_000)).unwrap(), "279037");
        assert_eq!(check(&secret, "287 082", 59 + 30), Some(1));
        assert_eq!(check(&secret, "287082", 59 + 90), None);
        assert_eq!(check(&secret, "28708", 59), None);
        assert!(code("not base32!", 1).is_none());
    }

    #[test]
    fn base32_round_trips() {
        for n in 0..25 {
            let b: Vec<u8> = (0..n).map(|i| (i * 37) as u8).collect();
            assert_eq!(unbase32(&base32(&b)).unwrap(), b);
        }
        assert_eq!(new_secret().unwrap().len(), 32);
    }

    #[test]
    fn urls_as_go_writes_them() {
        assert_eq!(
            otpauth_url("ABC", "mimir", "ann+x@example.com"),
            "otpauth://totp/mimir:ann+x@example.com?algorithm=SHA1&digits=6&issuer=mimir&period=30&secret=ABC"
        );
        assert_eq!(path_escape("a b/c"), "a%20b%2Fc");
        assert_eq!(query_escape("a b/c"), "a+b%2Fc");
    }

    #[test]
    fn recovery_codes() {
        let (codes, hashes) = new_recovery_codes().unwrap();
        assert_eq!(codes.len(), 8);
        assert_eq!(codes[0].len(), 14);
        assert!(looks_like_recovery_code(&codes[0].to_uppercase()));
        assert_eq!(hashes[0], hash_token(&normalize_recovery_code(&codes[0])));
        assert!(!looks_like_recovery_code("123456"));
    }
}
