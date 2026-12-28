// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! `TemplateService/GetTemplateExample` served here: a catalog template's
//! made-up example data, byte for byte as the Go server makes it
//! (testdata/template_examples.json holds the Go code's own), and the
//! refusals as Go words them. Needs MIMIR_TEST_DATABASE_URL; without it
//! the test says so and passes.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use base64::Engine;
use common::*;
use sha2::{Digest, Sha256};

fn sha(b: &[u8]) -> String {
    Sha256::digest(b)
        .iter()
        .map(|x| format!("{x:02x}"))
        .collect()
}

#[test]
fn examples_answer_as_go_does() {
    let Ok(url) = std::env::var("MIMIR_TEST_DATABASE_URL") else {
        eprintln!("MIMIR_TEST_DATABASE_URL is not set; skipping");
        return;
    };
    let _one_at_a_time = serial();
    let db = PgDb::connect(&url).unwrap();
    let suffix = id();
    let mut team = tables::Team {
        id: id(),
        name: format!("Examples {suffix}"),
        create_time: at("2026-01-01T00:00:00Z"),
    };
    team.insert(&db).unwrap();
    let mut other = tables::Team {
        id: id(),
        name: format!("Other examples {suffix}"),
        create_time: at("2026-01-01T00:00:00Z"),
    };
    other.insert(&db).unwrap();
    let owner = user(
        &db,
        &team.id,
        &format!("ex-owner-{suffix}@example.com"),
        4,
        "",
    );
    let (_, cookie) = session(&db, &owner);
    let as_owner = [("cookie", cookie.as_str()), ("user-agent", CHROME)];
    let stranger = user(
        &db,
        &other.id,
        &format!("ex-other-{suffix}@example.com"),
        4,
        "",
    );
    let (_, theirs) = session(&db, &stranger);
    let as_stranger = [("cookie", theirs.as_str()), ("user-agent", CHROME)];

    let rust = server(url);
    let a = rust.addr;
    let example = |id: &str, who: &[(&str, &str)]| {
        call(
            a,
            "TemplateService/GetTemplateExample",
            &format!(r#"{{"templateId":"{id}"}}"#),
            who,
        )
    };

    let want: serde_json::Value =
        serde_json::from_str(include_str!("../testdata/template_examples.json")).unwrap();
    let (_, all) = mimir_server::templates::all();
    // One template of each kind of data.
    let mut checked = 0;
    for data in ["table", "text", "photos"] {
        let t = all.iter().find(|t| t.data == data).unwrap();
        let (status, body) = example(&t.id, &as_owner);
        assert_eq!(status, StatusCode::OK, "{}: {body}", t.id);
        let got: serde_json::Value = serde_json::from_str(&body).unwrap();
        let w = &want["fma"]["examples"][&t.id];
        assert_eq!(got["fileName"], w["name"], "{}", t.id);
        assert_eq!(got["contentType"], w["type"], "{}", t.id);
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(got["data"].as_str().unwrap())
            .unwrap();
        assert_eq!(sha(&bytes), w["sha256"].as_str().unwrap(), "{}", t.id);
        checked += 1;
    }
    assert_eq!(checked, 3);

    // A photos-with-details example is the Go server's to make.
    let t = all.iter().find(|t| t.data == "photo_table").unwrap();
    let (status, body) = example(&t.id, &as_owner);
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(body.contains("made by the Go server"), "{body}");

    let (status, body) = call(a, "TemplateService/GetTemplateExample", "{}", &as_owner);
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(body.contains("Pick a template."), "{body}");

    let (status, body) = example("nope", &as_owner);
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(
        body.contains(r#"There's no template called \"nope\"."#),
        "{body}"
    );

    // A team's own template has no example; to another team it is no
    // template at all.
    let (status, body) = call(
        a,
        "TemplateService/CreateTemplate",
        r#"{"template":{"name":"Stays","question":"Will they stay?","kind":"yes_no","columns":[{"name":"age","kind":"number"},{"name":"stayed","kind":"yesno"}]}}"#,
        &as_owner,
    );
    assert_eq!(status, StatusCode::OK, "{body}");
    let made: serde_json::Value = serde_json::from_str(&body).unwrap();
    let mine = made["template"]["id"].as_str().unwrap().to_owned();
    let (status, body) = example(&mine, &as_owner);
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(
        body.contains("Templates your team makes don't come with example data."),
        "{body}"
    );
    let (status, body) = example(&mine, &as_stranger);
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(
        body.contains(&format!(r#"There's no template called \"{mine}\"."#)),
        "{body}"
    );

    let (status, _) = example(&all[0].id, &[("user-agent", CHROME)]);
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}
