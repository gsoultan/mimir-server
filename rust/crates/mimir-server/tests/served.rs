// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! A server with nothing behind it answers every call of the API itself:
//! what is in proto/ and isn't served yet is listed here. Needs
//! MIMIR_TEST_DATABASE_URL; without it the test says so and passes.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod process;

use process::http::{console, Client};
use process::{base, port, Folder, Fresh};

/// The calls nobody serves yet. Take a line out with the call it names.
const NOT_YET: [&str; 7] = [
    "BenchmarkService/ScoreModels",
    "DatasetService/MakeRows",
    "DatasetService/RenewExamples",
    "DatasetService/TeachCheckedAnswers",
    "ModelService/CheckGroups",
    "ModelService/GetDeviceModel",
    "ModelService/TeachAgain",
];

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
        .filter(|c| !NOT_YET.contains(c))
        .collect();
    assert!(missing.is_empty(), "{missing:?}");
}
