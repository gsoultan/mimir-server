// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The dataset calls served here beyond listing and paging: fixing a
//! table's rows, and what becomes of its files when that is broken off, the
//! rows a finding picks, test queries, where models' data came from and what a
//! history's examples were made from.

#![allow(clippy::unwrap_used, clippy::panic)]

mod common;

use std::cell::Cell;

use common::leaving::{answered, leave_everywhere};
use common::*;
use kinetio_http::Method;

use mimir_runtime::Map;
use mimir_server::datasets::keep;
use serde_json::{json, Value};
use stormbreaker::driver::postgres::AsyncPgDb;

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
        piece: 0,
        shown: 0,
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

/// A saved PostgreSQL connection; returns its id.
fn connection(db: &PgDb, team: &str, name: &str) -> String {
    let id = id();
    let sealed = SecretBox::new(&KEY).seal("pw", &format!("connections.secret:{id}"));
    let mut saved = tables::Connection {
        id: id.clone(),
        create_time: at("2026-01-02T00:00:00Z"),
        name: name.into(),
        team_id: Some(team.into()),
        kind: "postgres".into(),
        settings: json!({"host": "db.example.com", "database": "shop", "user": "reader"}),
        secret: sealed.unwrap(),
        check_time: None,
        check_ok: false,
        check_message: String::new(),
        created_by: String::new(),
    };
    saved.insert(db).unwrap();
    id
}

#[test]
fn tables_are_fixed() {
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
    let mut birds = dataset(&home.id, "birds", 6, "2026-02-02T00:00:00Z");
    birds.insert(&db).unwrap();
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

    // What can't be fixed says why.
    let bad = |id: &str, fixes: Value, code: StatusCode, msg: &str| {
        let (status, body) = fix(id, fixes);
        assert_eq!(status, code, "{body}");
        let v: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["message"], msg, "{body}");
    };
    bad(
        &birds.id,
        json!([]),
        StatusCode::BAD_REQUEST,
        "Only the rows of a table or the writing of a text can be fixed here.",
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
fn queries_are_tested_and_histories_shown() {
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
fn tables_are_profiled() {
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
    let mut birds = dataset(&home.id, "birds", 6, "2026-02-02T00:00:00Z");
    birds.insert(&db).unwrap();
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

    let (status, body) = profile(&birds.id);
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
fn tables_are_created_checked_and_refreshed() {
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
    std::fs::write(dir.join(format!("{}.zip", boxes.id)), "PK").unwrap();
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
fn zips_are_created_shown_and_checked() {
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
    // Only photos are looked through for ones in the wrong folder.
    let looked = json!({ "id": heard }).to_string();
    let (status, body) = call(
        rust.addr,
        "DatasetService/FindMisplaced",
        &looked,
        &as_admin,
    );
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(body.contains("Only photos can be"), "{body}");
    let (status, body) = call(rust.addr, "DatasetService/SortMedia", &looked, &as_admin);
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(body.contains("Only photos can be sorted"), "{body}");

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

/// A photo of one colour.
fn photo(rgb: [u8; 3]) -> Vec<u8> {
    let mut out = std::io::Cursor::new(Vec::new());
    image::RgbImage::from_pixel(64, 48, image::Rgb(rgb))
        .write_to(&mut out, image::ImageFormat::Png)
        .unwrap();
    out.into_inner()
}

/// A photo of a few soft spots, others for each `seed`, and `light` as bright.
fn spots(seed: u32, light: f32, size: u32) -> Vec<u8> {
    let mut n = seed.wrapping_mul(2_654_435_761).max(1);
    let mut next = || {
        n ^= n << 13;
        n ^= n >> 17;
        n ^= n << 5;
        (n % 1000) as f32 / 1000.0
    };
    let spots: Vec<[f32; 4]> = (0..14)
        .map(|_| [next(), next(), 0.05 + next() * 0.1, next() * 180.0 - 90.0])
        .collect();
    let dot = |x: u32, y: u32| {
        let (x, y) = (x as f32 / size as f32, y as f32 / size as f32);
        let of = |[sx, sy, wide, much]: &[f32; 4]| {
            much * (-((x - sx).powi(2) + (y - sy).powi(2)) / (wide * wide)).exp()
        };
        let v = (120.0 + spots.iter().map(of).sum::<f32>()) * light;
        image::Rgb([v.clamp(0.0, 255.0) as u8; 3])
    };
    let mut out = std::io::Cursor::new(Vec::new());
    image::RgbImage::from_fn(size, size, dot)
        .write_to(&mut out, image::ImageFormat::Png)
        .unwrap();
    out.into_inner()
}

/// A photo saved twice, or smaller, or darker, is found, and the best of each
/// is kept when the copies are left out.
#[test]
fn photos_that_look_the_same_are_found() {
    let url = url_of_test();
    if url.is_empty() {
        eprintln!("MIMIR_TEST_DATABASE_URL is not set; skipping");
        return;
    }
    let _one_at_a_time = serial();
    let db = PgDb::connect(&url).unwrap();
    let home = Passing::new(&db, "Alike");
    let admin = user(&db, &home.id, &format!("al-{}@example.com", id()), 3, "");
    let (_, cookie) = session(&db, &admin);
    let rust = server(url.clone());
    let as_admin = [("cookie", cookie.as_str()), ("user-agent", CHROME)];
    let send = |what: &str, req: Value| -> (StatusCode, Value) {
        let path = format!("DatasetService/{what}");
        let (status, body) = call(rust.addr, &path, &req.to_string(), &as_admin);
        (status, serde_json::from_str(&body).unwrap())
    };
    let ask = |what: &str, req: Value| -> Value {
        let (status, body) = send(what, req);
        assert_eq!(status, StatusCode::OK, "{what}: {body}");
        body
    };
    use base64::Engine;
    let b64 = |b: &[u8]| base64::engine::general_purpose::STANDARD.encode(b);

    let mut zip = mimir_server::templates::zip::Writer::new();
    let mut add = |name: &str, body: &[u8]| zip.add(name, 0, body, body);
    for i in 0..20 {
        add(&format!("cat/{i:02}.png"), &spots(i + 1, 1.0, 96));
        add(&format!("dog/{i:02}.png"), &spots(i + 101, 1.0, 96));
    }
    add("cat/again.png", &spots(3, 1.0, 96));
    add("cat/small.png", &spots(3, 1.0, 48));
    add("dog/dark.png", &spots(104, 0.8, 64));
    // One that is a cat there and a dog here.
    add("dog/who.png", &spots(7, 0.9, 64));
    add("dog/broken.jpg", b"not a photo");
    let made = ask(
        "CreateDataset",
        json!({ "name": "pets", "kind": "DATASET_KIND_PHOTOS", "archive": b64(&zip.finish()) }),
    );
    let pets = made["dataset"]["id"].as_str().unwrap().to_owned();

    let found = ask("FindAlike", json!({ "id": pets }));
    assert_eq!(
        [
            &found["total"],
            &found["apart"],
            &found["copies"],
            &found["photos"]
        ],
        [&json!("3"), &json!("1"), &json!("3"), &json!("45")],
        "{found}"
    );
    let names = |group: &Value| -> Vec<String> {
        let media = group["media"].as_array().unwrap().iter();
        media
            .map(|m| m["name"].as_str().unwrap().to_owned())
            .collect()
    };
    let groups = found["groups"].as_array().unwrap();
    // The one under two answers comes first, and the largest file of each.
    assert_eq!(names(&groups[0]), ["cat/06.png", "dog/who.png"]);
    assert_eq!(
        (&groups[0]["apart"], &groups[1]["apart"]),
        (&json!(true), &Value::Null)
    );
    assert_eq!(
        names(&groups[1]),
        ["cat/02.png", "cat/again.png", "cat/small.png"]
    );
    assert_eq!(names(&groups[2]), ["dog/03.png", "dog/dark.png"]);
    assert!(groups[2]["media"][1]["preview"]
        .as_str()
        .unwrap()
        .starts_with("/9j/"));
    let second = ask("FindAlike", json!({ "id": pets, "offset": 1, "limit": 1 }));
    assert_eq!(second["groups"].as_array().unwrap().len(), 1);
    assert_eq!(second["groups"][0]["count"], "3");

    // The copies under one answer go; the one under two is for people to say.
    let out = ask(
        "MoveMedia",
        json!({ "id": pets, "copies": true, "leaveOut": true }),
    );
    assert_eq!(out["folders"], json!(["cat", "cat", "dog"]), "{out}");
    assert_eq!(out["dataset"]["rows"], "42", "{out}");
    let left = ask("FindAlike", json!({ "id": pets }));
    assert_eq!(
        (&left["total"], &left["copies"]),
        (&json!("1"), &Value::Null)
    );
    let (status, body) = send(
        "MoveMedia",
        json!({ "id": pets, "copies": true, "leaveOut": true }),
    );
    assert_ne!(status, StatusCode::OK);
    assert_eq!(body["message"], "Pick at least one photo.");
    ask(
        "MoveMedia",
        json!({ "id": pets, "names": out["names"], "putBack": true }),
    );
    assert_eq!(ask("FindAlike", json!({ "id": pets }))["copies"], "3");
    ask("DeleteDataset", json!({ "id": pets }));
}

/// What is wrong with the writing for a language model is found and shown, put
/// right and taken back.
#[test]
fn writing_is_looked_through_and_fixed() {
    let url = url_of_test();
    if url.is_empty() {
        eprintln!("MIMIR_TEST_DATABASE_URL is not set; skipping");
        return;
    }
    let _one_at_a_time = serial();
    let db = PgDb::connect(&url).unwrap();
    let home = Passing::new(&db, "Writing");
    let admin = user(&db, &home.id, &format!("wr-{}@example.com", id()), 3, "");
    let (_, cookie) = session(&db, &admin);
    let rust = server(url.clone());
    let as_admin = [("cookie", cookie.as_str()), ("user-agent", CHROME)];
    let send = |what: &str, req: Value| -> (StatusCode, Value) {
        let path = format!("DatasetService/{what}");
        let (status, body) = call(rust.addr, &path, &req.to_string(), &as_admin);
        (status, serde_json::from_str(&body).unwrap())
    };
    let ask = |what: &str, req: Value| -> Value {
        let (status, body) = send(what, req);
        assert_eq!(status, StatusCode::OK, "{what}: {body}");
        body
    };
    use base64::Engine;
    let b64 = |b: &[u8]| base64::engine::general_purpose::STANDARD.encode(b);

    let said = [
        r#"{"prompt": "Are you open?", "completion": "Until nine. Or ask shop@mimir.shop."}"#,
        r#"{"prompt": "Are you open?", "completion": "Until nine. Or ask shop@mimir.shop."}"#,
        r#"{"prompt": "Are you open?", "completion": "No."}"#,
        r#"{"prompt": "I am at 0812-3456-7890.", "completion": "Thank you, we will call."}"#,
        r#"{"prompt": "Where are you?", "completion": "Ask shop@mimir.shop."}"#,
        r#"{"prompt": "What is new?", "completion": "Ask shop@mimir.shop."}"#,
        r#"{"prompt": "Who are you?", "completion": "Ask shop@mimir.shop."}"#,
    ];
    let create = |name: &str, text: &str| {
        let text = b64(text.as_bytes());
        let req = json!({ "name": name, "kind": "DATASET_KIND_TEXT", "text": text });
        let made = ask("CreateDataset", req);
        made["dataset"]["id"].as_str().unwrap().to_owned()
    };
    let id = create("answers", &said.join("\n"));
    let profile = ask("ProfileDataset", json!({ "id": id }))["profile"].clone();
    assert_eq!(
        profile,
        json!({
            "rows": "7",
            "read": "7",
            "findings": [
                { "code": "private", "level": "bad", "count": "1", "total": "7", "values": ["phone"] },
                { "code": "clashes", "level": "warn", "count": "1", "total": "7", "a": 1 },
                { "code": "repeats", "level": "bad", "count": "1", "total": "7" },
                { "code": "own", "level": "info", "count": "5", "total": "7", "values": ["shop@mimir.shop"] },
            ],
            "text": { "prompts": "7", "words": "44", "usualWords": "2", "longestWords": "5" },
        })
    );

    // All of them, or those behind something that was found.
    let all = ask(
        "ListDatasetRows",
        json!({ "id": id, "limit": 1, "offset": 3 }),
    );
    assert_eq!(all["total"], "7");
    assert_eq!(
        all["examples"],
        json!([{ "place": "4", "question": "I am at 0812-3456-7890.", "answer": "Thank you, we will call.", "times": "1" }])
    );
    assert!(all["text"].as_str().unwrap().starts_with(said[0]));
    let behind = |finding: &str| {
        let of = json!({ "id": id, "match": { "finding": finding } });
        ask("ListDatasetRows", of)["examples"].clone()
    };
    let open = "Until nine. Or ask shop@mimir.shop.";
    assert_eq!(
        behind("clashes"),
        json!([
            { "place": "1", "question": "Are you open?", "answer": open, "times": "2" },
            { "place": "3", "question": "Are you open?", "answer": "No.", "times": "1", "goes": true },
        ])
    );
    assert_eq!(behind("private")[0]["details"], json!(["0812-3456-7890"]));
    let (status, why) = send(
        "ListDatasetRows",
        json!({ "id": id, "match": { "finding": "empty" } }),
    );
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        why["message"],
        "Mimir can't pick the examples for \"empty\"."
    );

    // The first fixes are made in the order that suits them.
    let fix = |kinds: &[&str]| {
        let fixes: Vec<Value> = kinds.iter().map(|k| json!({ "kind": k })).collect();
        ask("FixDataset", json!({ "id": id, "fixes": fixes }))["dataset"].clone()
    };
    let fixed = fix(&["private", "repeats", "clashes"]);
    assert_eq!(fixed["rows"], "5");
    assert_eq!(
        fixed["fixes"],
        json!([
            { "kind": "clashes", "changed": "1" },
            { "kind": "repeats", "changed": "1" },
            { "kind": "private", "changed": "1", "values": ["shop@mimir.shop"] },
        ])
    );
    let now = ask("ListDatasetRows", json!({ "id": id }));
    assert_eq!(
        now["text"],
        format!(
            "{}\n{}\n{}\n",
            said[0],
            r#"{"prompt":"I am at [phone].","completion":"Thank you, we will call."}"#,
            said[4..].join("\n")
        )
    );
    let left = ask("ProfileDataset", json!({ "id": id }))["profile"]["findings"].clone();
    assert_eq!(left[0], json!({ "code": "ok", "level": "ok" }));
    let fixed = fix(&["clashes", "own"])["fixes"][1].clone();
    assert_eq!(
        fixed,
        json!({ "kind": "own", "changed": "5", "values": ["shop@mimir.shop"] })
    );

    // What isn't a fix for writing changes nothing.
    let (status, why) = send(
        "FixDataset",
        json!({ "id": id, "fixes": [{ "kind": "drop", "column": "prompt" }] }),
    );
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(why["message"], "Mimir doesn't know the fix \"drop\".");

    // Taken back, it is as it came.
    assert_eq!(fix(&["repeats"])["rows"], "6");
    let back = fix(&[]);
    assert_eq!((&back["rows"], &back["fixes"]), (&json!("7"), &Value::Null));
    let now = ask("ListDatasetRows", json!({ "id": id }));
    assert_eq!(now["text"], said.join("\n"));

    // Nothing is left of a file of nothing but the same.
    let plain = create("notes", "Just a few words.");
    let profile = ask("ProfileDataset", json!({ "id": plain }))["profile"].clone();
    assert_eq!(
        profile["text"],
        json!({ "plain": true, "passages": "1", "words": "4", "usualWords": "4", "longestWords": "4" })
    );
}

/// Photos in the wrong folder are moved, left out and put back, and the
/// dataset teaches what its folders hold then.
#[test]
fn photos_are_shown_and_moved() {
    let url = url_of_test();
    if url.is_empty() {
        eprintln!("MIMIR_TEST_DATABASE_URL is not set; skipping");
        return;
    }
    let _one_at_a_time = serial();
    let db = PgDb::connect(&url).unwrap();
    let home = Passing::new(&db, "Folders");
    let admin = user(&db, &home.id, &format!("fo-{}@example.com", id()), 3, "");
    let (_, cookie) = session(&db, &admin);
    let rust = server(url.clone());
    let as_admin = [("cookie", cookie.as_str()), ("user-agent", CHROME)];
    let send = |what: &str, req: Value| -> (StatusCode, Value) {
        let path = format!("DatasetService/{what}");
        let (status, body) = call(rust.addr, &path, &req.to_string(), &as_admin);
        (status, serde_json::from_str(&body).unwrap())
    };
    let ask = |what: &str, req: Value| -> Value {
        let (status, body) = send(what, req);
        assert_eq!(status, StatusCode::OK, "{what}: {body}");
        body
    };
    use base64::Engine;
    let b64 = |b: &[u8]| base64::engine::general_purpose::STANDARD.encode(b);

    let mut zip = mimir_server::templates::zip::Writer::new();
    let mut add = |name: &str, body: &[u8]| zip.add(name, 0, body, body);
    for i in 0..30u8 {
        add(&format!("pets/cat/{i:02}.png"), &photo([200, i, 0]));
        add(&format!("pets/dog/{i:02}.png"), &photo([0, i, 200]));
    }
    add("pets/dog/broken.jpg", b"not a photo");
    add("pets/loose.png", &photo([9, 9, 9]));
    let made = ask(
        "CreateDataset",
        json!({ "name": "pets", "kind": "DATASET_KIND_PHOTOS", "archive": b64(&zip.finish()) }),
    );
    let pets = made["dataset"]["id"].as_str().unwrap().to_owned();
    assert_eq!(made["dataset"]["rows"], "61", "{made}");

    // The first folder is shown when none is asked for.
    let first = ask("ListMedia", json!({ "id": pets }));
    assert_eq!(
        first["folders"],
        json!([{ "name": "cat", "count": "30" }, { "name": "dog", "count": "31" }])
    );
    assert_eq!(
        (&first["folder"], &first["total"]),
        (&json!("cat"), &json!("30"))
    );
    assert_eq!(first["loose"], "1");
    let media = first["media"].as_array().unwrap();
    assert_eq!(media.len(), 24);
    assert_eq!(media[0]["name"], "cat/00.png");
    // A JPG, and a photo that can't be read has none.
    assert!(media[0]["preview"].as_str().unwrap().starts_with("/9j/"));
    let last = ask(
        "ListMedia",
        json!({ "id": pets, "folder": "dog", "offset": 30, "limit": 5 }),
    );
    assert_eq!(
        last["media"],
        json!([{ "name": "dog/broken.jpg", "folder": "dog" }])
    );

    // One is moved to where another has its name.
    let moved = ask(
        "MoveMedia",
        json!({ "id": pets, "names": ["cat/03.png", "cat/04.png"], "folder": "dog" }),
    );
    let now = moved["names"].clone();
    assert_eq!(now, json!(["dog/03 (2).png", "dog/04 (2).png"]));
    assert_eq!(moved["dataset"]["rows"], "61", "{moved}");
    let seen = ask(
        "ListMedia",
        json!({ "id": pets, "view": "MEDIA_VIEW_MOVED", "limit": 1 }),
    );
    assert_eq!((&seen["moved"], &seen["total"]), (&json!("2"), &json!("2")));
    let one = &seen["media"][0];
    assert_eq!(
        [
            &one["name"],
            &one["folder"],
            &one["cameFrom"],
            &one["moved"]
        ],
        [
            &json!("dog/03 (2).png"),
            &json!("dog"),
            &json!("cat"),
            &json!(true)
        ]
    );
    // And back, as an undo does.
    let back = ask(
        "MoveMedia",
        json!({ "id": pets, "names": now, "folder": "cat" }),
    );
    assert_eq!(back["names"], json!(["cat/03.png", "cat/04.png"]));

    // One that is said to belong where it is stays there.
    let stays = json!({ "id": pets, "names": ["cat/05.png"], "stay": true });
    let right = ask("MoveMedia", stays);
    assert_eq!(right["names"], json!(["cat/05.png"]));
    assert_eq!(right["folders"], json!(["cat"]));
    assert_eq!(right["dataset"]["rows"], "61", "{right}");
    let seen = ask("ListMedia", json!({ "id": pets, "limit": 1 }));
    assert_eq!(seen["moved"], Value::Null, "{seen}");

    // Left out, they teach nothing any more, and are kept.
    let out = ask(
        "MoveMedia",
        json!({ "id": pets, "names": ["dog/broken.jpg"], "leaveOut": true }),
    );
    assert_eq!(out["dataset"]["rows"], "60", "{out}");
    let seen = ask(
        "ListMedia",
        json!({ "id": pets, "view": "MEDIA_VIEW_LEFT_OUT" }),
    );
    assert_eq!(seen["leftOut"], "1");
    assert_eq!(
        seen["media"],
        json!([{ "name": ".left-out/dog/broken.jpg", "cameFrom": "dog" }])
    );

    // One that is in no folder is given a new one, and a whole folder moves.
    let new = ask(
        "MoveMedia",
        json!({ "id": pets, "names": ["loose.png"], "folder": " Bird " }),
    );
    assert_eq!(
        new["dataset"]["labels"],
        json!(["Bird", "cat", "dog"]),
        "{new}"
    );
    let all = ask(
        "MoveMedia",
        json!({ "id": pets, "from": "dog", "folder": "cat" }),
    );
    assert_eq!(all["names"].as_array().unwrap().len(), 30);
    assert_eq!(all["dataset"]["labels"], json!(["Bird", "cat"]), "{all}");
    let kept = ask("GetDataset", json!({ "id": pets }));
    assert_eq!(kept["dataset"]["labels"], json!(["Bird", "cat"]), "{kept}");
    let check = ask("CheckDataset", json!({ "datasetId": pets }));
    assert_eq!(check["check"]["rows"], "61", "{check}");

    for (req, why) in [
        (
            json!({ "names": ["dog/01.png"], "folder": "cat" }),
            "Some of those were moved meanwhile. Look at the folder again.",
        ),
        (
            json!({ "names": ["cat/01.png"] }),
            "Pick where they belong.",
        ),
        (json!({ "folder": "cat" }), "Pick at least one photo."),
        (
            json!({ "names": ["cat/01.png"], "folder": "a/b" }),
            "A folder's name can't start with a dot or have a slash in it.",
        ),
    ] {
        let mut req = req;
        req["id"] = json!(pets);
        let (status, body) = send("MoveMedia", req);
        assert_ne!(status, StatusCode::OK, "{body}");
        assert_eq!(body["message"], why);
    }

    let end = ask("MoveMedia", json!({ "id": pets, "putBack": true }));
    assert_eq!(end["dataset"]["labels"], json!(["cat", "dog"]), "{end}");
    assert_eq!(end["dataset"]["rows"], "61", "{end}");
    let first = ask("ListMedia", json!({ "id": pets, "limit": 1 }));
    assert_eq!(first["loose"], "1");
    assert_eq!(
        (&first["moved"], &first["leftOut"]),
        (&Value::Null, &Value::Null)
    );
    // Nothing is left to put back.
    let (status, _) = send("MoveMedia", json!({ "id": pets, "putBack": true }));
    assert_ne!(status, StatusCode::OK);

    let events = audit_of(&db, &home.id, "dataset.fix");
    assert!(
        events.iter().any(|e| e.detail == "2 photos moved to dog"),
        "{events:?}"
    );
    assert!(
        events
            .iter()
            .any(|e| e.detail == "1 photo said to be in the right folder"),
        "{events:?}"
    );
    ask("DeleteDataset", json!({ "id": pets }));
}

#[test]
fn photos_are_added_and_wait_to_be_sorted() {
    let url = url_of_test();
    if url.is_empty() {
        eprintln!("MIMIR_TEST_DATABASE_URL is not set; skipping");
        return;
    }
    let _one_at_a_time = serial();
    let db = PgDb::connect(&url).unwrap();
    let home = Passing::new(&db, "Heap");
    let admin = user(&db, &home.id, &format!("he-{}@example.com", id()), 3, "");
    let (_, cookie) = session(&db, &admin);
    let rust = server(url.clone());
    let as_admin = [("cookie", cookie.as_str()), ("user-agent", CHROME)];
    let send = |what: &str, req: Value| -> (StatusCode, Value) {
        let (status, body) = call(rust.addr, what, &req.to_string(), &as_admin);
        (status, serde_json::from_str(&body).unwrap())
    };
    let ask = |what: &str, req: Value| -> Value {
        let (status, body) = send(&format!("DatasetService/{what}"), req);
        assert_eq!(status, StatusCode::OK, "{what}: {body}");
        body
    };
    use base64::Engine;
    let b64 = |b: &[u8]| base64::engine::general_purpose::STANDARD.encode(b);
    let raw = |files: &[(String, [u8; 3])]| {
        let mut zip = mimir_server::templates::zip::Writer::new();
        for (name, rgb) in files {
            let body = photo(*rgb);
            zip.add(name, 0, &body, &body);
        }
        zip.finish()
    };
    let zipped = |files: &[(String, [u8; 3])]| b64(&raw(files));

    // A heap of photos in no folder can be kept, and teaches nothing yet.
    let heap: Vec<(String, [u8; 3])> = (0..6).map(|i| (format!("{i}.png"), [i, 50, 9])).collect();
    let made = ask(
        "CreateDataset",
        json!({ "name": "heap", "kind": "DATASET_KIND_PHOTOS", "archive": zipped(&heap) }),
    );
    let heap = made["dataset"]["id"].as_str().unwrap().to_owned();
    assert_eq!(
        (&made["dataset"]["rows"], &made["dataset"]["skipped"]),
        (&Value::Null, &json!("6")),
        "{made}"
    );
    assert_eq!(made["dataset"]["architectures"], Value::Null, "{made}");
    assert_eq!(
        made["check"]["notes"][0]["title"], "None of these photos is in a folder yet.",
        "{made}"
    );
    let (status, body) = send(
        "TrainingService/CreateJob",
        json!({ "datasetId": heap, "architecture": "photo-cnn", "name": "heap" }),
    );
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(
        body["message"]
            .as_str()
            .unwrap()
            .contains("can't learn from heap"),
        "{body}"
    );
    let seen = ask(
        "ListMedia",
        json!({ "id": heap, "view": "MEDIA_VIEW_LOOSE", "limit": 1 }),
    );
    assert_eq!(
        (&seen["total"], &seen["folders"]),
        (&json!("6"), &Value::Null)
    );

    // Sorted one by one, and taken back.
    let named = json!({ "id": heap, "names": ["0.png", "1.png"], "folder": "cat" });
    let sorted = ask("MoveMedia", named);
    assert_eq!(sorted["names"], json!(["cat/0.png", "cat/1.png"]));
    assert_eq!(sorted["dataset"]["rows"], "2", "{sorted}");
    let back = ask(
        "MoveMedia",
        json!({ "id": heap, "names": ["cat/0.png", "cat/1.png"], "noFolder": true }),
    );
    assert_eq!(back["names"], json!(["0.png", "1.png"]));
    assert_eq!(back["dataset"]["labels"], Value::Null, "{back}");
    ask(
        "MoveMedia",
        json!({ "id": heap, "names": ["0.png"], "folder": "cat" }),
    );

    // More of them: into the folders there are, and the others into none.
    let more: Vec<(String, [u8; 3])> = [
        ("new/Cat/0.png", [90, 1, 1]),
        ("new/dog/7.png", [90, 2, 1]),
        ("new/dog/8.png", [90, 3, 1]),
        ("new/9.png", [90, 4, 1]),
        ("new/3.png", [3, 50, 9]), // there already
    ]
    .map(|(name, rgb)| (name.to_owned(), rgb))
    .into();
    let added = ask("AddMedia", json!({ "id": heap, "archive": zipped(&more) }));
    assert_eq!(
        added["folders"],
        json!([{ "name": "cat", "count": "1" }]),
        "{added}"
    );
    assert_eq!(
        (&added["loose"], &added["same"], &added["strange"]),
        (&json!("3"), &json!("1"), &json!(["dog"]))
    );
    assert_eq!(
        added["names"],
        json!(["9.png", "cat/0 (2).png", "7.png", "8.png"])
    );
    assert_eq!(added["dataset"]["rows"], "2", "{added}");
    assert_eq!(added["dataset"]["skipped"], "8", "{added}");
    let again = ask(
        "AddMedia",
        json!({ "id": heap, "archive": zipped(&more), "newFolders": true }),
    );
    assert_eq!(
        (&again["same"], &again["names"]),
        (&json!("5"), &Value::Null),
        "{again}"
    );
    let birds = [("bird/1.png".to_owned(), [7, 7, 7])];
    let added = ask(
        "AddMedia",
        json!({ "id": heap, "archive": zipped(&birds), "newFolders": true }),
    );
    assert_eq!(
        added["dataset"]["labels"],
        json!(["bird", "cat"]),
        "{added}"
    );

    // Files sent ahead are taken by their ids, once. A new dataset keeps the
    // file as it came.
    let ahead = |b: &[u8]| {
        let got = http(rust.addr, Method::Post, "/api/uploads", b, &as_admin);
        assert_eq!(got.status, 200, "{}", got.text());
        let said: Value = serde_json::from_str(got.text()).unwrap();
        said["upload"].as_str().unwrap().to_owned()
    };
    let owls: Vec<(String, [u8; 3])> = (0..3)
        .map(|i| (format!("owl/{i}.png"), [i, 9, 90]))
        .collect();
    let owls = raw(&owls);
    let upload = ahead(&owls);
    let made = json!({ "name": "owls", "kind": "DATASET_KIND_PHOTOS", "upload": upload });
    let owl = ask("CreateDataset", made.clone());
    assert_eq!(owl["dataset"]["rows"], "3", "{owl}");
    assert_eq!(owl["dataset"]["sizeBytes"], owls.len().to_string());
    let kept = format!("datasets/{}.zip", owl["dataset"]["id"].as_str().unwrap());
    assert!(std::fs::read(test_data().join(kept)).unwrap() == owls);
    let (status, body) = send("DatasetService/CreateDataset", made);
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let why = body["message"].as_str().unwrap();
    assert!(why.starts_with("That upload isn't here any more"), "{why}");
    let added = ask(
        "AddMedia",
        json!({ "id": owl["dataset"]["id"], "upload": ahead(&raw(&birds)), "newFolders": true }),
    );
    assert_eq!(added["names"], json!(["bird/1.png"]), "{added}");
    let table = ahead(b"size,sold\n1,2\n3,4\n5,6\n7,8\n9,10\n11,12\n13,14\n15,16\n17,18\n19,20\n");
    let table = ask(
        "CreateDataset",
        json!({ "name": "sizes", "kind": "DATASET_KIND_TABLE", "upload": table }),
    );
    assert_eq!(table["dataset"]["rows"], "10", "{table}");

    // A whole folder is taken apart to be sorted, and isn't said to be moved.
    ask(
        "MoveMedia",
        json!({ "id": heap, "from": "bird", "noFolder": true }),
    );
    let seen = ask("ListMedia", json!({ "id": heap }));
    assert_eq!(
        (&seen["loose"], &seen["moved"], &seen["folders"]),
        (
            &json!("9"),
            &json!("1"),
            &json!([{ "name": "cat", "count": "2" }])
        ),
        "{seen}"
    );
    for (archive, why) in [
        (b64(b"no ZIP"), "That isn't a ZIP file."),
        (
            b64(&{
                let mut zip = mimir_server::templates::zip::Writer::new();
                zip.add("notes.txt", 0, b"x", b"x");
                zip.finish()
            }),
            "There are no photos in that. JPG, PNG and GIF files work.",
        ),
    ] {
        let (status, body) = send(
            "DatasetService/AddMedia",
            json!({ "id": heap, "archive": archive }),
        );
        assert_ne!(status, StatusCode::OK);
        assert_eq!(body["message"], why);
    }

    // With everything in a folder there is nothing to sort.
    let names: Vec<String> = ask(
        "ListMedia",
        json!({ "id": heap, "view": "MEDIA_VIEW_LOOSE" }),
    )["media"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["name"].as_str().unwrap().to_owned())
        .collect();
    ask(
        "MoveMedia",
        json!({ "id": heap, "names": names, "folder": "dog" }),
    );
    assert_eq!(
        ask("SortMedia", json!({ "id": heap })),
        json!({ "looked": "11", "photos": "11" })
    );

    let events = audit_of(&db, &home.id, "dataset.add");
    assert!(
        events.iter().any(|e| e.detail == "4 photos added"),
        "{events:?}"
    );
    ask("DeleteDataset", json!({ "id": heap }));
}

/// A ZIP too large to be held in memory is changed on the disk, and what was
/// written beside it on the way is gone at the end.
#[test]
fn large_photos_are_moved_and_added() {
    let url = url_of_test();
    if url.is_empty() {
        eprintln!("MIMIR_TEST_DATABASE_URL is not set; skipping");
        return;
    }
    let _one_at_a_time = serial();
    let db = PgDb::connect(&url).unwrap();
    let home = Passing::new(&db, "Large");
    let admin = user(&db, &home.id, &format!("la-{}@example.com", id()), 3, "");
    let (_, cookie) = session(&db, &admin);
    let rust = server(url.clone());
    let as_admin = [("cookie", cookie.as_str()), ("user-agent", CHROME)];
    let send = |what: &str, req: Value| -> (StatusCode, Value) {
        let what = format!("DatasetService/{what}");
        let (status, body) = call(rust.addr, &what, &req.to_string(), &as_admin);
        (status, serde_json::from_str(&body).unwrap())
    };
    let ask = |what: &str, req: Value| -> Value {
        let (status, body) = send(what, req);
        assert_eq!(status, StatusCode::OK, "{what}: {body}");
        body
    };
    // Whatever reads a photo doesn't mind what comes after its end.
    let large = |shade: u8| {
        let mut body = photo([shade, 80, 160]);
        body.resize(3 << 20, shade);
        body
    };
    let ahead = |files: &[(&str, u8)]| {
        let mut zip = mimir_server::templates::zip::Writer::new();
        for (name, shade) in files {
            let body = large(*shade);
            zip.add(name, 0, &body, &body);
        }
        let zip = zip.finish();
        let size = zip.len().to_string();
        let more = [
            as_admin[0],
            as_admin[1],
            ("tus-resumable", "1.0.0"),
            ("upload-length", &size),
            ("upload-offset", "0"),
            ("content-type", "application/offset+octet-stream"),
        ];
        let begun = http(rust.addr, Method::Post, "/api/uploads", b"", &more);
        assert_eq!(begun.status, 201, "{}", begun.text());
        let place = begun.header("location");
        let got = http(rust.addr, Method::Patch, place, &zip, &more);
        assert_eq!(got.status, 204, "{}", got.text());
        place.rsplit('/').next().unwrap().to_owned()
    };
    let files = [
        ("cat/1.png", 1),
        ("cat/2.png", 2),
        ("dog/1.png", 3),
        ("dog/2.png", 4),
    ];
    let made = ask(
        "CreateDataset",
        json!({ "name": "large", "kind": "DATASET_KIND_PHOTOS", "upload": ahead(&files) }),
    );
    let set = made["dataset"]["id"].as_str().unwrap().to_owned();
    let folder = test_data().join("datasets");
    // The photos there are now, each read and as it was sent.
    let there = || {
        let left = std::fs::read_dir(&folder).unwrap().flatten();
        let left = left.filter(|e| e.file_name().to_string_lossy().starts_with(".upload-"));
        assert_eq!(left.count(), 0);
        let zip = std::fs::read(folder.join(format!("{set}.zip"))).unwrap();
        let zip = mimir_training::archive::Archive::open(&zip).unwrap();
        let names: Vec<String> = zip.names().map(str::to_owned).collect();
        let shades = names.iter().map(|n| {
            let body = zip.read(n, 4 << 20).unwrap();
            let shade = *body.last().unwrap();
            assert!(body == large(shade), "{n}");
            shade
        });
        let mut all: Vec<(String, u8)> = names.iter().cloned().zip(shades).collect();
        all.sort();
        all
    };
    let want = |files: &[(&str, u8)]| -> Vec<(String, u8)> {
        files.iter().map(|(n, s)| ((*n).to_owned(), *s)).collect()
    };
    assert_eq!(there(), want(&files));

    let moved = ask(
        "MoveMedia",
        json!({ "id": set, "names": ["cat/2.png"], "folder": "dog" }),
    );
    assert_eq!(moved["dataset"]["rows"], "4", "{moved}");
    let now = there();
    let shades: Vec<(bool, u8)> = now
        .iter()
        .map(|(n, s)| (n.starts_with("dog/"), *s))
        .collect();
    assert_eq!(now.len(), 4);
    assert!(
        shades.contains(&(true, 2)) && shades.contains(&(false, 1)),
        "{now:?}"
    );

    // One is there already, and one is new.
    let more = ahead(&[("cat/1.png", 1), ("owl/1.png", 5)]);
    let added = ask(
        "AddMedia",
        json!({ "id": set, "upload": more, "newFolders": true }),
    );
    assert_eq!(
        (&added["names"], &added["same"]),
        (&json!(["owl/1.png"]), &json!("1")),
        "{added}"
    );
    let more = there();
    assert_eq!(more.len(), 5);
    assert!(more.contains(&("owl/1.png".to_owned(), 5)), "{more:?}");

    // What is refused leaves everything as it was.
    let (status, body) = send(
        "MoveMedia",
        json!({ "id": set, "names": ["cat/9.png"], "folder": "dog" }),
    );
    assert_ne!(status, StatusCode::OK, "{body}");
    assert_eq!(there(), more);
    ask("DeleteDataset", json!({ "id": set }));
    assert!(!folder.join(format!("{set}.zip")).exists());
}

#[test]
fn what_reads_a_dataset_and_its_versions_is_listed() {
    let url = url_of_test();
    if url.is_empty() {
        eprintln!("MIMIR_TEST_DATABASE_URL is not set; skipping");
        return;
    }
    let _one_at_a_time = serial();
    let db = PgDb::connect(&url).unwrap();
    let home = Passing::new(&db, "Uses");
    let admin = user(&db, &home.id, &format!("us-{}@example.com", id()), 3, "");
    let (_, cookie) = session(&db, &admin);
    let mut orders = dataset(&home.id, "orders", 1, "2026-02-01T00:00:00Z");
    let mut older = dataset(&home.id, "orders", 1, "2026-02-02T00:00:00Z");
    let mut newer = dataset(&home.id, "orders", 1, "2026-02-03T00:00:00Z");
    let mut other = dataset(&home.id, "other", 1, "2026-02-04T00:00:00Z");
    older.version_of = orders.id.clone();
    newer.version_of = orders.id.clone();
    for d in [&mut orders, &mut older, &mut newer, &mut other] {
        d.insert(&db).unwrap();
    }

    // Everything here has what the lists don't show in a form the server
    // can't read, so they work only while they leave it in the database.
    let mut m = model(&home.id, "orders model");
    m.columns = unreadable();
    m.insert(&db).unwrap();
    let mut fc = forecast(&home.id);
    (fc.findings, fc.proof) = (unreadable(), unreadable());
    let run = |of: &tables::Dataset, time: &str, change: &dyn Fn(&mut tables::TrainingJob)| {
        let mut r = run_on(&home.id, &of.id, 3);
        r.create_time = at(time);
        change(&mut r);
        // A server that looks for work reads those not over in full.
        if r.status > 2 {
            r.report = unreadable();
        }
        r.insert(&db).unwrap();
        r.id
    };
    // The dataset: a first run, a later one of the same model, and a study
    // of it that is going, which goes with the run it studies.
    let first = run(&orders, "2026-03-01T00:00:00Z", &|r| {
        r.model_id = m.id.clone();
    });
    let second = run(&orders, "2026-03-02T00:00:00Z", &|r| {
        r.model_id = m.id.clone();
        r.base_model_id = m.id.clone();
    });
    run(&orders, "2026-03-03T00:00:00Z", &|r| {
        (r.status, r.study_of) = (2, second.clone());
    });
    // One version: a run that waits. The other: one an order forecast had
    // learn, whose latest teaching it was.
    let waits = run(&older, "2026-03-04T00:00:00Z", &|r| {
        r.status = 1;
        r.model_id = m.id.clone();
    });
    let taught = run(&newer, "2026-03-05T00:00:00Z", &|r| {
        r.description = format!("Taught by the visit forecast {}.", fc.name);
    });
    // Another dataset, whose only run goes on from a model.
    let copy = run(&other, "2026-03-06T00:00:00Z", &|r| {
        r.base_model_id = m.id.clone();
    });
    fc.chance_job_id = taught.clone();
    fc.insert(&db).unwrap();
    let mut solution = tables::Solution {
        id: id(),
        create_time: at("2026-03-01T00:00:00Z"),
        name: "Reorder".into(),
        team_id: Some(home.id.clone()),
        about: String::new(),
        dataset_id: orders.id.clone(),
        steps: unreadable(),
        created_by: String::new(),
        driver: String::new(),
        dsn: String::new(),
        connection_id: String::new(),
        source_query: String::new(),
    };
    solution.insert(&db).unwrap();
    let mut benchmark = tables::Benchmark {
        id: id(),
        create_time: at("2026-03-01T00:00:00Z"),
        name: "Hard ones".into(),
        team_id: Some(home.id.clone()),
        description: String::new(),
        dataset_id: older.id.clone(),
        target: "churned".into(),
        kind: "class".into(),
        rows: 3,
        created_by: String::new(),
    };
    benchmark.insert(&db).unwrap();

    let used = |of: &tables::Dataset, kind: &str, id: &str, name: &str, busy: bool| {
        let mut u = json!({"datasetId": of.id, "kind": kind, "id": id, "name": name});
        if busy {
            u["busy"] = json!(true);
        }
        u
    };
    let rust = server(url);
    let who = [("cookie", cookie.as_str()), ("user-agent", CHROME)];
    let get = |d: &tables::Dataset| {
        let body = json!({"id": d.id}).to_string();
        let (status, body) = call(rust.addr, "DatasetService/GetDataset", &body, &who);
        assert_eq!(status, StatusCode::OK, "{body}");
        serde_json::from_str::<Value>(&body).unwrap()
    };
    // Newest first: its own, then each version's under that version's id.
    let v = get(&orders);
    let own = [
        used(&orders, "training_run", &second, "nightly", false),
        used(&orders, "model", &m.id, "orders model", false),
        used(&orders, "training_run", &first, "nightly", false),
        used(&orders, "solution", &solution.id, "Reorder", false),
    ];
    assert_eq!(v["uses"], json!(own));
    assert_eq!(v["dataset"]["origin"], "upload");
    let versions: Vec<&Value> = v["versions"].as_array().unwrap().iter().collect();
    assert_eq!(versions.len(), 2);
    assert_eq!(versions[0]["id"], newer.id);
    assert_eq!(versions[1]["id"], older.id);
    let theirs = [
        used(&newer, "training_run", &taught, "nightly", true),
        used(&newer, "visit_forecast", &fc.id, "visits", true),
        used(&older, "training_run", &waits, "nightly", true),
        used(&older, "model", &m.id, "orders model", false),
        used(&older, "benchmark", &benchmark.id, "Hard ones", false),
    ];
    assert_eq!(v["versionUses"], json!(theirs));
    let v = get(&other);
    assert_eq!(v["dataset"]["origin"], "model_copy");
    let only = [used(&other, "training_run", &copy, "nightly", false)];
    assert_eq!(v["uses"], json!(only));

    // All of the team's at once, a version's shown as the dataset's.
    let (status, body) = call(rust.addr, "DatasetService/ListDatasets", "{}", &who);
    assert_eq!(status, StatusCode::OK, "{body}");
    let v: Value = serde_json::from_str(&body).unwrap();
    let all = [
        used(&other, "training_run", &copy, "nightly", false),
        used(&orders, "training_run", &taught, "nightly", true),
        used(&orders, "visit_forecast", &fc.id, "visits", true),
        used(&orders, "training_run", &waits, "nightly", true),
        used(&orders, "model", &m.id, "orders model", false),
        used(&orders, "training_run", &second, "nightly", false),
        used(&orders, "training_run", &first, "nightly", false),
        used(&orders, "solution", &solution.id, "Reorder", false),
        used(&orders, "benchmark", &benchmark.id, "Hard ones", false),
    ];
    assert_eq!(v["uses"], json!(all));
    let shown: Vec<_> = v["datasets"].as_array().unwrap().iter().collect();
    assert_eq!(shown.len(), 2);
    assert_eq!(shown[1]["versions"], 2);

    // The page of what the forecast taught shows its queries, so this one
    // reads the forecast in full.
    type F = tables::VisitForecast;
    let plain = vec![F::FINDINGS.set(json!({})), F::PROOF.set(json!({}))];
    let row = F::query().filter(F::ID.eq(fc.id.clone()));
    row.update(&db, plain).unwrap();
    let v = get(&newer);
    assert_eq!(v["dataset"]["origin"], "forecast");
    assert_eq!(v["madeFromDriver"], "postgres");
}

/// Someone who builds a model is offered the tables earlier ones were taught
/// from. Which rows a run learned from is all that is asked of it: its report
/// is large, and stays in the database.
#[test]
fn the_tables_models_were_taught_from_are_listed() {
    let url = url_of_test();
    if url.is_empty() {
        eprintln!("MIMIR_TEST_DATABASE_URL is not set; skipping");
        return;
    }
    let _one_at_a_time = serial();
    let db = PgDb::connect(&url).unwrap();
    let home = Passing::new(&db, "Tables");
    let admin = user(&db, &home.id, &format!("tb-{}@example.com", id()), 3, "");
    let (_, cookie) = session(&db, &admin);
    let shop = connection(&db, &home.id, "Shop");
    let mut orders = dataset(&home.id, "orders", 1, "2026-02-01T00:00:00Z");
    orders.connection_id = shop.clone();
    orders.source_query = "select age, churned from orders".into();
    orders.insert(&db).unwrap();
    let mut run = run_on(&home.id, &orders.id, 3);
    run.report = unreadable();
    run.insert(&db).unwrap();
    let mut m = model(&home.id, "orders model");
    m.job_id = run.id.clone();
    m.insert(&db).unwrap();

    let rust = server(url);
    let who = [("cookie", cookie.as_str()), ("user-agent", CHROME)];
    let (status, body) = call(rust.addr, "DatasetService/ListModelData", "{}", &who);
    assert_eq!(status, StatusCode::OK, "{body}");
    let from = json!({
        "modelId": m.id,
        "modelName": "orders model",
        "connectionId": shop,
        "connectionName": "Shop",
        "connectionKind": "postgres",
        "query": "select age, churned from orders",
        "answer": "churned",
        "createTime": "2026-03-01T00:00:00Z",
    });
    assert_eq!(json(&body), json!({"data": [from]}));
}

/// What reads through a connection is counted in the list, named on its page
/// and given its new address, of whatever kind it is. A plan's settings or a
/// solution's steps can be large, and are left where they are.
#[test]
fn what_reads_through_a_connection_is_counted_named_and_moved() {
    let url = url_of_test();
    if url.is_empty() {
        eprintln!("MIMIR_TEST_DATABASE_URL is not set; skipping");
        return;
    }
    let _one_at_a_time = serial();
    let db = PgDb::connect(&url).unwrap();
    let home = Passing::new(&db, "Readers");
    let admin = user(&db, &home.id, &format!("rd-{}@example.com", id()), 3, "");
    let (_, cookie) = session(&db, &admin);
    let shop = connection(&db, &home.id, "Shop");
    let spare = connection(&db, &home.id, "Spare");
    let idle = connection(&db, &home.id, "Idle");

    let mut orders = dataset(&home.id, "orders", 1, "2026-02-01T00:00:00Z");
    orders.connection_id = shop.clone();
    orders.insert(&db).unwrap();
    let mut older = dataset(&home.id, "older", 1, "2026-02-01T00:00:00Z");
    older.connection_id = spare.clone();
    older.insert(&db).unwrap();
    let mut m = model(&home.id, "orders model");
    m.insert(&db).unwrap();
    let mut scoring = tables::Scoring {
        id: id(),
        create_time: at("2026-03-01T00:00:00Z"),
        name: "nightly".into(),
        team_id: Some(home.id.clone()),
        model_id: m.id.clone(),
        dataset_id: String::new(),
        driver: "postgres".into(),
        dsn: String::new(),
        source_query: "select age from orders".into(),
        status: 3,
        error: String::new(),
        rows: 2,
        done: 2,
        failed: 0,
        columns: vec![],
        result_bytes: 30,
        version_id: String::new(),
        created_by: String::new(),
        start_time: None,
        end_time: Some(at("2026-03-01T00:00:02Z")),
        repeat_seconds: 0,
        next_run: None,
        runs: 1,
        connection_id: shop.clone(),
    };
    scoring.insert(&db).unwrap();
    let mut plan = tables::VisitPlan {
        id: id(),
        create_time: at("2026-03-01T00:00:00Z"),
        name: "north".into(),
        team_id: Some(home.id.clone()),
        model_id: String::new(),
        dataset_id: String::new(),
        driver: "postgres".into(),
        dsn: String::new(),
        customers_query: "select * from customers".into(),
        salespeople_query: String::new(),
        settings: unreadable(),
        status: 3,
        error: String::new(),
        stage: String::new(),
        done: 2,
        total: 2,
        start_date: "2026-03-02".into(),
        end_date: "2026-03-03".into(),
        customers: 3,
        left_out: 0,
        unassigned: 0,
        unplaced: 0,
        failed: 0,
        salespeople: 2,
        visits: 3,
        km: 12.5,
        covered: 0.75,
        need_look: 0,
        warnings: vec![],
        areas: json!([]),
        created_by: String::new(),
        start_time: None,
        end_time: Some(at("2026-03-01T00:00:02Z")),
        repeat_seconds: 0,
        schedule: json!({}),
        next_run: None,
        runs: 1,
        connection_id: shop.clone(),
        days_off: json!([]),
        work_days: 2,
    };
    plan.insert(&db).unwrap();
    let mut fc = forecast(&home.id);
    (fc.connection_id, fc.findings) = (shop.clone(), unreadable());
    fc.insert(&db).unwrap();
    let mut solution = tables::Solution {
        id: id(),
        create_time: at("2026-03-01T00:00:00Z"),
        name: "Reorder".into(),
        team_id: Some(home.id.clone()),
        about: String::new(),
        dataset_id: String::new(),
        steps: unreadable(),
        created_by: String::new(),
        driver: String::new(),
        dsn: String::new(),
        connection_id: shop.clone(),
        source_query: String::new(),
    };
    solution.insert(&db).unwrap();

    let rust = server(url);
    let who = [("cookie", cookie.as_str()), ("user-agent", CHROME)];
    let ask = |method: &str, body: Value| {
        let method = format!("ConnectionService/{method}");
        let (status, body) = call(rust.addr, &method, &body.to_string(), &who);
        assert_eq!(status, StatusCode::OK, "{method}: {body}");
        json(&body)
    };
    let list = ask("ListConnections", json!({}));
    let shown: Vec<(&str, &Value)> = list["connections"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| (c["id"].as_str().unwrap(), &c["uses"]))
        .collect();
    // By name; none for the one that nothing reads through.
    let uses = [
        (idle.as_str(), &Value::Null),
        (shop.as_str(), &json!(5)),
        (spare.as_str(), &json!(1)),
    ];
    assert_eq!(shown, uses);

    let used = |kind: &str, id: &str, name: &str| json!({"kind": kind, "id": id, "name": name});
    let named = json!([
        used("dataset", &orders.id, "orders"),
        used("scoring", &scoring.id, "nightly"),
        used("visit_plan", &plan.id, "north"),
        used("visit_forecast", &fc.id, "visits"),
        used("solution", &solution.id, "Reorder"),
    ]);
    assert_eq!(ask("GetConnection", json!({"id": shop}))["uses"], named);
    assert!(ask("GetConnection", json!({"id": idle}))
        .get("uses")
        .is_none());

    let now = ask(
        "UpdateConnection",
        json!({
            "id": shop,
            "name": "Shop",
            "settings": {"host": "db2.example.com", "database": "shop", "user": "reader"},
            "keepSecret": true,
        }),
    );
    assert_eq!(now["connection"]["uses"], 5, "{now}");
    let box_ = SecretBox::new(&KEY);
    macro_rules! moved {
        ($of:ident, $table:literal, $id:expr) => {{
            type T = tables::$of;
            let row = T::query().filter(T::ID.eq($id.clone()));
            let sealed = row.pluck(&db, T::DSN).unwrap().remove(0);
            let dsn = box_.open(&sealed, &format!("{}.dsn:{}", $table, $id));
            let want = "postgres://reader:pw@db2.example.com:5432/shop?sslmode=prefer";
            assert_eq!(dsn.unwrap(), want, "{}", $table);
        }};
    }
    moved!(Dataset, "datasets", orders.id);
    moved!(Scoring, "scorings", scoring.id);
    moved!(VisitPlan, "visit_plans", plan.id);
    moved!(VisitForecast, "visit_forecasts", fc.id);
    moved!(Solution, "solutions", solution.id);
    let row = tables::Dataset::query().filter(tables::Dataset::ID.eq(older.id));
    assert_eq!(row.pluck(&db, tables::Dataset::DSN).unwrap(), [""]);
}

/// A dataset can be deleted together with the runs that learned from it. What
/// those came to is large, and isn't read for that.
#[test]
fn a_dataset_is_deleted_together_with_its_runs() {
    let url = url_of_test();
    if url.is_empty() {
        eprintln!("MIMIR_TEST_DATABASE_URL is not set; skipping");
        return;
    }
    let _one_at_a_time = serial();
    let db = PgDb::connect(&url).unwrap();
    let home = Passing::new(&db, "Runs");
    let admin = user(&db, &home.id, &format!("rn-{}@example.com", id()), 3, "");
    let (_, cookie) = session(&db, &admin);
    let mut orders = dataset(&home.id, "orders", 1, "2026-02-01T00:00:00Z");
    orders.insert(&db).unwrap();
    let mut other = dataset(&home.id, "other", 1, "2026-02-01T00:00:00Z");
    other.insert(&db).unwrap();
    let run = |of: &tables::Dataset, study_of: &str| {
        let mut r = run_on(&home.id, &of.id, 3);
        (r.report, r.study_of) = (unreadable(), study_of.to_owned());
        r.insert(&db).unwrap();
        r.id
    };
    let first = run(&orders, "");
    run(&orders, "");
    // A study of a run goes with it, and isn't counted.
    run(&orders, &first);
    let stays = run(&other, "");

    let rust = server(url);
    let who = [("cookie", cookie.as_str()), ("user-agent", CHROME)];
    let ask = json!({"id": orders.id, "deleteRuns": true}).to_string();
    let (status, body) = call(rust.addr, "DatasetService/DeleteDataset", &ask, &who);
    assert_eq!(status, StatusCode::OK, "{body}");
    type J = tables::TrainingJob;
    let theirs = J::query().filter(J::TEAM_ID.eq(Some(home.id.clone())));
    assert_eq!(theirs.pluck(&db, J::ID).unwrap(), [stays]);
    let of = tables::Dataset::TEAM_ID.eq(Some(home.id.clone()));
    let left = tables::Dataset::query().filter(of);
    assert_eq!(left.pluck(&db, tables::Dataset::ID).unwrap(), [other.id]);
    let told = audit_of(&db, &home.id, "dataset.delete");
    let told: Vec<_> = told.iter().map(|e| (&*e.target, &*e.detail)).collect();
    assert_eq!(told, [("orders", "with 2 training runs")]);
}

/// A table with a repeated row, kept in a folder of its own, and someone who
/// may fix it.
struct Repeated {
    db: PgDb,
    team: tables::Team,
    cookie: String,
    data: String,
    id: String,
}

const CAME: &str =
    "n,churned\n1,yes\n2,no\n3,yes\n4,no\n5,yes\n6,no\n7,yes\n8,no\n9,yes\n10,no\n10,no\n";
const FIXED: &str = "n,churned\n1,yes\n2,no\n3,yes\n4,no\n5,yes\n6,no\n7,yes\n8,no\n9,yes\n10,no\n";

/// How many rows a table has and how many fixes, its file, and the one with its
/// rows from before the fixes.
type Kept = (i64, usize, String, Option<String>);

fn as_it_came() -> Kept {
    (11, 0, CAME.into(), None)
}

fn as_fixed() -> Kept {
    (10, 1, FIXED.into(), Some(CAME.into()))
}

impl Repeated {
    /// None without a test database.
    fn new(name: &str) -> Option<Repeated> {
        let url = url_of_test();
        if url.is_empty() {
            eprintln!("MIMIR_TEST_DATABASE_URL is not set; skipping");
            return None;
        }
        let db = PgDb::connect(&url).unwrap();
        let team = team(&db, name);
        let admin = user(&db, &team.id, &format!("re-{}@example.com", id()), 3, "");
        let (_, cookie) = session(&db, &admin);
        let data = std::env::temp_dir().join(format!("mimir-repeated-{}", id()));
        std::fs::create_dir_all(data.join("datasets")).unwrap();
        let mut d = dataset(&team.id, name, 1, "2026-02-01T00:00:00Z");
        (d.rows, d.columns, d.size_bytes) = (11, json!([]), CAME.len() as i64);
        d.insert(&db).unwrap();
        let made = Repeated {
            db,
            team,
            cookie,
            data: data.display().to_string(),
            id: d.id,
        };
        std::fs::write(made.file(), CAME).unwrap();
        Some(made)
    }

    fn file(&self) -> std::path::PathBuf {
        keep::table_path(&self.data, &self.id)
    }

    fn raw(&self) -> std::path::PathBuf {
        keep::raw_path(&self.data, &self.id)
    }

    fn row(&self) -> tables::Dataset {
        let found = tables::Dataset::find(&self.db, self.id.clone());
        found.unwrap().unwrap()
    }

    fn kept(&self) -> Kept {
        let row = self.row();
        let fixes = row.fixes.as_array().unwrap().len();
        let file = std::fs::read_to_string(self.file()).unwrap();
        (
            row.rows,
            fixes,
            file,
            std::fs::read_to_string(self.raw()).ok(),
        )
    }

    /// Has `front` make these fixes on it.
    async fn fix(&self, front: &impl kinetio_http::Service, fixes: &Value) {
        let ask = json!({"id": self.id, "fixes": fixes});
        answered(front, &self.cookie, "DatasetService/FixDataset", &ask).await;
    }

    /// The names of the files in its folder.
    fn files(&self) -> Vec<String> {
        let all = std::fs::read_dir(format!("{}/datasets", self.data)).unwrap();
        let names = all.map(|f| f.unwrap().file_name().into_string().unwrap());
        let mut names: Vec<String> = names.collect();
        names.sort();
        names
    }

    fn front(&self) -> impl kinetio_http::Service {
        app::front(&Core::serving(&alone(url_of_test(), self.data.as_ref())))
    }
}

impl Drop for Repeated {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.data);
        clean_up(&self.db, &self.team);
    }
}

/// The rows as they came are the only ones of their kind: whatever a change
/// that was broken off left, the next fixes are made on them, and they come back
/// when the fixes are taken back.
#[test]
fn rows_from_before_the_fixes_outlive_a_change_broken_off() {
    let _one_at_a_time = serial();
    let Some(t) = Repeated::new("broken off") else {
        return;
    };
    let repeated = json!([{"kind": "duplicates"}]);
    kinetio::Runtime::new().unwrap().block_on(async {
        let front = t.front();
        for (file, raw, fixes) in [
            // The files were fixed, but the row was not told.
            (FIXED, Some(CAME), json!([])),
            // The fixes were taken back, and this file should have gone.
            (CAME, Some(CAME), json!([])),
            // Older servers let that one go before the row was told.
            (CAME, None, json!([{"kind": "duplicates", "changed": 1}])),
        ] {
            std::fs::write(t.file(), file).unwrap();
            let _ = std::fs::remove_file(t.raw());
            if let Some(raw) = raw {
                std::fs::write(t.raw(), raw).unwrap();
            }
            let row = tables::Dataset::query().filter(tables::Dataset::ID.eq(t.id.clone()));
            let set = vec![tables::Dataset::FIXES.set(fixes.clone())];
            row.update(&t.db, set).unwrap();
            t.fix(&front, &repeated).await;
            assert_eq!(t.kept(), as_fixed(), "{fixes}");
            t.fix(&front, &json!([])).await;
            assert_eq!(t.kept(), as_it_came(), "{fixes}");
        }
    });
}

/// An older server left the rows from before a fix that was broken off where
/// they were, and went on with the dataset's own file: what came since stays.
#[test]
fn rows_that_came_after_a_fix_broken_off_stay() {
    let _one_at_a_time = serial();
    let Some(t) = Repeated::new("added since") else {
        return;
    };
    let (came, fixed) = (format!("{CAME}11,yes\n"), format!("{FIXED}11,yes\n"));
    std::fs::write(t.file(), &came).unwrap();
    std::fs::write(t.raw(), CAME).unwrap();
    let row = tables::Dataset::query().filter(tables::Dataset::ID.eq(t.id.clone()));
    let set = vec![
        tables::Dataset::ROWS.set(12),
        tables::Dataset::SIZE_BYTES.set(came.len() as i64),
    ];
    row.update(&t.db, set).unwrap();
    kinetio::Runtime::new().unwrap().block_on(async {
        let front = t.front();
        t.fix(&front, &json!([{"kind": "duplicates"}])).await;
        assert_eq!(t.kept(), (11, 1, fixed, Some(came.clone())));
        t.fix(&front, &json!([])).await;
        assert_eq!(t.kept(), (12, 0, came, None));
    });
}

/// Wherever whoever fixes a table leaves, its files and its row are of the same
/// change: the one before, or theirs.
#[test]
fn a_table_is_fixed_whole_though_whoever_asked_leaves() {
    let _one_at_a_time = serial();
    let Some(t) = Repeated::new("left") else {
        return;
    };
    let (repeated, none) = (json!([{"kind": "duplicates"}]), json!([]));
    kinetio::Runtime::new().unwrap().block_on(async {
        let front = t.front();
        for (fixes, back, was, then) in [
            (&repeated, &none, as_it_came(), as_fixed()),
            (&none, &repeated, as_fixed(), as_it_came()),
        ] {
            assert_eq!(t.kept(), was);
            leave_everywhere(
                async || t.fix(&front, fixes).await,
                async || {
                    // A change that goes on without them has the dataset to itself.
                    drop(keep::turn(&t.id).await.unwrap());
                    let kept = t.kept();
                    assert!(kept == was || kept == then, "{kept:?}");
                    t.fix(&front, back).await;
                    kept == then
                },
            )
            .await;
            assert_eq!(t.kept(), then);
        }
    });
}

/// The version a run learns from has its file and its row, or neither, wherever
/// whoever wants one leaves.
#[test]
fn a_version_is_whole_though_whoever_asked_leaves() {
    let _one_at_a_time = serial();
    let Some(t) = Repeated::new("versions") else {
        return;
    };
    let d = t.row();
    let files = || {
        let theirs = tables::Dataset::TEAM_ID.eq(Some(t.team.id.clone()));
        let rows = tables::Dataset::query().filter(theirs);
        let rows = rows.pluck(&t.db, tables::Dataset::ID).unwrap();
        let mut files: Vec<String> = rows.iter().map(|id| format!("{id}.csv")).collect();
        files.sort();
        files
    };
    let stayed = Cell::new(0);
    kinetio::Runtime::new().unwrap().block_on(async {
        let db = AsyncPgDb::connect(&url_of_test()).await.unwrap();
        let version = async || {
            let v = keep::new_version(&db, &t.data, &d).await.unwrap();
            assert_eq!((v.version_of.as_str(), v.rows), (t.id.as_str(), 11));
            stayed.set(stayed.get() + 1);
        };
        leave_everywhere(version, async || {
            drop(keep::turn(&t.id).await.unwrap());
            assert_eq!(t.files(), files());
            // The table is one of them.
            files().len() > 1 + stayed.get()
        })
        .await;
    });
    assert_eq!(t.files(), files());
}

/// Fresh rows for a dataset that was deleted meanwhile leave no files.
#[test]
fn rows_of_a_dataset_that_is_gone_are_let_go() {
    let _one_at_a_time = serial();
    let Some(t) = Repeated::new("gone") else {
        return;
    };
    let mut d = t.row();
    d.fixes = json!([{"kind": "duplicates", "changed": 1}]);
    kinetio::Runtime::new().unwrap().block_on(async {
        let db = AsyncPgDb::connect(&url_of_test()).await.unwrap();
        let gone = json!({"id": t.id});
        let delete = "DatasetService/DeleteDataset";
        answered(&t.front(), &t.cookie, delete, &gone).await;
        let rows = keep::Rows {
            raw: Some(Map::keep(CAME)),
            ..keep::Rows::from(Vec::from(FIXED))
        };
        keep::refresh(&db, &t.data, &mut d, rows).await.unwrap();
    });
    assert!(t.files().is_empty(), "{:?}", t.files());
}

/// Rows that can't be kept change nothing: those that the database doesn't
/// take, and those with fixes made when the ones from before them are gone.
#[test]
fn rows_that_cant_be_kept_change_nothing() {
    let _one_at_a_time = serial();
    let Some(t) = Repeated::new("refused") else {
        return;
    };
    let mut fixed = t.row();
    fixed.rows = 10;
    fixed.fixes = json!([{"kind": "duplicates", "changed": 1}]);
    // Postgres has no such text.
    let mut odd = fixed.clone();
    odd.target = "\0".into();
    kinetio::Runtime::new().unwrap().block_on(async {
        let db = AsyncPgDb::connect(&url_of_test()).await.unwrap();
        let refresh = async |d: &tables::Dataset, raw: Option<&'static str>| {
            let rows = keep::Rows {
                raw: raw.map(Map::keep),
                ..keep::Rows::from(Vec::from(FIXED))
            };
            keep::refresh(&db, &t.data, &mut d.clone(), rows).await
        };
        for (d, raw) in [(&odd, Some(CAME)), (&fixed, None)] {
            refresh(d, raw).await.unwrap_err();
            assert_eq!(t.kept(), as_it_came(), "{:?}", d.target);
            assert_eq!(t.files().len(), 1, "{:?}", t.files());
        }
        // A run keeps them on their own first.
        std::fs::write(t.raw(), CAME).unwrap();
        refresh(&fixed, None).await.unwrap();
        assert_eq!(t.kept(), as_fixed());
    });
}
