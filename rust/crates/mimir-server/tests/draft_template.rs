// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! `TemplateService/DraftTemplate` served here: a template drafted from a
//! model's row, its run and its dataset, as the Go server writes them.
//! Needs MIMIR_TEST_DATABASE_URL; without it the test says so and passes.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::*;

fn model(team: &str, job: &str, labels: &[&str], columns: serde_json::Value) -> tables::MlModel {
    tables::MlModel {
        id: id(),
        name: "Churn".into(),
        description: String::new(),
        architecture: "table-forest".into(),
        size_bytes: 10,
        sha256: "0".repeat(64),
        create_time: at("2026-03-02T00:00:00Z"),
        update_time: at("2026-03-02T00:00:00Z"),
        input_shape: vec![2],
        labels: labels.iter().map(|l| (*l).to_owned()).collect(),
        features: vec!["age".into(), "visits".into()],
        job_id: job.into(),
        accuracy: 0.9,
        team_id: Some(team.into()),
        worker_id: String::new(),
        columns,
        instructions: String::new(),
        temperature: 0.7,
        max_tokens: 256,
        on_device: false,
        version_id: String::new(),
        base_model_id: String::new(),
        trial_version_id: String::new(),
        trial_share: 0,
        trial_shadow: false,
        trial_start: None,
        new_version_share: 0,
        renew_every_seconds: 0,
        renew_use: 0,
        renew_warned_for: None,
        cutoff_label: String::new(),
        cutoff_percent: 0,
        review_below: 0,
        retrain_on_alert: false,
    }
}

#[test]
fn drafts_answer_as_go_does() {
    let Ok(url) = std::env::var("MIMIR_TEST_DATABASE_URL") else {
        eprintln!("MIMIR_TEST_DATABASE_URL is not set; skipping");
        return;
    };
    let _one_at_a_time = serial();
    let db = PgDb::connect(&url).unwrap();
    let suffix = id();
    let mut team = tables::Team {
        id: id(),
        name: format!("Drafts {suffix}"),
        create_time: at("2026-01-01T00:00:00Z"),
    };
    team.insert(&db).unwrap();
    let mut other = tables::Team {
        id: id(),
        name: format!("Others {suffix}"),
        create_time: at("2026-01-01T00:00:00Z"),
    };
    other.insert(&db).unwrap();
    let owner = user(&db, &team.id, &format!("owner-{suffix}@example.com"), 4, "");
    let (_, cookie) = session(&db, &owner);
    let as_owner = [("cookie", cookie.as_str()), ("user-agent", CHROME)];

    let mut table = dataset(&team.id, "churn", 1, "2026-03-01T00:00:00Z");
    table.rows = 7_500;
    table.insert(&db).unwrap();
    let mut words = dataset(&team.id, "words", 2, "2026-03-01T00:00:00Z");
    words.insert(&db).unwrap();
    let mut run = run_on(&team.id, &table.id, 3);
    run.insert(&db).unwrap();
    let mut text_run = run_on(&team.id, &words.id, 3);
    text_run.insert(&db).unwrap();

    let cols = serde_json::json!([
        {"name":"plan","kind":"category","values":["gold","silver"]},
        {"name":"age","kind":"number","fill":40.5},
        {"name":"note","kind":"text","dims":0},
    ]);
    let mut yes_no = model(&team.id, &run.id, &["no", "yes"], cols.clone());
    yes_no.insert(&db).unwrap();
    let mut groups = model(
        &team.id,
        &run.id,
        &["a", "b", "c"],
        serde_json::json!("not columns"),
    );
    groups.insert(&db).unwrap();
    let mut photo = model(
        &team.id,
        &run.id,
        &["a", "b"],
        serde_json::json!([{"name":"pic","kind":"photo"}]),
    );
    photo.insert(&db).unwrap();
    let mut no_run = model(&team.id, "", &[], cols.clone());
    no_run.insert(&db).unwrap();
    let mut gone_run = model(&team.id, &id(), &[], cols.clone());
    gone_run.insert(&db).unwrap();
    let mut text = model(&team.id, &text_run.id, &[], cols.clone());
    text.insert(&db).unwrap();
    let mut theirs = model(&other.id, &run.id, &[], cols);
    theirs.insert(&db).unwrap();

    let rust = server(url);
    let a = rust.addr;
    let draft = |id: &str| {
        call(
            a,
            "TemplateService/DraftTemplate",
            &format!(r#"{{"modelId":"{id}"}}"#),
            &as_owner,
        )
    };

    let (status, body) = draft(&yes_no.id);
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body,
        r#"{"template":{"name":"Churn","kind":"yes_no","rowsMin":"5000","columns":[{"name":"plan","kind":"category","examples":["gold"]},{"name":"age","kind":"number"},{"name":"note","kind":"text"},{"name":"churned","kind":"yesno"}]}}"#
    );
    // Columns that don't read fall back to the features, as numbers.
    let (status, body) = draft(&groups.id);
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body,
        r#"{"template":{"name":"Churn","kind":"group","rowsMin":"5000","columns":[{"name":"age","kind":"number"},{"name":"visits","kind":"number"},{"name":"churned","kind":"category"}]}}"#
    );
    for id in [&photo.id, &no_run.id, &gone_run.id, &text.id] {
        let (status, body) = draft(id);
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert!(
            body.contains("Only a model taught from a table can be saved as a template for now."),
            "{body}"
        );
    }
    for id in [
        theirs.id.as_str(),
        "nope",
        "01900000-0000-7000-8000-00000000ffff",
    ] {
        let (status, body) = draft(id);
        assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
        assert!(
            body.contains(&format!(r#"No model with id \"{id}\"."#)),
            "{body}"
        );
    }
}
