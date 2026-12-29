// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! How a worker proves which machine it is, and how it knows the server:
//! worker/secure.go. The token a person copies holds a secret the server
//! checks and, after a dot, the fingerprint of the server's own key.

use std::fs::{self, DirBuilder, OpenOptions};
use std::io::{ErrorKind, Write};
use std::net::IpAddr;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use aws_lc_rs::constant_time::verify_slices_are_equal;
use aws_lc_rs::signature::{Ed25519KeyPair, KeyPair};
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use base64::Engine;
use kinetio_http::tls::ClientConfig;
use kinetio_http_tls::rustls::client::danger::{
    HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier,
};
use kinetio_http_tls::rustls::crypto::{
    aws_lc_rs::default_provider, verify_tls12_signature, verify_tls13_signature, CryptoProvider,
};
use kinetio_http_tls::rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use kinetio_http_tls::rustls::server::ParsedCertificate;
use kinetio_http_tls::rustls::{self, DigitallySignedStruct, SignatureScheme};
use sha2::{Digest, Sha256};

use crate::link::PROOF_CONTEXT;

/// The environment variable a worker reads its key from when it is given
/// one rather than keeping it in a file.
pub const KEY_ENV: &str = "MIMIR_WORKER_KEY";

/// What comes before the 32 bytes of an Ed25519 key in PKCS #8.
const PKCS8: [u8; 16] = [
    0x30, 0x2e, 0x02, 0x01, 0x00, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x04, 0x22, 0x04, 0x20,
];

const PEM_START: &str = "-----BEGIN PRIVATE KEY-----";
const PEM_END: &str = "-----END PRIVATE KEY-----";

/// The key a worker proves itself with.
pub struct Key {
    seed: [u8; 32],
    pair: Ed25519KeyPair,
}

impl std::fmt::Debug for Key {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Key")
    }
}

impl Key {
    fn from_seed(seed: &[u8]) -> Option<Key> {
        let seed: [u8; 32] = seed.try_into().ok()?;
        let pair = Ed25519KeyPair::from_seed_unchecked(&seed).ok()?;
        Some(Key { seed, pair })
    }

    /// A new key.
    pub fn new() -> Result<Key, String> {
        let mut seed = [0; 32];
        getrandom::fill(&mut seed).map_err(|e| e.to_string())?;
        Key::from_seed(&seed).ok_or_else(|| "worker: no key could be made".to_owned())
    }

    /// The key as text for [`KEY_ENV`].
    pub fn to_text(&self) -> String {
        STANDARD.encode(self.seed)
    }

    /// Reads what [`Key::to_text`] wrote.
    pub fn from_text(text: &str) -> Result<Key, String> {
        STANDARD
            .decode(text.trim())
            .ok()
            .and_then(|seed| Key::from_seed(&seed))
            .ok_or_else(|| "worker: the key isn't a base64 Ed25519 seed".to_owned())
    }

    /// The half the server keeps.
    pub fn public(&self) -> Vec<u8> {
        self.pair.public_key().as_ref().to_vec()
    }

    /// Answers a server's challenge.
    pub(crate) fn sign(&self, nonce: &[u8]) -> Vec<u8> {
        let signed = [PROOF_CONTEXT, nonce].concat();
        self.pair.sign(&signed).as_ref().to_vec()
    }

    /// The key in a PEM file's text.
    fn from_pem(text: &str, path: &Path) -> Result<Key, String> {
        let body = text
            .split_once(PEM_START)
            .and_then(|(_, rest)| rest.split_once(PEM_END));
        let der = body.and_then(|(body, _)| {
            let body: String = body.split_whitespace().collect();
            STANDARD.decode(body).ok()
        });
        let Some(der) = der else {
            return Err(format!("worker: {} isn't a key file", path.display()));
        };
        der.strip_prefix(&PKCS8)
            .and_then(Key::from_seed)
            .ok_or_else(|| format!("worker: {} isn't an Ed25519 key", path.display()))
    }

    fn pem(&self) -> String {
        let der = [PKCS8.as_slice(), &self.seed].concat();
        format!("{PEM_START}\n{}\n{PEM_END}\n", STANDARD.encode(der))
    }

    /// Reads the key a worker keeps in a file, making one the first time.
    pub fn load(path: &Path) -> Result<Key, String> {
        match fs::read_to_string(path) {
            Ok(text) => return Key::from_pem(&text, path),
            Err(e) if e.kind() != ErrorKind::NotFound => {
                return Err(format!("worker: read key: {e}"))
            }
            Err(_) => {}
        }
        let key = Key::new()?;
        key.save(path)
            .map_err(|e| format!("worker: save key: {e}"))?;
        Ok(key)
    }

    /// Writes the key where only this user reads it.
    fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
        }
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)?;
        file.write_all(self.pem().as_bytes())
    }
}

/// A token's secret and the fingerprint of the server's key, "" when it
/// carries none.
pub fn split_token(token: &str) -> (&str, &str) {
    token.trim().split_once('.').unwrap_or((token.trim(), ""))
}

/// Where a worker keeps its key in `dir`: named for the token, so a new
/// token gets a new key.
pub fn default_key_file(dir: &Path, token: &str) -> PathBuf {
    let sum = Sha256::digest(split_token(token).0);
    let name: String = sum.iter().take(4).map(|b| format!("{b:02x}")).collect();
    dir.join(format!("worker-key-{name}.pem"))
}

/// Whether a URL's host is this machine.
pub(crate) fn is_loopback(host: &str) -> bool {
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    host == "localhost" || bare.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

/// TLS settings that accept only a server whose key has this fingerprint,
/// whoever signed its certificate.
pub(crate) fn pinned(pin: &str) -> Result<ClientConfig, String> {
    const DAMAGED: &str =
        "worker: the token's console fingerprint is damaged; copy the token again";
    let want: [u8; 32] = URL_SAFE_NO_PAD
        .decode(pin)
        .ok()
        .and_then(|b| b.try_into().ok())
        .ok_or(DAMAGED)?;
    let provider = Arc::new(default_provider());
    let config = rustls::ClientConfig::builder_with_provider(provider.clone())
        .with_safe_default_protocol_versions()
        .map_err(|e| e.to_string())?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(Pinned { want, provider }))
        .with_no_client_auth();
    Ok(ClientConfig::from_rustls(config))
}

/// The pin replaces the usual checks of who signed a certificate and for
/// which name: only this exact key passes, and the handshake must still
/// be signed with it.
#[derive(Debug)]
struct Pinned {
    want: [u8; 32],
    provider: Arc<CryptoProvider>,
}

impl ServerCertVerifier for Pinned {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let key = ParsedCertificate::try_from(end_entity)?.subject_public_key_info();
        let got = Sha256::digest(key.as_ref());
        verify_slices_are_equal(&got, &self.want).map_err(|_| {
            rustls::Error::General(
                "worker: this isn't the console the token was made on (its key doesn't match)"
                    .to_owned(),
            )
        })?;
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        let algorithms = &self.provider.signature_verification_algorithms;
        verify_tls12_signature(message, cert, dss, algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        let algorithms = &self.provider.signature_verification_algorithms;
        verify_tls13_signature(message, cert, dss, algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    /// Written by the Go worker's loadKey and EncodeKey.
    const GO_PEM: &str = include_str!("../../testdata/worker-key.pem");
    const GO_KEY: &str = include_str!("../../testdata/worker-key.json");

    #[test]
    fn keys_are_go_s() {
        let go: serde_json::Value = serde_json::from_str(GO_KEY).unwrap();
        let key = Key::from_pem(GO_PEM, Path::new("k.pem")).unwrap();
        assert_eq!(key.to_text(), go["text"]);
        assert_eq!(STANDARD.encode(key.public()), go["public"]);
        assert_eq!(STANDARD.encode(key.sign(b"nonce")), go["signed"]);
        assert_eq!(key.pem(), GO_PEM);
        assert_eq!(
            default_key_file(Path::new("/d"), "mimirw_abc.pin")
                .to_str()
                .unwrap(),
            go["file"]
        );
        let again = Key::from_text(&format!(" {}\n", key.to_text())).unwrap();
        assert_eq!(again.public(), key.public());
        assert!(Key::from_text("AAAA").is_err());
    }

    #[test]
    fn a_key_file_is_made_once_and_kept_private() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("mimir-key-{}", std::process::id()));
        let path = dir.join("in/worker.pem");
        let key = Key::load(&path).unwrap();
        assert_eq!(Key::load(&path).unwrap().public(), key.public());
        let mode = fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        fs::write(&path, "not a key").unwrap();
        let failed = Key::load(&path).unwrap_err();
        assert!(failed.ends_with("isn't a key file"), "{failed}");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn tokens_and_hosts() {
        assert_eq!(split_token(" mimirw_a.b.c "), ("mimirw_a", "b.c"));
        assert_eq!(split_token("mimirw_a"), ("mimirw_a", ""));
        assert!(is_loopback("localhost") && is_loopback("127.0.0.2") && is_loopback("[::1]"));
        assert!(!is_loopback("example.com") && !is_loopback("10.0.0.1"));
        assert!(pinned("short").is_err());
        assert!(pinned(&URL_SAFE_NO_PAD.encode([1; 32])).is_ok());
    }
}
