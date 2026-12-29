// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Signing a read of S3-compatible storage: AWS Signature Version 4 over a
//! GET with no body (`sign` in internal/s3source).

use std::fmt::Write;

use chrono::{DateTime, Utc};
use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256};

use crate::connections::conns::Storage;

/// The SHA-256 of a body with nothing in it.
const EMPTY: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

/// The headers that make a GET of `path` and `query` (both as they are
/// sent) on `host` the key's own: `extra` ones are signed along, their
/// names in lower case.
pub fn sign<'a>(
    conn: &Storage,
    host: &str,
    path: &str,
    query: &str,
    extra: &[(&'a str, &str)],
    now: DateTime<Utc>,
) -> Vec<(&'a str, String)> {
    let time = now.format("%Y%m%dT%H%M%SZ").to_string();
    let day = now.format("%Y%m%d").to_string();
    let mut signed: Vec<(&'a str, String)> = extra
        .iter()
        .map(|(name, value)| {
            (
                *name,
                value.split_whitespace().collect::<Vec<_>>().join(" "),
            )
        })
        .collect();
    signed.push(("host", host.to_owned()));
    signed.push(("x-amz-content-sha256", EMPTY.to_owned()));
    signed.push(("x-amz-date", time.clone()));
    signed.sort();

    let names: Vec<&str> = signed.iter().map(|(name, _)| *name).collect();
    let names = names.join(";");
    let mut canonical = format!("GET\n{path}\n{query}\n");
    for (name, value) in &signed {
        // Writing to a string never fails.
        let _ = writeln!(canonical, "{name}:{value}");
    }
    let _ = write!(canonical, "\n{names}\n{EMPTY}");

    let scope = format!("{day}/{}/s3/aws4_request", conn.region);
    let to_sign = format!(
        "AWS4-HMAC-SHA256\n{time}\n{scope}\n{}",
        hex(&Sha256::digest(canonical))
    );
    let mut key = mac(
        format!("AWS4{}", conn.secret_access_key).as_bytes(),
        day.as_bytes(),
    );
    for step in [conn.region.as_str(), "s3", "aws4_request"] {
        key = mac(&key, step.as_bytes());
    }
    let signature = hex(&mac(&key, to_sign.as_bytes()));

    signed.retain(|(name, _)| *name != "host");
    signed.push((
        "authorization",
        format!(
            "AWS4-HMAC-SHA256 Credential={}/{scope}, SignedHeaders={names}, Signature={signature}",
            conn.access_key_id
        ),
    ));
    signed
}

fn mac(key: &[u8], text: &[u8]) -> Vec<u8> {
    // HMAC takes a key of any length.
    let Ok(mut mac) = Hmac::<Sha256>::new_from_slice(key) else {
        return Vec::new();
    };
    mac.update(text);
    mac.finalize().into_bytes().to_vec()
}

fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(out, "{b:02x}");
    }
    out
}

/// `pairs` as a query, sorted by name and encoded the way signatures want.
pub fn canonical_query(pairs: &mut [(&str, String)]) -> String {
    pairs.sort();
    let pairs: Vec<String> = pairs
        .iter()
        .map(|(name, value)| format!("{}={}", escape(name, false), escape(value, false)))
        .collect();
    pairs.join("&")
}

/// Percent-encodes all but the unreserved characters, keeping slashes when
/// asked.
pub fn escape(s: &str, slash: bool) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) || (slash && b == b'/') {
            out.push(char::from(b));
        } else {
            let _ = write!(out, "%{b:02X}");
        }
    }
    out
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    /// The examples from AWS's Signature Version 4 docs for S3, which give
    /// the signature to expect.
    #[test]
    fn signs_as_the_examples_of_aws_do() {
        let conn = Storage {
            region: "us-east-1".into(),
            access_key_id: "AKIAIOSFODNN7EXAMPLE".into(),
            secret_access_key: "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY".into(),
            ..Storage::default()
        };
        let when = DateTime::parse_from_rfc3339("2013-05-24T00:00:00Z")
            .unwrap()
            .to_utc();
        let host = "examplebucket.s3.amazonaws.com";
        let query = canonical_query(&mut [("prefix", "J".into()), ("max-keys", "2".into())]);
        assert_eq!(query, "max-keys=2&prefix=J");
        let range: &[(&str, &str)] = &[("range", "bytes=0-9")];
        for (path, query, extra, want) in [
            (
                "/test.txt",
                "",
                range,
                "f0e8bdb87c964420e857bd35b5d6ed310bd44f0170aba48dd91039c6036bdb41",
            ),
            (
                "/",
                query.as_str(),
                &[][..],
                "34b48302e7b5fa45bde8084f4b7868a86f0a534bc59db6670ed5711ef69dc6f7",
            ),
        ] {
            let headers = sign(&conn, host, path, query, extra, when);
            let (_, got) = headers.iter().find(|(n, _)| *n == "authorization").unwrap();
            assert!(got.ends_with(&format!("Signature={want}")), "{got}");
            assert_eq!(headers.len(), 3 + extra.len());
        }
    }

    #[test]
    fn escapes_what_a_signature_wants_escaped() {
        assert_eq!(escape("a b/ü~*.csv", true), "a%20b/%C3%BC~%2A.csv");
        assert_eq!(escape("a/b+c", false), "a%2Fb%2Bc");
    }
}
