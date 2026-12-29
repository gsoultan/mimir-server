// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! A server with nothing behind it answers every call of the API itself:
//! none of those in proto/ is left for the Go server. Needs
//! MIMIR_TEST_DATABASE_URL; without it the test says so and passes.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::*;

/// The path of every call in the API, from its definition.
fn calls() -> Vec<String> {
    let protos = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../proto/mimir/v1");
    let mut all = Vec::new();
    for file in std::fs::read_dir(protos).unwrap() {
        let text = std::fs::read_to_string(file.unwrap().path()).unwrap();
        let mut service = "";
        for line in text.lines().map(str::trim_start) {
            if let Some(rest) = line.strip_prefix("service ") {
                service = rest.split([' ', '{']).next().unwrap();
            } else if let Some(rest) = line.strip_prefix("rpc ") {
                all.push(format!("{service}/{}", rest.split('(').next().unwrap()));
            }
        }
    }
    all.sort();
    all
}

#[test]
fn every_call_is_answered_here() {
    if std::env::var("MIMIR_TEST_DATABASE_URL").is_err() {
        noticed();
        return;
    }
    let rust = server(url_of_test());
    let all = calls();
    assert!(all.len() > 200, "{}", all.len());
    let missing: Vec<&String> = all
        .iter()
        // Nobody is signed in, so a call that is served says that first.
        .filter(|c| call(rust.addr, c, "{}", &[]).0 == StatusCode::NOT_FOUND)
        .collect();
    assert!(missing.is_empty(), "{missing:?}");
}
