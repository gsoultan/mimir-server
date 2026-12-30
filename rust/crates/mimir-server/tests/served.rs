// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The server answers every call of the API in proto/, and its health checks
//! say whether it can. Needs MIMIR_TEST_DATABASE_URL; without it the tests
//! say so and pass.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod process;

use process::http::{console, Client};
use process::{base, port, Folder, Fresh};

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
    let Some(base) = base() else { return };
    let (db, data, at) = (Fresh::new(&base, "served"), Folder::new("served"), port());
    let _server = console(&db, &data, at, &[]);
    let (all, client) = (calls(), Client::plain(at));
    assert!(all.len() > 200, "{}", all.len());
    let missing: Vec<&str> = all
        .iter()
        // Nobody is signed in, so a call that is served says that first.
        .filter(|c| client.call(c, "{}").status == 404)
        .map(String::as_str)
        .collect();
    assert!(missing.is_empty(), "{missing:?}");
}

/// internal/server/health_test.go's `TestHealthAndReadiness`: /healthz stays
/// up while /readyz and gRPC's health check follow the database, which is
/// then dropped.
#[test]
fn health_checks_follow_the_database() {
    let Some(base) = base() else { return };
    let (db, data, at) = (Fresh::new(&base, "health"), Folder::new("health"), port());
    let _server = console(&db, &data, at, &[]);
    let client = Client::plain(at);
    let get = |path: &str| {
        let answer = client.get(path, "");
        (answer.status, answer.text())
    };
    let ask = |call: &str, body: &str| {
        let path = format!("/grpc.health.v1.Health/{call}");
        let answer = client.send("POST", &path, "content-type: application/json\r\n", body);
        (answer.status, answer.text())
    };
    let check = |service: &str| ask("Check", &format!(r#"{{"service":"{service}"}}"#));
    assert_eq!(get("/healthz"), (200, "ok\n".to_owned()));
    assert_eq!(get("/readyz").0, 200);
    for service in ["", "mimir.v1.ModelService"] {
        assert_eq!(check(service), (200, r#"{"status":"SERVING"}"#.to_owned()));
    }
    let (status, text) = check("no.such.Service");
    assert!(status == 404 && text.contains("not_found"), "{text}");
    // Anyone may ask, so nobody gets to stay on the line or send much.
    let (status, text) = ask("Watch", "{}");
    assert!(status == 501 && text.contains("unimplemented"), "{text}");
    let watch = "/grpc.health.v1.Health/Watch";
    let web = "content-type: application/grpc-web+proto\r\n";
    let told = client.send("POST", watch, web, "\0\0\0\0\0");
    let end = format!("{}\n{}", told.head, told.text()).replace(' ', "");
    assert!(
        told.status == 200 && end.contains("grpc-status:12"),
        "{end}"
    );
    let (status, text) = check(&"x".repeat(1100));
    assert!(status == 429 && text.contains("1024 bytes"), "{text}");
    // The database goes away under the running server.
    drop(db);
    assert_eq!(get("/readyz"), (503, "database unreachable\n".to_owned()));
    let gone = r#"{"status":"NOT_SERVING"}"#;
    assert_eq!(check(""), (200, gone.to_owned()));
    assert_eq!(get("/healthz").0, 200);
}
