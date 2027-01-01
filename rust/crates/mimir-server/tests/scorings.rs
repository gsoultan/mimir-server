// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! ScoringService against a real database.
#![allow(clippy::unwrap_used, clippy::panic)]

mod common;
use base64::Engine as _;
use common::*;
use stormbreaker::driver::postgres::AsyncPgDb;

fn model(team: &str, name: &str, arch: &str, features: &[&str]) -> tables::MlModel {
    let now = at("2026-03-01T00:00:00Z");
    tables::MlModel {
        piece: 0,
        shown: 0,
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
fn scorings_are_listed_read_repeated_and_deleted() {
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

    // Newest first, each source.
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

#[test]
fn scorings_are_queued_cancelled_and_queued_again() {
    let url = url_of_test();
    if url.is_empty() {
        return;
    }
    let _one_at_a_time = serial();
    let db = PgDb::connect(&url).unwrap();
    let suffix = id();
    let mut home = tables::Team {
        id: id(),
        name: format!("Queued {suffix}"),
        create_time: at("2026-01-01T00:00:00Z"),
    };
    home.insert(&db).unwrap();
    let admin = user(&db, &home.id, &format!("sq-{suffix}@example.com"), 3, "");
    let editor = user(&db, &home.id, &format!("sqe-{suffix}@example.com"), 2, "");
    let viewer = user(&db, &home.id, &format!("sqv-{suffix}@example.com"), 1, "");
    tables::User::query()
        .filter(tables::User::ID.eq(editor.id.clone()))
        .update(&db, vec![tables::User::ALL_MODELS.set(true)])
        .unwrap();
    let cookies = [&admin, &editor, &viewer].map(|u| session(&db, u).1);
    let mut forest = model(&home.id, "forest", "table-forest", &["age"]);
    forest.insert(&db).unwrap();
    let mut photos = model(&home.id, "photos", "cnn", &[]);
    photos.insert(&db).unwrap();
    let mut churn = dataset(&home.id, "churn", 1, "2026-02-01T00:00:00Z");
    churn.insert(&db).unwrap();
    let sets = test_data().join("datasets");
    std::fs::create_dir_all(&sets).unwrap();
    std::fs::write(sets.join(format!("{}.csv", churn.id)), "age,left\n31,yes\n").unwrap();

    let rust = server(url.clone());
    let ask = |who: usize, method: &str, body: serde_json::Value| {
        let who = [("cookie", cookies[who].as_str()), ("user-agent", CHROME)];
        let path = format!("ScoringService/{method}");
        let (status, body) = call(rust.addr, &path, &body.to_string(), &who);
        (status, serde_json::from_str(&body).unwrap_or_default())
    };
    let refused = |who: usize, body: serde_json::Value| {
        let (status, v): (StatusCode, serde_json::Value) = ask(who, "CreateScoring", body);
        assert_ne!(status, StatusCode::OK, "{v}");
        v["message"].as_str().unwrap_or_default().to_owned()
    };
    let csv = |text: &str| base64::engine::general_purpose::STANDARD.encode(text);
    let of = |more: serde_json::Value| {
        let mut body = serde_json::json!({"modelId": forest.id});
        let more = more.as_object().unwrap().clone();
        body.as_object_mut().unwrap().extend(more);
        body
    };

    // What is said about rows that can't be answered.
    let one_way =
        "Give the rows one way: a CSV file, a database query, files in storage or a dataset.";
    assert_eq!(refused(0, of(serde_json::json!({}))), one_way);
    let two = serde_json::json!({"csv": csv("age\n1\n"), "datasetId": churn.id});
    assert_eq!(refused(0, of(two)), one_way);
    let other = serde_json::json!({"csv": csv("height\n1\n")});
    assert_eq!(
        refused(0, of(other)),
        "None of these columns is one forest reads. It reads age."
    );
    let again = serde_json::json!({"csv": csv("age\n1\n"), "repeatSeconds": "3600"});
    assert_eq!(
        refused(0, of(again)),
        "Only rows from a database or storage can be scored again on a schedule; an upload or a dataset stays the same."
    );
    let query = serde_json::json!({
        "query": "select 1", "connection": {"driver": "postgres", "dsn": "postgres://127.0.0.1/x"},
    });
    assert_eq!(refused(1, of(query)), "Only admins can connect a database.");
    let photo = serde_json::json!({"modelId": photos.id, "csv": csv("age\n1\n")});
    let why = refused(0, photo);
    assert!(why.starts_with("photos can't score a table: "), "{why}");
    let nobody = serde_json::json!({"modelId": id(), "csv": csv("age\n1\n")});
    assert_eq!(ask(0, "CreateScoring", nobody).0, StatusCode::NOT_FOUND);
    let viewed = of(serde_json::json!({"csv": csv("age\n1\n")}));
    assert_eq!(ask(2, "CreateScoring", viewed).0, StatusCode::FORBIDDEN);

    // An upload in a spreadsheet's way of writing waits for the runner.
    let (status, v) = ask(
        1,
        "CreateScoring",
        of(serde_json::json!({"csv": csv("age;city\n31;Bonn\n")})),
    );
    assert_eq!(status, StatusCode::OK, "{v}");
    let made = &v["scoring"];
    assert_eq!(made["name"], "forest on the uploaded file");
    assert_eq!(made["status"], "JOB_STATUS_QUEUED");
    assert_eq!(made["source"], "upload");
    let one = made["id"].as_str().unwrap().to_owned();
    let input = test_data().join("scorings").join(format!("{one}.in.csv"));
    assert_eq!(
        std::fs::read_to_string(&input).unwrap(),
        "age,city\n31,Bonn\n"
    );

    // The same rows from a dataset, under a name of their own.
    let named = serde_json::json!({"datasetId": churn.id, "name": " June "});
    let (status, v) = ask(1, "CreateScoring", of(named));
    assert_eq!(status, StatusCode::OK, "{v}");
    assert_eq!(v["scoring"]["name"], "June");
    assert_eq!(v["scoring"]["sourceDetail"], "churn");

    // Waiting already, then cancelled, then again.
    let by_id = serde_json::json!({"id": one});
    let (status, v) = ask(1, "RunScoring", by_id.clone());
    assert_eq!(status, StatusCode::BAD_REQUEST, "{v}");
    assert_eq!(v["message"], "This scoring is already waiting or running.");
    let (status, v) = ask(1, "CancelScoring", by_id.clone());
    assert_eq!(status, StatusCode::OK, "{v}");
    assert_eq!(v["scoring"]["status"], "JOB_STATUS_CANCELLED");
    let (_, v) = ask(1, "CancelScoring", by_id.clone());
    assert_eq!(v["message"], "This scoring isn't waiting or running.");
    let (status, v) = ask(1, "RunScoring", by_id.clone());
    assert_eq!(status, StatusCode::OK, "{v}");
    assert_eq!(v["scoring"]["status"], "JOB_STATUS_QUEUED");
    assert_eq!(
        ask(2, "CancelScoring", by_id.clone()).0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(ask(1, "CancelScoring", by_id).0, StatusCode::OK);

    let detail = |s: &str| (s.to_owned(), String::new());
    let name = "forest on the uploaded file";
    assert_eq!(audit(&db, &home.id, "scoring.run"), [detail(name)]);
    assert_eq!(
        audit(&db, &home.id, "scoring.cancelled"),
        [detail(name), detail(name)]
    );
    assert_eq!(
        audit(&db, &home.id, "scoring.created"),
        [
            (name.to_owned(), "the uploaded file with forest".to_owned()),
            ("June".to_owned(), "churn with forest".to_owned()),
        ]
    );
    tables::Scoring::query()
        .filter(tables::Scoring::MODEL_ID.eq(forest.id.clone()))
        .delete(&db)
        .unwrap();
}

#[test]
fn cancelling_a_repeating_scoring_ends_only_that_run() {
    let url = url_of_test();
    if url.is_empty() {
        return;
    }
    let _one_at_a_time = serial();
    let db = PgDb::connect(&url).unwrap();
    let home = team(&db, "Repeated");
    let admin = user(&db, &home.id, &format!("rp-{}@example.com", id()), 3, "");
    let (_, cookie) = session(&db, &admin);
    let mut forest = model(&home.id, "forest", "table-forest", &["age"]);
    forest.insert(&db).unwrap();
    let day = chrono::Duration::days(1);
    let waiting = |name: &str, repeat: i64, next: Option<DateTime<Utc>>| {
        let mut s = scoring(&home.id, &forest.id, name, 1);
        (s.repeat_seconds, s.next_run, s.end_time) = (repeat, next, None);
        s.insert(&db).unwrap();
        s.id
    };
    let row = |id: &str| {
        let found = tables::Scoring::find(&db, id.to_owned());
        found.unwrap().unwrap()
    };
    let rust = server(url.clone());
    // The scoring as the call gives it back, and its row.
    let cancel = |id: &str| {
        let body = format!(r#"{{"id":"{id}"}}"#);
        let who = [("cookie", cookie.as_str()), ("user-agent", CHROME)];
        let (status, body) = call(rust.addr, "ScoringService/CancelScoring", &body, &who);
        assert_eq!(status, StatusCode::OK, "{body}");
        let shown = json(&body)["scoring"].clone();
        assert_eq!(shown["status"], "JOB_STATUS_CANCELLED");
        (shown, row(id))
    };

    // Queued because it was due, which took its next run away; or one that
    // came due again while it ran.
    let past = Some(at("2026-03-01T00:00:00Z"));
    for (name, next) in [("nightly", None), ("late", past)] {
        let nightly = waiting(name, day.num_seconds(), next);
        let before = Utc::now();
        let (shown, kept) = cancel(&nightly);
        let next = kept.next_run.unwrap();
        let from = next - day;
        // The database keeps milliseconds.
        assert!(
            from > before - Duration::from_millis(1) && from <= Utc::now(),
            "{name}: {next}"
        );
        assert!(shown["nextRunTime"].is_string(), "{shown}");
        // Then it is queued again, and not before.
        kinetio::Runtime::new().unwrap().block_on(async {
            let pg = AsyncPgDb::connect(&url).await.unwrap();
            let soon = next - Duration::from_secs(1);
            scorings::queue::queue_due(&pg, soon).await.unwrap();
            assert_eq!(row(&nightly).status, 5, "{name}");
            scorings::queue::queue_due(&pg, next).await.unwrap();
            assert_eq!(row(&nightly).status, 1, "{name}");
        });
    }

    // Run by hand before its time: that time stays.
    let ahead = Some(at("2100-03-01T00:00:00Z"));
    let early = waiting("early", day.num_seconds(), ahead);
    assert_eq!(cancel(&early).1.next_run, ahead);
    // One that doesn't repeat has no next run.
    assert_eq!(cancel(&waiting("once", 0, None)).1.next_run, None);
    tables::Scoring::query()
        .filter(tables::Scoring::MODEL_ID.eq(forest.id.clone()))
        .delete(&db)
        .unwrap();
}
