// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! BenchmarkService against a real database, as the Go server answers.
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
fn benchmarks_are_made_read_and_deleted_as_go_does() {
    let Ok(url) = std::env::var("MIMIR_TEST_DATABASE_URL") else {
        eprintln!("MIMIR_TEST_DATABASE_URL is not set; skipping");
        return;
    };
    let _one_at_a_time = serial();
    let db = PgDb::connect(&url).unwrap();
    let suffix = id();
    let mut home = tables::Team {
        id: id(),
        name: format!("Benchmarks {suffix}"),
        create_time: at("2026-01-01T00:00:00Z"),
    };
    home.insert(&db).unwrap();
    let admin = user(&db, &home.id, &format!("bm-{suffix}@example.com"), 3, "");
    let viewer = user(&db, &home.id, &format!("bmv-{suffix}@example.com"), 1, "");
    let (_, cookie) = session(&db, &admin);
    let (_, seen) = session(&db, &viewer);
    let mut churn = dataset(&home.id, "churn", 1, "2026-02-01T00:00:00Z");
    churn.insert(&db).unwrap();
    let mut text = dataset(&home.id, "notes", 2, "2026-02-02T00:00:00Z");
    text.insert(&db).unwrap();
    let dir = test_data().join("datasets");
    std::fs::create_dir_all(&dir).unwrap();
    let mut table = String::from("\u{feff} age , plan ,churned\n");
    for i in 0..23 {
        table.push_str(&format!(
            "{},\"gold, {i}\",{}\n",
            20 + i,
            ["yes", "no"][i % 2]
        ));
    }
    std::fs::write(dir.join(format!("{}.csv", churn.id)), &table).unwrap();
    let mut small = dataset(&home.id, "small", 1, "2026-02-03T00:00:00Z");
    small.insert(&db).unwrap();
    std::fs::write(
        dir.join(format!("{}.csv", small.id)),
        "age,churned\n1,yes\n2,no\n3,yes\n4,no\n5,yes\n6,no\n7,yes\n8,no\n9,yes\n10,no\n",
    )
    .unwrap();
    let mut fits = model(&home.id, "forest", "table-forest", &["age", "plan"]);
    fits.insert(&db).unwrap();
    let mut misses = model(&home.id, "other", "table-forest", &["age", "income"]);
    misses.insert(&db).unwrap();

    let rust = server(url.clone());
    let a = rust.addr;
    let as_admin = [("cookie", cookie.as_str()), ("user-agent", CHROME)];
    let as_viewer = [("cookie", seen.as_str()), ("user-agent", CHROME)];
    let create = |body: String| call(a, "BenchmarkService/CreateBenchmark", &body, &as_admin);

    let (status, body) = create(format!(
        r#"{{"name":"  held out ","description":" a fifth ","datasetId":"{}"}}"#,
        churn.id
    ));
    assert_eq!(status, StatusCode::OK, "{body}");
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    let b = &v["benchmark"];
    assert_eq!(b["name"], "held out");
    assert_eq!(b["description"], "a fifth");
    assert_eq!(b["datasetName"], "churn");
    assert_eq!(b["target"], "churned");
    assert_eq!(b["kind"], "class");
    assert_eq!(b["rows"], "4");
    assert_eq!(b["metric"], "right answers");
    assert_eq!(b["createdBy"], admin.email.as_str());
    let bench = b["id"].as_str().unwrap().to_owned();
    // The held-out rows, written as Go's csv.Writer writes them.
    let frozen =
        std::fs::read_to_string(test_data().join("benchmarks").join(format!("{bench}.csv")))
            .unwrap();
    let lines: Vec<&str> = frozen.lines().collect();
    assert_eq!(lines.len(), 5, "{frozen}");
    assert_eq!(lines[0], "age,plan,churned");
    assert!(lines[1].contains(",\"gold, "), "{frozen}");
    assert_eq!(
        audit(&db, &home.id, "benchmark.created"),
        [("held out".to_owned(), "4 rows from churn".to_owned())]
    );

    for (body, code, message) in [
        (
            format!(r#"{{"name":"b","datasetId":"{}","share":0.6}}"#, churn.id),
            StatusCode::BAD_REQUEST,
            "Keep between 5% and 50% of the rows aside.",
        ),
        (
            format!(r#"{{"name":"b","datasetId":"{}","share":0.05}}"#, small.id),
            StatusCode::BAD_REQUEST,
            "too few rows to keep any aside",
        ),
        (
            format!(r#"{{"name":"b","datasetId":"{}"}}"#, text.id),
            StatusCode::BAD_REQUEST,
            "Benchmarks are made from a table dataset for now; notes isn't one.",
        ),
        (
            format!(r#"{{"datasetId":"{}"}}"#, churn.id),
            StatusCode::BAD_REQUEST,
            "Give the benchmark a name of up to 100 characters.",
        ),
        (
            format!(
                r#"{{"name":"b","description":"{}","datasetId":"{}"}}"#,
                "é".repeat(501),
                churn.id
            ),
            StatusCode::BAD_REQUEST,
            "Descriptions can be at most 500 characters of text.",
        ),
        (
            r#"{"name":"b","datasetId":"nope"}"#.to_owned(),
            StatusCode::NOT_FOUND,
            "No such dataset.",
        ),
    ] {
        let (status, got) = create(body);
        assert_eq!(status, code, "{got}");
        assert!(got.contains(message), "{got}");
    }

    // Read: the model that fits is a candidate, the other isn't.
    let get = |who: &[(&str, &str)], id: &str| {
        call(
            a,
            "BenchmarkService/GetBenchmark",
            &format!(r#"{{"id":"{id}"}}"#),
            who,
        )
    };
    let (status, body) = get(&as_admin, &bench);
    assert_eq!(status, StatusCode::OK, "{body}");
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["candidates"].as_array().unwrap().len(), 1, "{body}");
    assert_eq!(v["candidates"][0]["modelName"], "forest");
    assert!(v.get("scores").is_none(), "{body}");
    let (status, body) = get(&as_viewer, &bench);
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");

    // A score: ranked, and the leader shows in the list.
    let mut score = tables::BenchmarkScore {
        id: id(),
        create_time: at("2026-03-02T00:00:00Z"),
        benchmark_id: bench.clone(),
        model_id: fits.id.clone(),
        weights_sha: "abc".into(),
        status: 3,
        error: String::new(),
        report: serde_json::json!({
            "kind": "class", "examples": 4, "accuracy": 0.45893719806763283,
            "classes": [{"label": "no", "support": 1}, {"label": "yes", "support": 3}],
        }),
        headline: 0.45893719806763283,
        scored_at: Some(at("2026-03-02T00:00:01Z")),
    };
    score.insert(&db).unwrap();
    let (status, body) = get(&as_admin, &bench);
    assert_eq!(status, StatusCode::OK, "{body}");
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert!(v.get("candidates").is_none(), "{body}");
    assert_eq!(v["scores"][0]["rank"], 1, "{body}");
    assert_eq!(v["scores"][0]["modelName"], "forest");
    // Read exactly, as Go's encoding/json reads it.
    assert!(body.contains(r#""accuracy":0.45893719806763283"#), "{body}");
    assert_eq!(v["benchmark"]["leaderName"], "forest");
    assert_eq!(v["benchmark"]["metric"], "right answers");
    let (status, body) = call(a, "BenchmarkService/ListBenchmarks", "{}", &as_admin);
    assert_eq!(status, StatusCode::OK, "{body}");
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["benchmarks"][0]["scored"], 1, "{body}");
    assert_eq!(v["benchmarks"][0]["leaderHeadline"], 0.45893719806763283);

    // Another team sees nothing; deleting removes the row and the file.
    let mut away = tables::Team {
        id: id(),
        name: format!("Away {suffix}"),
        create_time: at("2026-01-01T00:00:00Z"),
    };
    away.insert(&db).unwrap();
    let stranger = user(&db, &away.id, &format!("bmx-{suffix}@example.com"), 3, "");
    let (_, theirs) = session(&db, &stranger);
    let as_stranger = [("cookie", theirs.as_str()), ("user-agent", CHROME)];
    let (status, body) = get(&as_stranger, &bench);
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert!(body.contains("No such benchmark."), "{body}");
    let delete = |who: &[(&str, &str)]| {
        call(
            a,
            "BenchmarkService/DeleteBenchmark",
            &format!(r#"{{"id":"{bench}"}}"#),
            who,
        )
    };
    assert_eq!(delete(&as_stranger).0, StatusCode::NOT_FOUND);
    assert_eq!(delete(&as_viewer).0, StatusCode::FORBIDDEN);
    let (status, body) = delete(&as_admin);
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(!test_data()
        .join("benchmarks")
        .join(format!("{bench}.csv"))
        .exists());
    assert_eq!(delete(&as_admin).0, StatusCode::NOT_FOUND);
    assert_eq!(
        audit(&db, &home.id, "benchmark.deleted"),
        [("held out".to_owned(), String::new())]
    );
}
