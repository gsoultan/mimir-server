// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! ScoringService against a real database, as the Go server answers.
#![allow(clippy::unwrap_used, clippy::panic)]

mod common;
use common::*;

fn model(team: &str, name: &str, arch: &str, features: &[&str]) -> tables::MlModel {
    let now = at("2026-03-01T00:00:00Z");
    tables::MlModel {
        id: id(),
        name: name.into(),
        description: String::new(),
        architecture: arch.into(),
        size_bytes: 10,
        sha256: "0".repeat(64),
        create_time: now,
        update_time: now,
        input_shape: vec![],
        labels: vec!["no".into(), "yes".into()],
        features: features.iter().map(|f| (*f).to_owned()).collect(),
        job_id: String::new(),
        accuracy: 0.0,
        team_id: Some(team.into()),
        worker_id: String::new(),
        columns: serde_json::json!([]),
        instructions: String::new(),
        temperature: 0.0,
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

fn scoring(team: &str, model: &str, name: &str, status: i32) -> tables::Scoring {
    tables::Scoring {
        id: id(),
        create_time: at("2026-03-01T00:00:00Z"),
        name: name.into(),
        team_id: Some(team.into()),
        model_id: model.into(),
        dataset_id: String::new(),
        driver: String::new(),
        dsn: String::new(),
        source_query: String::new(),
        status,
        error: String::new(),
        rows: 2,
        done: 2,
        failed: 0,
        columns: vec!["age".into(), "predicted".into()],
        result_bytes: 30,
        version_id: String::new(),
        created_by: "a@example.com".into(),
        start_time: Some(at("2026-03-01T00:00:01Z")),
        end_time: Some(at("2026-03-01T00:00:02Z")),
        repeat_seconds: 0,
        next_run: None,
        runs: 1,
        connection_id: String::new(),
    }
}

fn audit(db: &PgDb, team: &str, action: &str) -> Vec<(String, String)> {
    tables::AuditEvent::query()
        .filter(tables::AuditEvent::TEAM_ID.eq(Some(team.to_owned())))
        .filter(tables::AuditEvent::ACTION.eq(action.to_owned()))
        .order_by(tables::AuditEvent::ID.asc())
        .all(db)
        .unwrap()
        .into_iter()
        .map(|e| (e.target, e.detail))
        .collect()
}

#[test]
fn scorings_are_listed_read_repeated_and_deleted_as_go_does() {
    let Ok(url) = std::env::var("MIMIR_TEST_DATABASE_URL") else {
        eprintln!("MIMIR_TEST_DATABASE_URL is not set; skipping");
        return;
    };
    let _one_at_a_time = serial();
    let db = PgDb::connect(&url).unwrap();
    let suffix = id();
    let mut home = tables::Team {
        id: id(),
        name: format!("Scorings {suffix}"),
        create_time: at("2026-01-01T00:00:00Z"),
    };
    home.insert(&db).unwrap();
    let admin = user(&db, &home.id, &format!("sc-{suffix}@example.com"), 3, "");
    let viewer = user(&db, &home.id, &format!("scv-{suffix}@example.com"), 1, "");
    let (_, cookie) = session(&db, &admin);
    let (_, seen) = session(&db, &viewer);
    let mut forest = model(&home.id, "forest", "table-forest", &["age"]);
    forest.insert(&db).unwrap();
    let mut churn = dataset(&home.id, "churn", 1, "2026-02-01T00:00:00Z");
    churn.insert(&db).unwrap();

    let mut upload = scoring(&home.id, &forest.id, "uploaded", 3);
    upload.insert(&db).unwrap();
    let mut from_db = scoring(&home.id, &forest.id, "from db", 3);
    from_db.create_time = at("2026-03-02T00:00:00Z");
    from_db.driver = "postgres".into();
    from_db.source_query = "select 1".into();
    from_db.dsn = SecretBox::new(&KEY)
        .seal(
            "postgres://u:p@db.example.com/shop",
            &format!("scorings.dsn:{}", from_db.id),
        )
        .unwrap();
    from_db.insert(&db).unwrap();
    let mut gone = scoring(&home.id, &forest.id, "of a dataset", 3);
    gone.create_time = at("2026-03-03T00:00:00Z");
    gone.dataset_id = id();
    gone.insert(&db).unwrap();
    let mut of_churn = scoring(&home.id, &forest.id, "of churn", 2);
    of_churn.create_time = at("2026-03-04T00:00:00Z");
    of_churn.dataset_id = churn.id.clone();
    of_churn.insert(&db).unwrap();
    let dir = test_data().join("scorings");
    std::fs::create_dir_all(&dir).unwrap();
    let result = dir.join(format!("{}.csv", upload.id));
    std::fs::write(&result, "age,predicted\n31,yes\n\"4\"\"5\",no\n").unwrap();
    std::fs::write(dir.join(format!("{}.in.csv", upload.id)), "age\n31\n45\n").unwrap();

    let rust = server(url.clone());
    let a = rust.addr;
    let as_admin = [("cookie", cookie.as_str()), ("user-agent", CHROME)];
    let as_viewer = [("cookie", seen.as_str()), ("user-agent", CHROME)];
    let ask = |who: &[(&str, &str)], method: &str, body: String| {
        call(a, &format!("ScoringService/{method}"), &body, who)
    };

    // Newest first, each source said as Go says it.
    let (status, body) = ask(&as_admin, "ListScorings", "{}".into());
    assert_eq!(status, StatusCode::OK, "{body}");
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    let got: Vec<(&str, &str, &str)> = v["scorings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| {
            (
                s["name"].as_str().unwrap(),
                s["source"].as_str().unwrap(),
                s["sourceDetail"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        got,
        [
            ("of churn", "dataset", "churn"),
            ("of a dataset", "dataset", "a deleted dataset"),
            ("from db", "database", "postgres"),
            ("uploaded", "upload", "an uploaded file"),
        ]
    );
    assert_eq!(v["scorings"][0]["modelName"], "forest");
    assert_eq!(v["scorings"][0]["status"], "JOB_STATUS_RUNNING");
    let (status, body) = ask(
        &as_admin,
        "ListScorings",
        format!(r#"{{"modelId":"{}"}}"#, id()),
    );
    assert_eq!((status, body.as_str()), (StatusCode::OK, "{}"));
    let (status, _) = ask(&as_viewer, "ListScorings", "{}".into());
    assert_eq!(status, StatusCode::FORBIDDEN);

    // One, with the first rows of its results.
    let (status, body) = ask(
        &as_admin,
        "GetScoring",
        format!(r#"{{"id":"{}"}}"#, upload.id),
    );
    assert_eq!(status, StatusCode::OK, "{body}");
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(
        v["sample"],
        serde_json::json!([{"values": ["31", "yes"]}, {"values": ["4\"5", "no"]}])
    );
    let (status, body) = ask(&as_admin, "GetScoring", r#"{"id":"nope"}"#.into());
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert!(body.contains("No such scoring."), "{body}");

    // Again on a schedule: only rows that change, from an hour to 30 days.
    let repeat = |id: &str, seconds: i64| {
        ask(
            &as_admin,
            "SetScoringRepeat",
            format!(r#"{{"id":"{id}","repeatSeconds":"{seconds}"}}"#),
        )
    };
    let (status, body) = repeat(&upload.id, 3600);
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(
        body.contains("Only rows from a database or storage can be scored again on a schedule."),
        "{body}"
    );
    for seconds in [3599, 30 * 86400 + 1] {
        let (status, body) = repeat(&from_db.id, seconds);
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert!(
            body.contains("Score again every hour at most often, and at least every 30 days."),
            "{body}"
        );
    }
    let (status, body) = repeat(&from_db.id, 90061);
    assert_eq!(status, StatusCode::OK, "{body}");
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["scoring"]["repeatSeconds"], "90061");
    assert!(v["scoring"]["nextRunTime"].is_string(), "{body}");
    let row = tables::Scoring::query()
        .filter(tables::Scoring::ID.eq(from_db.id.clone()))
        .first(&db)
        .unwrap()
        .unwrap();
    assert_eq!(row.repeat_seconds, 90061);
    assert!(row.next_run.is_some());
    let (status, body) = repeat(&from_db.id, 0);
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(!body.contains("nextRunTime"), "{body}");
    assert_eq!(
        audit(&db, &home.id, "scoring.repeat"),
        [
            ("from db".to_owned(), "every 25h1m1s".to_owned()),
            ("from db".to_owned(), "stopped".to_owned()),
        ]
    );

    // Deleting: not while it runs, and its files go with it.
    let delete =
        |who: &[(&str, &str)], id: &str| ask(who, "DeleteScoring", format!(r#"{{"id":"{id}"}}"#));
    let (status, body) = delete(&as_admin, &of_churn.id);
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(
        body.contains("Cancel this scoring before deleting it."),
        "{body}"
    );
    assert_eq!(delete(&as_viewer, &upload.id).0, StatusCode::FORBIDDEN);
    let (status, body) = delete(&as_admin, &upload.id);
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(!result.exists());
    assert!(!dir.join(format!("{}.in.csv", upload.id)).exists());
    assert_eq!(delete(&as_admin, &upload.id).0, StatusCode::NOT_FOUND);
    assert_eq!(
        audit(&db, &home.id, "scoring.deleted"),
        [("uploaded".to_owned(), String::new())]
    );
}
