// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The dataset calls served here beyond listing and paging: fixing a
//! table's rows, the rows a finding picks, test queries, where models'
//! data came from and what a history's examples were made from.

#![allow(clippy::unwrap_used, clippy::panic)]

mod common;
use common::*;

use serde_json::{json, Value};

fn team(db: &PgDb, name: &str) -> tables::Team {
    let mut t = tables::Team {
        id: id(),
        name: format!("{name} {}", id()),
        create_time: at("2026-01-01T00:00:00Z"),
    };
    t.insert(db).unwrap();
    t
}

fn audit_of(db: &PgDb, team: &str, action: &str) -> Vec<tables::AuditEvent> {
    tables::AuditEvent::query()
        .filter(tables::AuditEvent::TEAM_ID.eq(Some(team.to_owned())))
        .filter(tables::AuditEvent::ACTION.eq(action.to_owned()))
        .all(db)
        .unwrap()
}

fn clean_up(db: &PgDb, team: &tables::Team) {
    tables::Dataset::query()
        .filter(tables::Dataset::TEAM_ID.eq(Some(team.id.clone())))
        .delete(db)
        .unwrap();
    tables::User::query()
        .filter(tables::User::TEAM_ID.eq(Some(team.id.clone())))
        .delete(db)
        .unwrap();
    tables::AuditEvent::query()
        .filter(tables::AuditEvent::TEAM_ID.eq(Some(team.id.clone())))
        .delete(db)
        .unwrap();
    team.clone().delete(db).unwrap();
}

fn model(team: &str, name: &str) -> tables::MlModel {
    tables::MlModel {
        id: id(),
        name: name.into(),
        description: String::new(),
        architecture: "table-forest".into(),
        size_bytes: 10,
        sha256: "0".repeat(64),
        create_time: at("2026-03-01T00:00:00Z"),
        update_time: at("2026-03-01T00:00:00Z"),
        input_shape: vec![1],
        labels: vec![],
        features: vec![],
        job_id: String::new(),
        accuracy: 0.0,
        team_id: Some(team.into()),
        worker_id: String::new(),
        columns: json!([]),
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

fn forecast(team: &str) -> tables::VisitForecast {
    tables::VisitForecast {
        id: id(),
        create_time: at("2026-03-01T00:00:00Z"),
        name: "visits".into(),
        team_id: Some(team.into()),
        driver: "postgres".into(),
        dsn: String::new(),
        orders_query: " select * from orders ".into(),
        visits_query: String::new(),
        findings: json!({}),
        chance_job_id: String::new(),
        amount_job_id: String::new(),
        chance_model_id: String::new(),
        amount_model_id: String::new(),
        error: String::new(),
        created_by: String::new(),
        taught_at: None,
        teaches: 0,
        repeat_seconds: 0,
        next_run: None,
        history_months: 0,
        proof: json!({}),
        connection_id: String::new(),
        promos_query: String::new(),
        days_off_query: "select day from holidays".into(),
        question: String::new(),
        recent_days: 0,
        longer_days: 0,
        average_days: 0,
        ahead_days: 0,
        spec: json!({}),
    }
}

#[test]
fn tables_are_fixed_as_go_fixes_them() {
    let Ok(url) = std::env::var("MIMIR_TEST_DATABASE_URL") else {
        eprintln!("MIMIR_TEST_DATABASE_URL is not set; skipping");
        return;
    };
    let _one_at_a_time = serial();
    let db = PgDb::connect(&url).unwrap();
    let home = team(&db, "Fixes");
    let admin = user(&db, &home.id, &format!("fix-{}@example.com", id()), 3, "");
    let (_, cookie) = session(&db, &admin);
    let dir = test_data().join("datasets");
    std::fs::create_dir_all(&dir).unwrap();

    // Twelve rows: a code for "no value", a repeated row and a city
    // written three ways.
    let raw = "city,n,churned\n\
        Jakarta,1,yes\njakarta,2,no\nJAKARTA ,-999,yes\nBandung,3,no\n\
        Bandung,4,yes\nSurabaya,5,no\nSurabaya,6,yes\nMedan,7,no\n\
        Medan,8,yes\nBogor,9,no\nBogor,10,yes\nBogor,10,yes\n";
    let mut churn = dataset(&home.id, "churn", 1, "2026-02-01T00:00:00Z");
    churn.columns = json!([]);
    churn.insert(&db).unwrap();
    let file = dir.join(format!("{}.csv", churn.id));
    let kept = dir.join(format!("{}.before-fixes.csv", churn.id));
    std::fs::write(&file, raw).unwrap();
    let mut text = dataset(&home.id, "notes", 5, "2026-02-02T00:00:00Z");
    text.insert(&db).unwrap();
    let mut version = dataset(&home.id, "churn", 1, "2026-02-03T00:00:00Z");
    version.version_of = churn.id.clone();
    version.insert(&db).unwrap();
    let mut history = dataset(&home.id, "visits", 1, "2026-02-04T00:00:00Z");
    history.forecast_id = id();
    history.insert(&db).unwrap();
    let mut lost = dataset(&home.id, "lost", 1, "2026-02-05T00:00:00Z");
    lost.insert(&db).unwrap();

    let rust = server(url.clone());
    let a = rust.addr;
    let as_admin = [("cookie", cookie.as_str()), ("user-agent", CHROME)];
    let fix = |id: &str, fixes: Value| {
        call(
            a,
            "DatasetService/FixDataset",
            &json!({"id": id, "fixes": fixes}).to_string(),
            &as_admin,
        )
    };

    let (status, body) = fix(
        &churn.id,
        json!([
            {"kind": " code ", "column": "n", "values": [" -999 ", ""]},
            {"kind": "duplicates"},
            {"kind": "spellings", "column": "city"},
        ]),
    );
    assert_eq!(status, StatusCode::OK, "{body}");
    let v: Value = serde_json::from_str(&body).unwrap();
    let d = &v["dataset"];
    assert_eq!(d["rows"], "11", "{body}");
    assert_eq!(
        d["fixes"],
        json!([
            {"kind": "code", "column": "n", "values": ["-999"], "changed": "1"},
            {"kind": "duplicates", "changed": "1"},
            {"kind": "spellings", "column": "city", "changed": "2"},
        ])
    );
    // The tie between three spellings goes to the one that sorts first.
    assert_eq!(d["features"][0], "city=JAKARTA");
    assert_eq!(d["features"].as_array().unwrap().last().unwrap(), "n");
    assert_eq!(d["labels"], json!(["no", "yes"]));
    let fixed = std::fs::read_to_string(&file).unwrap();
    assert!(
        fixed.starts_with("city,n,churned\nJAKARTA ,1,yes\nJAKARTA ,2,no\nJAKARTA ,,yes\n"),
        "{fixed}"
    );
    assert_eq!(d["sizeBytes"], fixed.len().to_string());
    assert_eq!(std::fs::read_to_string(&kept).unwrap(), raw);
    let row = tables::Dataset::find(&db, churn.id.clone())
        .unwrap()
        .unwrap();
    assert_eq!(row.rows, 11);
    assert_eq!(row.fixes.as_array().unwrap().len(), 3);
    assert_eq!(row.columns.as_array().unwrap().len(), 2);
    let events = audit_of(&db, &home.id, "dataset.fix");
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].target, "churn");
    assert_eq!(
        events[0].detail,
        "code n, duplicates, spellings city; 11 rows"
    );

    // Fixes are made on the rows as they came: one left out is taken back.
    let (status, body) = fix(&churn.id, json!([{"kind": "drop", "column": "city"}]));
    assert_eq!(status, StatusCode::OK, "{body}");
    let v: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["dataset"]["rows"], "12");
    assert_eq!(v["dataset"]["features"], json!(["n"]));
    assert!(std::fs::read_to_string(&file)
        .unwrap()
        .starts_with("n,churned\n1,yes\n2,no\n-999,yes\n"));
    let (status, body) = fix(&churn.id, json!([]));
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), raw);
    assert!(!kept.exists());
    let events = audit_of(&db, &home.id, "dataset.fix");
    assert!(events
        .iter()
        .any(|e| e.detail == "every fix taken back; 12 rows"));

    // What can't be fixed says why, as Go says it.
    let bad = |id: &str, fixes: Value, code: StatusCode, msg: &str| {
        let (status, body) = fix(id, fixes);
        assert_eq!(status, code, "{body}");
        let v: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["message"], msg, "{body}");
    };
    bad(
        &text.id,
        json!([]),
        StatusCode::BAD_REQUEST,
        "Only the rows of a table can be fixed here.",
    );
    bad(
        &version.id,
        json!([]),
        StatusCode::BAD_REQUEST,
        "These are the rows a training run learned from, kept as they were. Fix the dataset they are a version of instead.",
    );
    bad(
        &history.id,
        json!([]),
        StatusCode::BAD_REQUEST,
        "mimir builds these rows from a history each time it learns, so fix the history's own files instead.",
    );
    let many: Vec<Value> = (0..51).map(|_| json!({"kind": "duplicates"})).collect();
    bad(
        &churn.id,
        Value::from(many),
        StatusCode::BAD_REQUEST,
        "A dataset keeps at most 50 fixes.",
    );
    bad(
        &churn.id,
        json!([{"kind": "fill", "column": "nope"}]),
        StatusCode::BAD_REQUEST,
        "There's no \"nope\" column.",
    );
    bad(
        &churn.id,
        json!([{"kind": "drop", "column": "churned"}]),
        StatusCode::BAD_REQUEST,
        "Churned is the answer, so it can't be left out.",
    );
    bad(
        &churn.id,
        json!([{"kind": "code", "column": "n", "values": ["x"]}]),
        StatusCode::BAD_REQUEST,
        "\"x\" isn't a number.",
    );
    bad(
        &churn.id,
        json!([{"kind": "drop", "column": "n"}, {"kind": "drop", "column": "city"}]),
        StatusCode::BAD_REQUEST,
        "a table needs at least one column to read and one answer column",
    );
    bad(
        &lost.id,
        json!([]),
        StatusCode::INTERNAL_SERVER_ERROR,
        "Something went wrong on the server. Please try again.",
    );
    bad("nope", json!([]), StatusCode::NOT_FOUND, "No such dataset.");

    // The rows behind a finding, a page at a time.
    let rows = |m: Value, offset: i64| {
        call(
            a,
            "DatasetService/ListDatasetRows",
            &json!({"id": churn.id, "match": m, "offset": offset, "limit": 2}).to_string(),
            &as_admin,
        )
    };
    let (status, body) = rows(json!({"finding": "variants", "column": "city"}), 1);
    assert_eq!(status, StatusCode::OK, "{body}");
    let v: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["total"], "3");
    assert_eq!(v["columns"], json!(["city", "n", "churned"]));
    assert_eq!(
        v["rows"],
        json!([{"values": ["jakarta", "2", "no"]}, {"values": ["JAKARTA", "-999", "yes"]}])
    );
    let (status, body) = rows(
        json!({"finding": "code", "column": "n", "values": ["-999"]}),
        0,
    );
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains(r#""total":"1""#), "{body}");
    let (status, body) = rows(json!({"finding": "duplicates"}), 5);
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, r#"{"columns":["city","n","churned"],"total":"1"}"#);
    let (status, body) = rows(json!({"finding": "outliers", "column": "n"}), 0);
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(
        body.contains(r#"Mimir can't pick the rows for \"outliers\"."#),
        "{body}"
    );
    let (status, body) = rows(json!({"finding": "empty", "column": "nope"}), 0);
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(body.contains(r#"There's no \"nope\" column."#), "{body}");

    clean_up(&db, &home);
    for p in [&file, &kept] {
        let _ = std::fs::remove_file(p);
    }
}

#[test]
fn queries_are_tested_and_histories_shown_as_go_does() {
    let Ok(url) = std::env::var("MIMIR_TEST_DATABASE_URL") else {
        eprintln!("MIMIR_TEST_DATABASE_URL is not set; skipping");
        return;
    };
    let _one_at_a_time = serial();
    let db = PgDb::connect(&url).unwrap();
    let home = team(&db, "Queries");
    let admin = user(&db, &home.id, &format!("q-{}@example.com", id()), 3, "");
    let (_, cookie) = session(&db, &admin);
    let viewer = user(&db, &home.id, &format!("qv-{}@example.com", id()), 1, "");
    let (_, viewer_cookie) = session(&db, &viewer);

    let rust = server(url.clone());
    let a = rust.addr;
    let as_admin = [("cookie", cookie.as_str()), ("user-agent", CHROME)];
    let as_viewer = [("cookie", viewer_cookie.as_str()), ("user-agent", CHROME)];
    let test = |conn: Value, query: &str| {
        call(
            a,
            "DatasetService/TestQuery",
            &json!({"connection": conn, "query": query}).to_string(),
            &as_admin,
        )
    };

    // Another database on the same server may be read.
    let other = with_database(&url, "postgres");
    let (status, body) = test(
        json!({"driver": "postgres", "dsn": other}),
        " select n, n % 2 as odd from generate_series(1, 7) n ",
    );
    assert_eq!(status, StatusCode::OK, "{body}");
    let v: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["columns"], json!(["n", "odd"]));
    assert_eq!(v["rows"], "7");
    assert_eq!(v["sample"].as_array().unwrap().len(), 5);
    assert_eq!(v["sample"][0], json!({"values": ["1", "1"]}));
    let (status, body) = test(json!({"driver": "postgres", "dsn": other}), "select 1");
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(body.contains("at least two columns"), "{body}");
    let (status, body) = test(json!({"driver": "postgres", "dsn": url}), "select 1, 2");
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    let (status, body) = test(json!({"driver": "postgres", "dsn": ""}), "select 1, 2");
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    let (status, body) = test(json!({"connectionId": id()}), "select 1, 2");
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    // A viewer may not query, and sees no model data.
    let (status, _) = call(a, "DatasetService/TestQuery", "{}", &as_viewer);
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, body) = call(a, "DatasetService/ListModelData", "{}", &as_admin);
    assert_eq!((status, body.as_str()), (StatusCode::OK, "{}"));

    // A history's examples name the forecast's model and queries.
    let model = model(&home.id, "visit chance");
    model.clone().insert(&db).unwrap();
    let mut fc = forecast(&home.id);
    fc.chance_model_id = model.id.clone();
    fc.clone().insert(&db).unwrap();
    let mut history = dataset(&home.id, "visits", 1, "2026-02-04T00:00:00Z");
    history.forecast_id = fc.id.clone();
    history.insert(&db).unwrap();
    let (status, body) = call(
        a,
        "DatasetService/GetDataset",
        &json!({"id": history.id}).to_string(),
        &as_admin,
    );
    assert_eq!(status, StatusCode::OK, "{body}");
    let v: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["dataset"]["origin"], "history");
    assert_eq!(v["madeFromDriver"], "postgres", "{body}");
    assert_eq!(
        v["madeFromQueries"],
        json!([
            {"what": "orders", "query": "select * from orders"},
            {"what": "days_off", "query": "select day from holidays"},
        ])
    );
    assert_eq!(v["historyModelId"], model.id.as_str(), "{body}");
    assert_eq!(v["historyModelName"], "visit chance", "{body}");
    // A forecast that reads a history names its logs.
    fc.spec = json!({"logs": [{"name": "store_visits", "query": " select * from v "}], "details": {"query": "select 1"}});
    tables::VisitForecast::query()
        .filter(tables::VisitForecast::ID.eq(fc.id.clone()))
        .update(&db, vec![tables::VisitForecast::SPEC.set(fc.spec.clone())])
        .unwrap();
    let (_, body) = call(
        a,
        "DatasetService/GetDataset",
        &json!({"id": history.id}).to_string(),
        &as_admin,
    );
    let v: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(
        v["madeFromQueries"],
        json!([
            {"what": "history", "name": "store visits", "query": "select * from v"},
            {"what": "details", "query": "select 1"},
        ]),
        "{body}"
    );
    model.delete(&db).unwrap();
    fc.delete(&db).unwrap();
    clean_up(&db, &home);
}

#[test]
fn tables_are_profiled_as_go_profiles_them() {
    let Ok(url) = std::env::var("MIMIR_TEST_DATABASE_URL") else {
        eprintln!("MIMIR_TEST_DATABASE_URL is not set; skipping");
        return;
    };
    let _one_at_a_time = serial();
    let db = PgDb::connect(&url).unwrap();
    let home = team(&db, "Profiles");
    let admin = user(&db, &home.id, &format!("prof-{}@example.com", id()), 3, "");
    let (_, cookie) = session(&db, &admin);
    let dir = test_data().join("datasets");
    std::fs::create_dir_all(&dir).unwrap();

    let raw = "city,n,churned\n\
        Jakarta,1,yes\njakarta,2,no\nJAKARTA ,-999,yes\nBandung,3,no\n\
        Bandung,4,yes\nSurabaya,5,no\nSurabaya,6,yes\nMedan,7,no\n\
        Medan,8,yes\nBogor,9,no\nBogor,10,yes\nBogor,10,yes\n";
    let mut churn = dataset(&home.id, "churn", 1, "2026-02-01T00:00:00Z");
    churn.target = "churned".into();
    churn.insert(&db).unwrap();
    std::fs::write(dir.join(format!("{}.csv", churn.id)), raw).unwrap();
    let mut text = dataset(&home.id, "notes", 5, "2026-02-02T00:00:00Z");
    text.insert(&db).unwrap();
    let mut photos = dataset(&home.id, "shop", 4, "2026-02-03T00:00:00Z");
    photos.target = "churned".into();
    photos.insert(&db).unwrap();
    let zip = zipped(&[("shop/photos/1.jpg", "x"), ("shop/data.csv", raw)]);
    std::fs::write(dir.join(format!("{}.zip", photos.id)), zip).unwrap();
    let mut lost = dataset(&home.id, "lost", 1, "2026-02-05T00:00:00Z");
    lost.insert(&db).unwrap();

    let rust = server(url.clone());
    let a = rust.addr;
    let as_admin = [("cookie", cookie.as_str()), ("user-agent", CHROME)];
    let profile = |id: &str| {
        call(
            a,
            "DatasetService/ProfileDataset",
            &json!({ "id": id }).to_string(),
            &as_admin,
        )
    };

    let (status, body) = profile(&churn.id);
    assert_eq!(status, StatusCode::OK, "{body}");
    let v: Value = serde_json::from_str(&body).unwrap();
    let p = &v["profile"];
    assert_eq!(p["rows"], "12", "{body}");
    assert_eq!(p["duplicates"], "1", "{body}");
    assert_eq!(p["shape"], "DATA_SHAPE_TABLE");
    assert_eq!(p["columns"][2]["role"], "answer");
    assert_eq!(p["answer"]["column"], "churned");
    assert_eq!(p["answer"]["focus"], "yes");
    let codes: Vec<&str> = p["findings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["code"].as_str().unwrap())
        .collect();
    assert_eq!(codes, ["duplicates", "variants"], "{body}");
    assert_eq!(
        p["findings"][1]["values"],
        json!(["JAKARTA", "Jakarta", "jakarta"])
    );

    let (status, body) = profile(&text.id);
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, "{}");
    let (status, body) = profile(&lost.id);
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert!(
        body.contains("The rows of lost are missing from the server."),
        "{body}"
    );
    // The table beside photos is profiled as any other.
    let (status, body) = profile(&photos.id);
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(profile(&churn.id).1, body);
    let (status, _) = profile(&id());
    assert_eq!(status, StatusCode::NOT_FOUND);

    // An upload is tidied first: semicolons, and 1.250 read as 1250.
    let data = |req: Value| call(a, "DatasetService/ProfileData", &req.to_string(), &as_admin);
    use base64::Engine;
    let csv = "harga;kota\n1.250;Jakarta\n2.500;Bandung\n3.750;Jakarta\n";
    let b64 = base64::engine::general_purpose::STANDARD.encode(csv);
    let (status, body) = data(json!({ "csv": b64, "answer": " kota " }));
    assert_eq!(status, StatusCode::OK, "{body}");
    let v: Value = serde_json::from_str(&body).unwrap();
    let p = &v["profile"];
    assert_eq!(p["rows"], "3", "{body}");
    assert_eq!(p["columns"][0]["kind"], "number");
    assert_eq!(p["columns"][0]["max"], 3750.0);
    assert_eq!(p["columns"][1]["role"], "answer");
    assert_eq!(p["findings"][0]["code"], "read_thousands", "{body}");
    assert_eq!(p["findings"][0]["values"], json!(["1.250", "1250"]));

    let (status, body) = data(json!({}));
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(
        body.contains("Give a table to look at: a CSV file or a query."),
        "{body}"
    );
    let (status, body) =
        data(json!({ "csv": base64::engine::general_purpose::STANDARD.encode("\"a\nb") }));
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(
        body.contains("The rows couldn't be read: record on line 1; parse error on line 2, column 2: extraneous or missing \\\" in quoted-field"),
        "{body}"
    );
    let (status, body) = data(json!({ "query": "select 1" }));
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(body.contains("Pick the database to read from."), "{body}");

    clean_up(&db, &home);
}

#[test]
fn tables_are_created_checked_and_refreshed_as_go_does() {
    let Ok(url) = std::env::var("MIMIR_TEST_DATABASE_URL") else {
        eprintln!("MIMIR_TEST_DATABASE_URL is not set; skipping");
        return;
    };
    let _one_at_a_time = serial();
    let db = PgDb::connect(&url).unwrap();
    let home = team(&db, "Creates");
    let admin = user(&db, &home.id, &format!("make-{}@example.com", id()), 3, "");
    let (_, cookie) = session(&db, &admin);
    let dir = test_data().join("datasets");
    std::fs::create_dir_all(&dir).unwrap();
    let rust = server(url.clone());
    let a = rust.addr;
    let as_admin = [("cookie", cookie.as_str()), ("user-agent", CHROME)];
    let create = |req: Value| {
        call(
            a,
            "DatasetService/CreateDataset",
            &req.to_string(),
            &as_admin,
        )
    };
    let check = |req: Value| {
        call(
            a,
            "DatasetService/CheckDataset",
            &req.to_string(),
            &as_admin,
        )
    };
    let refresh = |id: &str| {
        call(
            a,
            "DatasetService/RefreshDataset",
            &json!({ "id": id }).to_string(),
            &as_admin,
        )
    };
    use base64::Engine;
    let b64 = |s: &str| base64::engine::general_purpose::STANDARD.encode(s);

    // A semicolon table is tidied, stored with commas, checked and pictured.
    let mut csv =
        String::from("Weight (kg);distance_km;destination;fragile;cash_on_delivery;carrier\n");
    for i in 0..30 {
        csv.push_str(&format!(
            "{},{};{};{};{};{};{}\n",
            1 + i % 7,
            i % 10,
            10 + (i * 37) % 400,
            ["Jakarta", "Bandung", "Medan"][i % 3],
            ["yes", "no"][i % 2],
            ["no", "yes", "no"][i % 3],
            ["JNE", "SiCepat", "J&T"][(i * 7) % 3],
        ));
    }
    let (status, body) = create(json!({
        "name": "  shipments ", "kind": "DATASET_KIND_TABLE", "csv": b64(&csv), "target": " carrier "
    }));
    assert_eq!(status, StatusCode::OK, "{body}");
    let v: Value = serde_json::from_str(&body).unwrap();
    let d = &v["dataset"];
    assert_eq!(d["name"], "shipments");
    assert_eq!(d["kind"], "DATASET_KIND_TABLE");
    assert_eq!(d["rows"], "30", "{body}");
    assert_eq!(d["target"], "carrier");
    assert_eq!(v["check"]["answerColumn"], "carrier", "{body}");
    assert_eq!(v["check"]["rows"], "30");
    assert_eq!(v["check"]["pictures"]["rows"], "30", "{body}");
    let ship = d["id"].as_str().unwrap().to_owned();
    let stored = std::fs::read_to_string(dir.join(format!("{ship}.csv"))).unwrap();
    assert!(stored.starts_with("Weight (kg),distance_km,"), "{stored}");
    assert!(stored.contains("\n1.0,10,Jakarta,yes,no,JNE\n"), "{stored}");
    let row = tables::Dataset::query()
        .filter(tables::Dataset::ID.eq(ship.clone()))
        .first(&db)
        .unwrap()
        .unwrap();
    assert_eq!(row.team_id.as_deref(), Some(home.id.as_str()));
    assert_eq!(row.size_bytes, stored.len() as i64);
    assert_eq!(row.labels, ["J&T", "JNE", "SiCepat"]);
    assert_eq!(row.fixes, json!([]));
    assert_eq!(row.sample, json!({}));
    let made = audit_of(&db, &home.id, "dataset.create");
    assert_eq!(made.len(), 1);
    assert_eq!(made[0].target, "shipments");
    assert_eq!(made[0].detail, "30 rows");

    // The built-in digits have no file.
    let (status, body) = create(json!({ "name": "digits", "kind": "DATASET_KIND_MNIST" }));
    assert_eq!(status, StatusCode::OK, "{body}");
    let v: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["dataset"]["rows"], "60000");
    assert_eq!(v["dataset"]["inputShape"], json!(["1", "28", "28"]));
    assert_eq!(v["dataset"]["labels"].as_array().unwrap().len(), 10);
    assert!(v.get("check").is_none(), "{body}");
    let digits = v["dataset"]["id"].as_str().unwrap().to_owned();
    assert!(!dir.join(format!("{digits}.csv")).exists());

    for (req, want) in [
        (json!({ "name": " ", "kind": "DATASET_KIND_TABLE" }), "Give the dataset a name of up to 100 characters."),
        (json!({ "name": "x", "kind": "DATASET_KIND_TABLE" }), "The file is empty. Upload a CSV with a header row."),
        (json!({ "name": "x" }), "Choose a table (CSV), photos or sounds (ZIP), writing for a language model (text or JSON Lines) or the built-in handwritten digits."),
        (json!({ "name": "x", "templateId": "nope" }), "There's no template called \\\"nope\\\"."),
        (json!({ "name": "x", "templateId": id() }), "There's no template called"),
        (json!({ "name": "x", "example": true }), "Pick a template to use its example data."),
        (json!({ "name": "x", "kind": "DATASET_KIND_TABLE", "csv": b64("a,b\n1,2\n") }), "at least 10 rows with an answer are needed to learn anything"),
        (json!({ "name": "x", "kind": "DATASET_KIND_TABLE", "query": "select 1" }), "choose postgres or mysql"),
        (json!({ "name": "x", "kind": "DATASET_KIND_TABLE", "connection": {} }), "choose postgres or mysql"),
        (json!({ "name": "x", "kind": "DATASET_KIND_TABLE", "query": "select 1", "connection": {"driver": "sqlite", "dsn": "/srv/x.db"} }), "SQLite databases can't be read by this server."),
        (json!({ "name": "x", "query": "select 1" }), "A query gives a table; choose the table kind."),
        (json!({ "name": "x", "kind": "DATASET_KIND_PHOTOS", "archive": b64("PK") }), "that isn't a ZIP file"),
        (json!({ "name": "x", "kind": "DATASET_KIND_SOUNDS" }), "The file is empty. Upload a ZIP with one folder of WAV sounds per answer."),
        (json!({ "name": "x", "kind": "DATASET_KIND_BOXES", "archive": b64("PK") }), "that isn't a ZIP file"),
        (json!({ "name": "x", "kind": "DATASET_KIND_TEXT" }), "The file is empty."),
    ] {
        let (status, body) = create(req.clone());
        assert_eq!(status, StatusCode::BAD_REQUEST, "{req}: {body}");
        assert!(body.contains(want), "{req}: {body}");
    }
    assert_eq!(audit_of(&db, &home.id, "dataset.create").len(), 2);

    // Checked again against a template, and kept.
    let (status, body) = check(json!({ "datasetId": ship, "templateId": "best-carrier" }));
    assert_eq!(status, StatusCode::OK, "{body}");
    let v: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["check"]["answerColumn"], "carrier", "{body}");
    assert_eq!(v["check"]["columns"][0]["name"], "weight_kg", "{body}");
    assert_eq!(v["check"]["columns"][0]["found"], "Weight (kg)", "{body}");
    assert!(audit_of(&db, &home.id, "dataset.columns").is_empty());
    let (status, body) = check(json!({ "datasetId": ship, "dateColumn": " carrier " }));
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(body.contains("carrier is the answer the model learns, so it can't also say when each row happened. Pick another column."), "{body}");
    let (status, body) = check(json!({
        "datasetId": ship, "templateId": "best-carrier", "apply": true, "dateColumn": "",
        "match": { "carrier": "destination" }
    }));
    assert_eq!(status, StatusCode::OK, "{body}");
    let v: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["dataset"]["target"], "destination", "{body}");
    let row = tables::Dataset::query()
        .filter(tables::Dataset::ID.eq(ship.clone()))
        .first(&db)
        .unwrap()
        .unwrap();
    assert_eq!(row.target, "destination");
    assert_eq!(row.labels, ["Bandung", "Jakarta", "Medan"]);
    let kept = audit_of(&db, &home.id, "dataset.columns");
    assert_eq!(kept.len(), 1);
    assert_eq!(
        kept[0].detail,
        "answer: destination, when each row happened: picked by mimir"
    );

    let (status, body) = check(json!({ "datasetId": digits }));
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(
        body.contains("The built-in handwritten digits are ready as they are."),
        "{body}"
    );
    let mut boxes = dataset(&home.id, "shop", 7, "2026-02-03T00:00:00Z");
    boxes.insert(&db).unwrap();
    std::fs::write(dir.join(format!("{}.csv", boxes.id)), "PK").unwrap();
    let (status, body) = check(json!({ "datasetId": boxes.id }));
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(body.contains("that isn't a ZIP file"), "{body}");
    let (status, body) = check(json!({ "datasetId": ship, "templateId": "nope" }));
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(body.contains("There's no template called"), "{body}");
    let (status, _) = check(json!({ "datasetId": id() }));
    assert_eq!(status, StatusCode::NOT_FOUND);
    // Go has no check for writing: applying one keeps an empty description.
    let mut text = dataset(&home.id, "notes", 5, "2026-02-02T00:00:00Z");
    text.insert(&db).unwrap();
    std::fs::write(dir.join(format!("{}.csv", text.id)), "some words").unwrap();
    let (status, body) = check(json!({ "datasetId": text.id, "apply": true }));
    assert_eq!(status, StatusCode::OK, "{body}");
    let v: Value = serde_json::from_str(&body).unwrap();
    assert!(v.get("check").is_none(), "{body}");
    assert!(v["dataset"].get("rows").is_none(), "{body}");

    // Refreshing: only rows from somewhere can be fetched again.
    let (status, body) = refresh(&ship);
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(body.contains(r#""code":"failed_precondition""#), "{body}");
    assert!(
        body.contains("These examples were uploaded, so there's nothing to fetch again."),
        "{body}"
    );
    let mut version = dataset(&home.id, "v1", 1, "2026-02-04T00:00:00Z");
    version.version_of = ship.clone();
    version.insert(&db).unwrap();
    let (status, body) = refresh(&version.id);
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(
        body.contains("Refresh the dataset they are a version of instead."),
        "{body}"
    );
    let mut queried = dataset(&home.id, "q", 1, "2026-02-04T00:00:00Z");
    queried.driver = "postgres".into();
    queried.insert(&db).unwrap();
    let (status, body) = refresh(&queried.id);
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(
        body.contains(
            "The query didn't give usable rows: dbsource: bad query: the connection is empty"
        ),
        "{body}"
    );
    let (status, _) = refresh(&id());
    assert_eq!(status, StatusCode::NOT_FOUND);

    for f in [&ship, &text.id] {
        let _ = std::fs::remove_file(dir.join(format!("{f}.csv")));
    }
    clean_up(&db, &home);
}

/// A ZIP of small files.
fn zipped(files: &[(&str, &str)]) -> Vec<u8> {
    let mut zip = mimir_server::templates::zip::Writer::new();
    for (name, body) in files {
        zip.add(name, 0, body.as_bytes(), body.as_bytes());
    }
    zip.finish()
}

/// ZIPs of photos and sounds: kept as they came, or with the table beside
/// the photos in plain form, and read again from there.
#[test]
fn zips_are_created_shown_and_checked_as_go_does() {
    let Ok(url) = std::env::var("MIMIR_TEST_DATABASE_URL") else {
        eprintln!("MIMIR_TEST_DATABASE_URL is not set; skipping");
        return;
    };
    let _one_at_a_time = serial();
    let db = PgDb::connect(&url).unwrap();
    let home = team(&db, "Zips");
    let admin = user(&db, &home.id, &format!("zips-{}@example.com", id()), 3, "");
    let (_, cookie) = session(&db, &admin);
    let dir = test_data().join("datasets");
    let rust = server(url.clone());
    let as_admin = [("cookie", cookie.as_str()), ("user-agent", CHROME)];
    let ask = |what: &str, req: Value| -> Value {
        let path = format!("DatasetService/{what}");
        let (status, body) = call(rust.addr, &path, &req.to_string(), &as_admin);
        assert_eq!(status, StatusCode::OK, "{what} {req}: {body}");
        serde_json::from_str(&body).unwrap()
    };
    use base64::Engine;
    let b64 = |b: &[u8]| base64::engine::general_purpose::STANDARD.encode(b);

    let names: Vec<String> = (0..12).map(|i| format!("photos/{i}.jpg")).collect();
    let mut table = "photo;city;price\n".to_owned();
    for i in 0..13 {
        let city = ["Bandung", "Medan"][i % 2];
        table.push_str(&format!("photos/{i}.jpg;{city};{}.500\n", 10 + i * 7 % 5));
    }
    let mut all: Vec<(&str, &str)> = names.iter().map(|n| (n.as_str(), "x")).collect();
    all.push(("data.csv", &table));
    let shop = json!({
        "name": "shop", "kind": "DATASET_KIND_PHOTO_TABLE", "target": "price",
        "archive": b64(&zipped(&all)),
    });
    let made = ask("CreateDataset", shop);
    let d = &made["dataset"];
    assert_eq!(d["rows"], "12", "{made}");
    assert_eq!(d["skipped"], "1", "{made}");
    assert_eq!(made["check"]["rows"], "12", "{made}");
    let shop = d["id"].as_str().unwrap().to_owned();
    let kept = dir.join(format!("{shop}.zip"));
    assert!(!dir.join(format!("{shop}.csv")).exists());
    let size = std::fs::metadata(&kept).unwrap().len();
    assert_eq!(d["sizeBytes"], size.to_string());
    let shown = ask("GetDataset", json!({ "id": shop }));
    let sample = shown["sample"].as_array().unwrap();
    assert_eq!(sample.len(), 6, "{shown}");
    // Semicolons and thousands are put in plain form when it comes in.
    assert_eq!(
        sample[1]["values"],
        json!(["photos/0.jpg", "Bandung", "10500"])
    );
    let page = ask("ListDatasetRows", json!({ "id": shop, "offset": 12 }));
    assert_eq!(page["total"], "13", "{page}");
    assert_eq!(page["rows"].as_array().unwrap().len(), 1, "{page}");
    let other = json!({ "datasetId": shop, "templateId": "listing-photo-check" });
    assert_eq!(ask("CheckDataset", other)["check"]["verdict"], "bad");
    let again = ask("CheckDataset", json!({ "datasetId": shop, "apply": true }));
    assert_eq!(again["dataset"]["rows"], "12", "{again}");
    assert_eq!(again["dataset"]["target"], "price", "{again}");

    let sounds: Vec<String> = (0..30)
        .map(|i| format!("{}/{i}.wav", ["hum", "click"][i % 2]))
        .collect();
    let all: Vec<(&str, &str)> = sounds.iter().map(|n| (n.as_str(), "x")).collect();
    let made = ask(
        "CreateDataset",
        json!({ "name": "machines", "kind": "DATASET_KIND_SOUNDS", "archive": b64(&zipped(&all)) }),
    );
    let heard = made["dataset"]["id"].as_str().unwrap().to_owned();
    assert_eq!(made["dataset"]["labels"], json!(["click", "hum"]), "{made}");
    assert_eq!(made["dataset"]["inputShape"], json!(["16000"]), "{made}");
    let looked = ask("CheckDataset", json!({ "datasetId": heard }));
    assert_eq!(looked["check"], made["check"]);
    assert_eq!(ask("ListDatasetRows", json!({ "id": heard })), json!({}));

    // A template's example is made here too, of whatever kind it is.
    for (template, kind, end) in [
        ("best-carrier", "DATASET_KIND_TABLE", "csv"),
        ("surface-defect", "DATASET_KIND_PHOTOS", "zip"),
    ] {
        let made = ask(
            "CreateDataset",
            json!({ "name": "example", "example": true, "templateId": template }),
        );
        assert_eq!(made["dataset"]["kind"], kind, "{template}");
        let id = made["dataset"]["id"].as_str().unwrap();
        let path = dir.join(format!("{id}.{end}"));
        assert!(path.exists(), "{template}");
        ask("DeleteDataset", json!({ "id": id }));
        assert!(!path.exists(), "{template}");
    }
    for id in [&shop, &heard] {
        ask("DeleteDataset", json!({ "id": id }));
    }
    assert!(!kept.exists());
    clean_up(&db, &home);
}
