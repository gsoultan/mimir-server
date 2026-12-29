// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! TLS served by the console itself: a certificate given with `-tls-cert`
//! and `-tls-key`, or one made in the data folder (`-tls-auto`), whose
//! fingerprint workers check. internal/server/tls.go.

use std::path::Path;
use std::sync::Arc;

use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::{EcdsaKeyPair, KeyPair, ECDSA_P256_SHA256_ASN1_SIGNING};
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use base64::Engine;
use chrono::{DateTime, Datelike, Duration, Months, Utc};
use kinetio_http::tls::ServerConfig;
use kinetio_http_tls::ClientConfig;
use rustls::client::verify_server_cert_signed_by_trust_anchor;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, UnixTime};
use rustls::server::ParsedCertificate;
use rustls::RootCertStore;
use sha2::{Digest, Sha256};

use crate::config::plain;
use crate::config_file::{join, private_dir, write_private};

/// What the console serves TLS with.
#[derive(Clone, Debug)]
pub struct Tls {
    pub config: Arc<ServerConfig>,
    /// The fingerprint join tokens carry, set when the certificate isn't
    /// one the usual checks would trust, so that workers check this exact
    /// key instead.
    pub pin: String,
}

/// Loads the console's certificate, or makes one in `data` when `auto` is
/// set and none is given. `None` serves plain HTTP. The certificate is read
/// once, as the Go server reads it: a renewed one needs a restart.
pub fn load(cert: &str, key: &str, auto: bool, data: &str) -> Result<Option<Tls>, String> {
    let (cert, key) = match (cert.is_empty(), key.is_empty()) {
        (false, false) => (cert.to_owned(), key.to_owned()),
        (true, true) if auto => own(data)?,
        (true, true) => return Ok(None),
        _ => return Err("give both -tls-cert and -tls-key".to_owned()),
    };
    let read = |path: &str| {
        std::fs::read_to_string(path)
            .map_err(|e| format!("load TLS certificate: open {path}: {}", plain(&e)))
    };
    let (cert, key) = (read(&cert)?, read(&key)?);
    let config = ServerConfig::from_pem(&cert, &key)
        .and_then(|c| c.alpn(&[b"h2", b"http/1.1"]))
        .map_err(|e| format!("load TLS certificate: {e}"))?;
    let chain: Vec<CertificateDer<'static>> = CertificateDer::pem_slice_iter(cert.as_bytes())
        .filter_map(Result::ok)
        .collect();
    let pin = match chain.split_first() {
        Some((leaf, rest)) if !trusted(leaf, rest) => pin_of(leaf),
        _ => String::new(),
    };
    Ok(Some(Tls {
        config: Arc::new(config),
        pin,
    }))
}

/// The certificate made in the data folder, made now if it isn't there.
fn own(data: &str) -> Result<(String, String), String> {
    let dir = join(data, "tls");
    let (cert, key) = (join(&dir, "console.crt"), join(&dir, "console.key"));
    if !Path::new(&cert).exists() {
        make(&dir, &cert, &key)?;
    }
    Ok((cert, key))
}

/// The SHA-256 of a certificate's public key, as join tokens carry it: Go's
/// `api.PinOf`.
pub fn pin_of(cert: &CertificateDer<'_>) -> String {
    ParsedCertificate::try_from(cert)
        .map(|c| URL_SAFE_NO_PAD.encode(Sha256::digest(c.subject_public_key_info())))
        .unwrap_or_default()
}

/// Whether the certificate chains to the system's roots.
fn trusted(leaf: &CertificateDer<'_>, rest: &[CertificateDer<'_>]) -> bool {
    let (Ok(leaf), Some(roots)) = (ParsedCertificate::try_from(leaf), system_roots()) else {
        return false;
    };
    let algorithms =
        rustls::crypto::aws_lc_rs::default_provider().signature_verification_algorithms;
    verify_server_cert_signed_by_trust_anchor(&leaf, &roots, rest, UnixTime::now(), algorithms.all)
        .is_ok()
}

/// The file of roots this machine trusts: `$SSL_CERT_FILE`, or the first of
/// the places Linux and macOS keep them.
pub fn system_bundle() -> Option<String> {
    const BUNDLES: [&str; 5] = [
        "/etc/ssl/certs/ca-certificates.crt",
        "/etc/pki/tls/certs/ca-bundle.crt",
        "/etc/ssl/ca-bundle.pem",
        "/etc/pki/ca-trust/extracted/pem/tls-ca-bundle.pem",
        "/etc/ssl/cert.pem",
    ];
    std::env::var("SSL_CERT_FILE")
        .into_iter()
        .chain(BUNDLES.map(str::to_owned))
        .find(|path| std::fs::File::open(path).is_ok())
}

/// The roots calls out of the server trust: the [`system_bundle`], or the
/// [`built_in`] ones where there is none.
fn system_roots() -> Option<RootCertStore> {
    let Some(file) = system_bundle() else {
        return built_in();
    };
    let pem = std::fs::read(file).ok()?;
    let mut roots = RootCertStore::empty();
    roots.add_parsable_certificates(CertificateDer::pem_slice_iter(&pem).filter_map(Result::ok));
    Some(roots)
}

/// The roots Mozilla trusts, for Windows, which keeps its own where no file
/// has them. A company's own root is named with `$SSL_CERT_FILE`.
fn built_in() -> Option<RootCertStore> {
    #[cfg(windows)]
    return Some(webpki_roots::TLS_SERVER_ROOTS.iter().cloned().collect());
    #[cfg(not(windows))]
    None
}

/// What the server's own calls trust when the system has no file of roots.
pub fn trusting_built_in() -> Option<ClientConfig> {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let mut config = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .ok()?
        .with_root_certificates(built_in()?)
        .with_no_client_auth();
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Some(ClientConfig::from_rustls(config))
}

/// Makes a long-lived certificate for this machine. Workers check its key
/// by fingerprint, so who signed it doesn't matter to them.
fn make(dir: &str, cert: &str, key: &str) -> Result<(), String> {
    let failed = |_| "make a TLS certificate: the key couldn't be made".to_owned();
    let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &SystemRandom::new())
        .map_err(failed)?;
    let mut serial = [0u8; 16];
    getrandom::fill(&mut serial).map_err(|e| format!("make a TLS certificate: {e}"))?;
    let der = self_signed(
        pkcs8.as_ref(),
        serial,
        &mimir_os::machine::name(),
        Utc::now(),
    )?;

    let io = |path: &str| {
        let path = path.to_owned();
        move |e: std::io::Error| format!("open {path}: {}", plain(&e))
    };
    private_dir(Path::new(dir)).map_err(io(dir))?;
    // A key without its certificate is what a stopped start left.
    match std::fs::remove_file(key) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(io(key)(e)),
        _ => {}
    }
    write_private(
        Path::new(key),
        pem("PRIVATE KEY", pkcs8.as_ref()).as_bytes(),
    )
    .map_err(io(key))?;
    std::fs::write(cert, pem("CERTIFICATE", &der)).map_err(io(cert))
}

fn pem(label: &str, der: &[u8]) -> String {
    let text = STANDARD.encode(der);
    let mut out = format!("-----BEGIN {label}-----\n");
    for (i, c) in text.chars().enumerate() {
        if i > 0 && i % 64 == 0 {
            out.push('\n');
        }
        out.push(c);
    }
    out.push_str(&format!("\n-----END {label}-----\n"));
    out
}

// DER's tags, those a certificate needs.
const INTEGER: u8 = 0x02;
const BIT_STRING: u8 = 0x03;
const OCTET_STRING: u8 = 0x04;
const OID: u8 = 0x06;
const PRINTABLE: u8 = 0x13;
const UTC_TIME: u8 = 0x17;
const GENERALIZED_TIME: u8 = 0x18;
const SEQUENCE: u8 = 0x30;
const SET: u8 = 0x31;

/// The object identifiers a certificate of ours names, encoded.
const ECDSA_WITH_SHA256: [u8; 8] = [0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x02];
const EC_PUBLIC_KEY: [u8; 7] = [0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01];
const PRIME256V1: [u8; 8] = [0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07];
const COMMON_NAME: [u8; 3] = [0x55, 0x04, 0x03];
const KEY_USAGE: [u8; 3] = [0x55, 0x1d, 0x0f];
const EXTENDED_KEY_USAGE: [u8; 3] = [0x55, 0x1d, 0x25];
const SUBJECT_ALT_NAME: [u8; 3] = [0x55, 0x1d, 0x11];
const SERVER_AUTH: [u8; 8] = [0x2b, 0x06, 0x01, 0x05, 0x05, 0x07, 0x03, 0x01];

/// One DER value: its tag, length and content.
fn der(tag: u8, parts: &[&[u8]]) -> Vec<u8> {
    let len: usize = parts.iter().map(|p| p.len()).sum();
    let mut out = vec![tag];
    match u8::try_from(len) {
        Ok(short) if short < 0x80 => out.push(short),
        _ => {
            let bytes: Vec<u8> = len
                .to_be_bytes()
                .into_iter()
                .skip_while(|b| *b == 0)
                .collect();
            out.push(0x80 | u8::try_from(bytes.len()).unwrap_or(0));
            out.extend(bytes);
        }
    }
    for part in parts {
        out.extend_from_slice(part);
    }
    out
}

/// A time as certificates write it.
fn time(t: DateTime<Utc>) -> Vec<u8> {
    if t.year() < 2050 {
        der(
            UTC_TIME,
            &[t.format("%y%m%d%H%M%SZ").to_string().as_bytes()],
        )
    } else {
        let text = t.format("%Y%m%d%H%M%SZ").to_string();
        der(GENERALIZED_TIME, &[text.as_bytes()])
    }
}

/// A certificate for `localhost`, this machine's name and its loopback
/// addresses, good for ten years, for the key in `pkcs8`.
fn self_signed(
    pkcs8: &[u8],
    mut serial: [u8; 16],
    host: &str,
    now: DateTime<Utc>,
) -> Result<Vec<u8>, String> {
    let refused = "make a TLS certificate: the key was refused";
    let pair = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, pkcs8)
        .map_err(|_| refused.to_owned())?;
    // A positive number of 127 bits.
    if let Some(first) = serial.first_mut() {
        *first = *first & 0x7f | 0x40;
    }
    let algorithm = der(SEQUENCE, &[&der(OID, &[&ECDSA_WITH_SHA256])]);
    let name = der(
        SEQUENCE,
        &[&der(
            SET,
            &[&der(
                SEQUENCE,
                &[
                    &der(OID, &[&COMMON_NAME]),
                    &der(PRINTABLE, &[b"mimir console"]),
                ],
            )],
        )],
    );
    let end = now.checked_add_months(Months::new(120)).unwrap_or(now);
    let validity = der(SEQUENCE, &[&time(now - Duration::hours(1)), &time(end)]);
    let public = der(
        SEQUENCE,
        &[
            &der(
                SEQUENCE,
                &[&der(OID, &[&EC_PUBLIC_KEY]), &der(OID, &[&PRIME256V1])],
            ),
            &der(BIT_STRING, &[&[0], pair.public_key().as_ref()]),
        ],
    );
    let body = der(
        SEQUENCE,
        &[
            &der(0xa0, &[&der(INTEGER, &[&[2]])]), // version 3
            &der(INTEGER, &[&serial]),
            &algorithm,
            &name,
            &validity,
            &name,
            &public,
            &der(0xa3, &[&extensions(host)]),
        ],
    );
    let signature = pair
        .sign(&SystemRandom::new(), &body)
        .map_err(|_| refused.to_owned())?;
    Ok(der(
        SEQUENCE,
        &[
            &body,
            &algorithm,
            &der(BIT_STRING, &[&[0], signature.as_ref()]),
        ],
    ))
}

fn extensions(host: &str) -> Vec<u8> {
    // The names and addresses, each in its own context tag.
    let mut names = vec![der(0x82, &[b"localhost"])];
    if !host.is_empty() && host.is_ascii() {
        names.push(der(0x82, &[host.as_bytes()]));
    }
    names.push(der(0x87, &[&[127, 0, 0, 1]]));
    names.push(der(0x87, &[&std::net::Ipv6Addr::LOCALHOST.octets()]));
    let names: Vec<&[u8]> = names.iter().map(Vec::as_slice).collect();
    let extension = |oid: &[u8], critical: &[u8], value: &[u8]| {
        der(
            SEQUENCE,
            &[&der(OID, &[oid]), critical, &der(OCTET_STRING, &[value])],
        )
    };
    der(
        SEQUENCE,
        &[
            // Only signatures: the first bit.
            &extension(
                &KEY_USAGE,
                &[0x01, 0x01, 0xff],
                &der(BIT_STRING, &[&[7, 0x80]]),
            ),
            &extension(
                &EXTENDED_KEY_USAGE,
                &[],
                &der(SEQUENCE, &[&der(OID, &[&SERVER_AUTH])]),
            ),
            &extension(&SUBJECT_ALT_NAME, &[], &der(SEQUENCE, &names)),
        ],
    )
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    fn folder(name: &str) -> String {
        let dir = std::env::temp_dir().join(format!("mimir-tls-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir.to_str().unwrap().to_owned()
    }

    #[test]
    fn makes_a_certificate_once() {
        let data = folder("auto");
        let first = load("", "", true, &data).unwrap().unwrap();
        assert_eq!(first.pin.len(), 43, "a made one is checked by its key");
        for private in ["console.key", "."] {
            let meta = std::fs::metadata(format!("{data}/tls/{private}")).unwrap();
            assert_eq!(mimir_os::files::open_to_others(&meta), None);
        }
        let again = load("", "", true, &data).unwrap().unwrap();
        assert_eq!(first.pin, again.pin);
        // Given by name it is the same certificate.
        let (cert, key) = (
            format!("{data}/tls/console.crt"),
            format!("{data}/tls/console.key"),
        );
        let named = load(&cert, &key, false, &data).unwrap().unwrap();
        assert_eq!(first.pin, named.pin);
        std::fs::remove_dir_all(&data).unwrap();
    }

    /// The certificate made is one that its own key signs for this
    /// machine's names: rustls takes it as its own root.
    #[test]
    fn the_certificate_verifies() {
        let pkcs8 =
            EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &SystemRandom::new())
                .unwrap();
        let cert = self_signed(pkcs8.as_ref(), [0xff; 16], "box-1", Utc::now()).unwrap();
        let cert = CertificateDer::from(cert);
        let parsed = ParsedCertificate::try_from(&cert).unwrap();
        let mut roots = RootCertStore::empty();
        roots.add(cert.clone()).unwrap();
        let algorithms =
            rustls::crypto::aws_lc_rs::default_provider().signature_verification_algorithms;
        verify_server_cert_signed_by_trust_anchor(
            &parsed,
            &roots,
            &[],
            UnixTime::now(),
            algorithms.all,
        )
        .unwrap();
        for name in ["localhost", "box-1", "127.0.0.1", "::1"] {
            let name = rustls::pki_types::ServerName::try_from(name).unwrap();
            rustls::client::verify_server_name(&parsed, &name).unwrap();
        }
        let other = rustls::pki_types::ServerName::try_from("example.com").unwrap();
        assert!(rustls::client::verify_server_name(&parsed, &other).is_err());
        assert!(!trusted(&cert, &[]));
    }

    #[test]
    fn says_what_is_missing() {
        assert!(load("", "", false, "/nowhere").unwrap().is_none());
        for (cert, key) in [("a", ""), ("", "b")] {
            assert_eq!(
                load(cert, key, true, "/nowhere").unwrap_err(),
                "give both -tls-cert and -tls-key"
            );
        }
        assert_eq!(
            load("/no/cert", "/no/key", false, "").unwrap_err(),
            "load TLS certificate: open /no/cert: no such file or directory"
        );
    }

    #[test]
    fn long_values_carry_long_lengths() {
        assert_eq!(
            der(OCTET_STRING, &[&[0; 127]]).get(..2),
            Some(&[4, 127][..])
        );
        assert_eq!(
            der(OCTET_STRING, &[&[0; 128]]).get(..3),
            Some(&[4, 0x81, 128][..])
        );
        assert_eq!(
            der(OCTET_STRING, &[&[0; 300]]).get(..4),
            Some(&[4, 0x82, 1, 44][..])
        );
        let late = DateTime::parse_from_rfc3339("2051-01-02T03:04:05Z").unwrap();
        assert_eq!(
            time(late.to_utc()),
            [&[GENERALIZED_TIME, 15][..], b"20510102030405Z"].concat()
        );
    }
}
