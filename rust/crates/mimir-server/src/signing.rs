// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The public keys whose signed models are trusted, read as mimir-model's
//! `ParsePublicKeys` reads them: `-----BEGIN PUBLIC KEY-----` blocks, or
//! one base64 key a line.

use base64::engine::general_purpose::STANDARD;
use base64::Engine;

/// An Ed25519 public key.
pub type PublicKey = [u8; 32];

const BEGIN: &str = "-----BEGIN ";
const DASHES: &str = "-----";

/// What stands before the 32 bytes of an Ed25519 key in its usual (SPKI)
/// wrapping.
const ED25519: [u8; 12] = [
    0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x03, 0x21, 0x00,
];

/// The keys in `text`; blank lines and `#` comments don't count.
pub fn parse_public_keys(text: &str) -> Result<Vec<PublicKey>, String> {
    let mut keys = Vec::new();
    let mut lines = text.lines().map(str::trim);
    while let Some(line) = lines.next() {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(kind) = line
            .strip_prefix(BEGIN)
            .and_then(|l| l.strip_suffix(DASHES))
        {
            if kind != "PUBLIC KEY" {
                return Err(format!("mim: a PEM {kind} block, want PUBLIC KEY"));
            }
            let body: String = lines
                .by_ref()
                .take_while(|l| !l.starts_with("-----END "))
                .collect();
            keys.push(wrapped_key(&body)?);
            continue;
        }
        let key = STANDARD
            .decode(line)
            .ok()
            .and_then(|raw| PublicKey::try_from(raw).ok())
            .ok_or_else(|| {
                format!("mim: {line:?} is neither a PEM public key nor the base64 of a 32-byte Ed25519 key")
            })?;
        keys.push(key);
    }
    Ok(keys)
}

fn wrapped_key(body: &str) -> Result<PublicKey, String> {
    let der = STANDARD
        .decode(body)
        .map_err(|e| format!("mim: public key: {e}"))?;
    der.strip_prefix(&ED25519)
        .and_then(|key| key.try_into().ok())
        .ok_or_else(|| "mim: a public key of another kind, want Ed25519".to_owned())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn blocks_and_lines() {
        let der: Vec<u8> = ED25519.iter().copied().chain([7u8; 32]).collect();
        let text = format!(
            "# ours\n-----BEGIN PUBLIC KEY-----\n{}\n-----END PUBLIC KEY-----\n\n{}\n",
            STANDARD.encode(der),
            STANDARD.encode([8u8; 32])
        );
        assert_eq!(parse_public_keys(&text).unwrap(), [[7u8; 32], [8u8; 32]]);
        assert_eq!(
            parse_public_keys("# none\n").unwrap(),
            Vec::<PublicKey>::new()
        );
        for (bad, why) in [
            (
                "-----BEGIN PRIVATE KEY-----\nAA==\n",
                "a PEM PRIVATE KEY block",
            ),
            (
                "-----BEGIN PUBLIC KEY-----\nAAAA\n-----END PUBLIC KEY-----",
                "want Ed25519",
            ),
            ("-----BEGIN PUBLIC KEY-----\n!\n", "public key"),
            ("c2hvcnQ=", "neither a PEM public key"),
        ] {
            let err = parse_public_keys(bad).unwrap_err();
            assert!(err.contains(why), "{err}");
        }
    }
}
