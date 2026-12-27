// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Secrets sealed at rest, as internal/secret seals them: AES-256-GCM,
//! bound to the table, column and row they are stored in, written as
//! `enc:v1:` and the base64 of a random nonce and the ciphertext. A value
//! without the prefix is plaintext from before sealing and reads as it is.
//!
//! The key is the Go server's: `$MIMIR_SECRET_KEY`, then the key file it
//! names, then `secret.key` in its data folder. This server reads that key
//! but never makes one: the Go server writes it on its first start.

use std::path::Path;

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD, URL_SAFE, URL_SAFE_NO_PAD};
use base64::Engine;

/// What starts a sealed value.
pub const PREFIX: &str = "enc:v1:";

/// The key's length: AES-256.
pub const KEY_SIZE: usize = 32;

/// The variable that may hold the key, as base64 or hex.
pub const ENV: &str = "MIMIR_SECRET_KEY";

/// The variable that may name the key file.
pub const FILE_ENV: &str = "MIMIR_SECRET_KEY_FILE";

/// The key file's name in the data folder.
pub const DEFAULT_FILE: &str = "secret.key";

const NONCE: usize = 12;
const TAG: usize = 16;

/// Seals and opens values with one key.
#[derive(Clone)]
pub struct SecretBox {
    aead: Aes256Gcm,
}

impl std::fmt::Debug for SecretBox {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SecretBox")
    }
}

/// Why a value would not seal or open.
#[derive(Debug, PartialEq, Eq)]
pub enum SecretError {
    /// The value was sealed with another key, or changed since.
    WrongKey,
    /// Not a value this scheme writes.
    Malformed,
    /// The system gave no randomness.
    Random,
}

impl std::fmt::Display for SecretError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            SecretError::WrongKey => "secret: the value does not open with this key (was the secret key changed or lost?)",
            SecretError::Malformed => "secret: malformed sealed value",
            SecretError::Random => "secret: no randomness for a nonce",
        })
    }
}

impl SecretBox {
    /// A box for a 32-byte key.
    pub fn new(key: &[u8; KEY_SIZE]) -> SecretBox {
        SecretBox {
            aead: Aes256Gcm::new(key.into()),
        }
    }

    /// `plain` sealed and bound to `context`. "" stays "": it means none.
    pub fn seal(&self, plain: &str, context: &str) -> Result<String, SecretError> {
        if plain.is_empty() {
            return Ok(String::new());
        }
        let mut nonce = [0u8; NONCE];
        getrandom::fill(&mut nonce).map_err(|_| SecretError::Random)?;
        let sealed = self
            .aead
            .encrypt(
                Nonce::from_slice(&nonce),
                Payload {
                    msg: plain.as_bytes(),
                    aad: context.as_bytes(),
                },
            )
            .map_err(|_| SecretError::Malformed)?;
        let mut raw = Vec::with_capacity(NONCE + sealed.len());
        raw.extend_from_slice(&nonce);
        raw.extend_from_slice(&sealed);
        Ok(format!("{PREFIX}{}", STANDARD_NO_PAD.encode(raw)))
    }

    /// What `seal` sealed with the same context; plaintext as it is.
    pub fn open(&self, v: &str, context: &str) -> Result<String, SecretError> {
        let Some(body) = v.strip_prefix(PREFIX) else {
            return Ok(v.to_owned());
        };
        let raw = STANDARD_NO_PAD
            .decode(body)
            .map_err(|_| SecretError::Malformed)?;
        if raw.len() < NONCE + TAG {
            return Err(SecretError::Malformed);
        }
        let (nonce, sealed) = raw.split_at(NONCE);
        let plain = self
            .aead
            .decrypt(
                Nonce::from_slice(nonce),
                Payload {
                    msg: sealed,
                    aad: context.as_bytes(),
                },
            )
            .map_err(|_| SecretError::WrongKey)?;
        String::from_utf8(plain).map_err(|_| SecretError::Malformed)
    }
}

/// A key written as 64 hex digits or as base64 (standard or URL, padded
/// or not).
pub fn parse_key(s: &str) -> Option<[u8; KEY_SIZE]> {
    let s = s.trim();
    if s.len() == KEY_SIZE * 2 {
        if let Some(k) = unhex(s) {
            return Some(k);
        }
    }
    [STANDARD, STANDARD_NO_PAD, URL_SAFE, URL_SAFE_NO_PAD]
        .iter()
        .find_map(|e| e.decode(s).ok())
        .and_then(|k| k.try_into().ok())
}

fn unhex(s: &str) -> Option<[u8; KEY_SIZE]> {
    let mut out = [0u8; KEY_SIZE];
    for (i, pair) in s.as_bytes().chunks(2).enumerate() {
        let hi = char::from(*pair.first()?).to_digit(16)?;
        let lo = char::from(*pair.get(1)?).to_digit(16)?;
        *out.get_mut(i)? = u8::try_from(hi * 16 + lo).ok()?;
    }
    Some(out)
}

/// The Go server's key: `env` (`$MIMIR_SECRET_KEY`) first, then `file`,
/// then `secret.key` in `data_dir`. `None` when there is none yet: the Go
/// server has not started on that folder.
pub fn load(
    env: Option<&str>,
    file: Option<&str>,
    data_dir: &str,
) -> Result<Option<[u8; KEY_SIZE]>, String> {
    if let Some(v) = env.filter(|v| !v.trim().is_empty()) {
        return parse_key(v).map(Some).ok_or_else(|| {
            format!("${ENV}: a key must be {KEY_SIZE} random bytes written as base64 or hex")
        });
    }
    let (path, explicit) = match file.filter(|f| !f.is_empty()) {
        Some(f) => (Path::new(f).to_path_buf(), true),
        None => (Path::new(data_dir).join(DEFAULT_FILE), false),
    };
    match std::fs::read_to_string(&path) {
        Ok(text) => parse_key(&text).map(Some).ok_or_else(|| {
            format!(
                "{}: a key must be {KEY_SIZE} random bytes written as base64 or hex",
                path.display()
            )
        }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && !explicit => Ok(None),
        Err(e) => Err(format!("secret key file {}: {e}", path.display())),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn seals_and_opens_bound_to_context() {
        let b = SecretBox::new(&[7; KEY_SIZE]);
        let s = b.seal("JBSWY3DPEHPK3PXP", "users.totp:1").unwrap();
        assert!(s.starts_with(PREFIX));
        assert_eq!(b.open(&s, "users.totp:1").unwrap(), "JBSWY3DPEHPK3PXP");
        assert_eq!(b.open(&s, "users.totp:2"), Err(SecretError::WrongKey));
        assert_eq!(b.open("plain", "x").unwrap(), "plain");
        assert_eq!(b.seal("", "x").unwrap(), "");
    }

    #[test]
    fn opens_what_go_sealed() {
        // internal/secret: New(bytes.Repeat([]byte{1}, 32)).Seal(...)
        let b = SecretBox::new(&[1; KEY_SIZE]);
        let go = "enc:v1:TBeXVrFj2CDUeXZrLvwUMUNYccsrRN3X3i7d6RvGRfj8LoRrRMpx+a8ouY4";
        assert_eq!(b.open(go, "users.totp:u1").unwrap(), "JBSWY3DPEHPK3PXP");
    }

    #[test]
    fn keys_in_hex_or_base64() {
        let hex = "00".repeat(31) + "ff";
        assert_eq!(parse_key(&hex).unwrap()[31], 255);
        assert_eq!(parse_key(&STANDARD.encode([9u8; 32])).unwrap(), [9; 32]);
        assert_eq!(
            parse_key(&URL_SAFE_NO_PAD.encode([9u8; 32])).unwrap(),
            [9; 32]
        );
        assert!(parse_key("short").is_none());
    }

    #[test]
    fn finds_the_key() {
        let dir = std::env::temp_dir().join(format!("mimir-secret-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let d = dir.to_str().unwrap();
        assert_eq!(load(None, None, d).unwrap(), None);
        std::fs::write(dir.join(DEFAULT_FILE), STANDARD.encode([3u8; 32]) + "\n").unwrap();
        assert_eq!(load(None, None, d).unwrap(), Some([3; 32]));
        assert_eq!(
            load(Some(&"11".repeat(32)), None, d).unwrap(),
            Some([0x11; 32])
        );
        assert!(load(None, Some("/nonexistent/key"), d).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
