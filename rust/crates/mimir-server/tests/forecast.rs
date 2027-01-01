// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The VisitService calls that read a forecast's orders or a history's
//! records: GetForecastCustomer, GetVisitPlanResults,
//! PeekHistory and CheckHistory, from uploads and from queries on a
//! team's database. Needs MIMIR_TEST_DATABASE_URL; without it each test
//! says so and passes. The engines' answers are checked against Go's own
//! in the unit tests of src/visits/reading.rs;

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;
use common::line::Line;
use common::*;

use std::time::Instant;

use kinetio_http::protobuf::Message;
use kinetio_http::Method;
use mimir_api::mimir::v1 as pb;
use mimir_server::settings;
use mimir_server::visits::example;
use mimir_server::visits::forecast::{self as fcast, Look};
use mimir_server::visits::reading::{add_days_off, read_forecast};
use mimir_server::visits::results::{self, Person};
use serde_json::{json, Value};

/// The team's own database the queries read, beside the server's.
const OUTSIDE: &str = "mimir_rs_forecast";

struct Home {
    team: tables::Team,
    owner: String,
    editor: String,
    db: PgDb,
}

fn home() -> Home {
    let db = PgDb::connect(&url_of_test()).unwrap();
    let suffix = id();
    let mut team = tables::Team {
        id: id(),
        name: format!("Forecast {suffix}"),
        create_time: at("2026-01-01T00:00:00Z"),
    };
    team.insert(&db).unwrap();
    let owner = user(&db, &team.id, &format!("fo-{suffix}@example.com"), 4, "");
    let editor = user(&db, &team.id, &format!("fe-{suffix}@example.com"), 2, "");
    let (_, owner) = session(&db, &owner);
    let (_, editor) = session(&db, &editor);
    Home {
        team,
        owner,
        editor,
        db,
    }
}

fn as_(cookie: &str) -> [(&str, &str); 2] {
    [("cookie", cookie), ("user-agent", CHROME)]
}

fn get(body: &str) -> Value {
    serde_json::from_str(body).unwrap_or_else(|e| panic!("{e}: {body}"))
}

fn json_of<M: Message>(m: &M) -> Value {
    serde_json::from_slice(&m.encode_json_to_vec()).unwrap()
}

/// Where two JSON answers first differ, numbers compared as numbers.
fn differ(path: &str, a: &Value, b: &Value) -> Option<String> {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => {
            let (x, y) = (x.as_f64().unwrap(), y.as_f64().unwrap());
            (x != y).then(|| format!("{path}: {x} != {y}"))
        }
        (Value::Object(x), Value::Object(y)) => x.keys().chain(y.keys()).find_map(|k| {
            let n = Value::Null;
            differ(
                &format!("{path}.{k}"),
                x.get(k).unwrap_or(&n),
                y.get(k).unwrap_or(&n),
            )
        }),
        (Value::Array(x), Value::Array(y)) if x.len() == y.len() => x
            .iter()
            .zip(y)
            .enumerate()
            .find_map(|(i, (x, y))| differ(&format!("{path}[{i}]"), x, y)),
        _ => (a != b).then(|| format!("{path}: {a} != {b}")),
    }
}

fn keep_lines(b: &[u8], n: usize) -> Vec<u8> {
    if n == 0 {
        return b.to_vec();
    }
    b.split_inclusive(|&c| c == b'\n')
        .take(n)
        .flatten()
        .copied()
        .collect()
}

/// A table of text columns in the team's database, holding `csv`.
fn load(conn: &mut dbio_postgres::Conn, table: &str, csv: &[u8]) {
    let text = std::str::from_utf8(csv).unwrap();
    let mut lines = text.lines();
    let header: Vec<String> = lines
        .next()
        .unwrap()
        .split(',')
        .map(|c| format!("\"{}\"", c.trim()))
        .collect();
    let mut sql = format!(
        "DROP TABLE IF EXISTS {table}; CREATE TABLE {table}({});",
        header
            .iter()
            .map(|c| format!("{c} text"))
            .collect::<Vec<_>>()
            .join(", ")
    );
    let rows: Vec<String> = lines
        .map(|l| {
            let cells = split_csv(l);
            let mut vals: Vec<String> = cells
                .iter()
                .map(|c| format!("'{}'", c.replace('\'', "''")))
                .collect();
            vals.resize(header.len(), "NULL".into());
            format!("({})", vals.join(", "))
        })
        .collect();
    for chunk in rows.chunks(500) {
        sql.push_str(&format!("INSERT INTO {table} VALUES {};", chunk.join(", ")));
    }
    conn.batch_execute(&sql).unwrap();
}

/// One CSV line's cells, quotes and all.
fn split_csv(line: &str) -> Vec<String> {
    let (mut cells, mut cell, mut quoted) = (Vec::new(), String::new(), false);
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' if quoted && chars.peek() == Some(&'"') => {
                cell.push('"');
                chars.next();
            }
            '"' => quoted = !quoted,
            ',' if !quoted => cells.push(std::mem::take(&mut cell)),
            c => cell.push(c),
        }
    }
    cells.push(cell);
    cells
}

fn outside() -> (String, dbio_postgres::Conn) {
    let url = url_of_test();
    let theirs = with_database(&url, OUTSIDE);
    let mut admin = dbio_postgres::Conn::connect(&url).unwrap();
    let _ = admin.batch_execute(&format!("CREATE DATABASE {OUTSIDE}"));
    let conn = dbio_postgres::Conn::connect(&theirs).unwrap();
    (theirs, conn)
}

/// Reading a large upload takes a while, which nobody else on that core
/// waits for.
#[test]
fn a_large_history_holds_up_nobody() {
    if url_of_test().is_empty() {
        eprintln!("MIMIR_TEST_DATABASE_URL is not set; skipping");
        return;
    }
    let _one_at_a_time = serial();
    let h = home();
    let rust = server(url_of_test());
    let a = rust.addr;
    let mut csv = b"invoice,date,customer,name,quantity,total\n".to_vec();
    while csv.len() < 12 << 20 {
        csv.extend_from_slice(b"INV-1,2026-01-02,C-7,\"Toko Maju, Jaya\",12,340000\n");
    }
    let req = pb::PeekHistoryRequest {
        csvs: vec![csv],
        ..Default::default()
    };
    let (body, started) = (req.encode_to_vec(), Instant::now());
    let peek = std::thread::spawn(move || {
        let headers = [
            ("content-type", "application/proto"),
            ("cookie", h.owner.as_str()),
            ("user-agent", CHROME),
        ];
        let path = "/mimir.v1.VisitService/PeekHistory";
        let got = http(a, Method::Post, path, &body, &headers);
        assert_eq!(got.status, 200, "{}", String::from_utf8_lossy(&got.body));
        started.elapsed()
    });
    let mut longest = Duration::ZERO;
    while !peek.is_finished() {
        let asked = Instant::now();
        assert_eq!(http(a, Method::Get, "/healthz", b"", &[]).status, 200);
        longest = longest.max(asked.elapsed());
    }
    let whole = peek.join().unwrap();
    assert!(longest < whole / 2, "{longest:?} of {whole:?}");
}

/// testdata/visit_histories.json again, through the server: Go's own
/// answers to PeekHistory and CheckHistory for uploads. CheckHistory
/// reads the tables on the server's today, so its answers are compared
/// on the day they were written; on other days only the answers that
/// don't depend on the day are.
#[test]
fn histories_are_peeked_and_checked() {
    if url_of_test().is_empty() {
        eprintln!("MIMIR_TEST_DATABASE_URL is not set; skipping");
        return;
    }
    let _one_at_a_time = serial();
    let h = home();
    let rust = server(url_of_test());
    let a = rust.addr;
    let all: Value =
        serde_json::from_str(include_str!("../testdata/visit_histories.json")).unwrap();
    let same_day = all["today"].as_i64() == Some(example::today());
    let mut compared = 0;
    for c in all["cases"].as_array().unwrap() {
        let name = c["name"].as_str().unwrap();
        let reads = c["example"].is_i64() || c["texts"].is_array();
        let by_day = c["method"] == "check"
            && (c["code"].is_null()
                || c["message"].as_str().unwrap().starts_with("No row is left"));
        if c["code"] == "marshal"
            || (by_day && !same_day)
            || (reads && !same_day && c["method"] == "check")
        {
            continue;
        }
        let tables: Vec<Vec<u8>> = match c["example"].as_i64() {
            Some(day) => {
                let lines = c["lines"].as_u64().unwrap_or(0) as usize;
                let (x, y, z) = example::history(day);
                vec![
                    keep_lines(&x, lines),
                    keep_lines(&y, lines),
                    keep_lines(&z, lines),
                ]
            }
            None => Vec::new(),
        };
        let picked: Option<Vec<Vec<u8>>> = c["tables"].as_array().map(|ts| {
            ts.iter()
                .map(|i| {
                    usize::try_from(i.as_i64().unwrap()).map_or(Vec::new(), |i| tables[i].clone())
                })
                .collect()
        });
        let texts: Option<Vec<Vec<u8>>> = c["texts"].as_array().map(|ts| {
            ts.iter()
                .map(|t| t.as_str().unwrap().as_bytes().to_vec())
                .collect()
        });
        let req = serde_json::to_vec(&c["req"]).unwrap();
        let (method, body) = if c["method"] == "check" {
            let mut r = pb::CheckHistoryRequest::decode_json(&req).unwrap();
            if let Some(ts) = picked {
                r.log_csvs = ts;
            }
            if let Some(d) = c["details"].as_u64().filter(|&d| d > 0) {
                r.details_csv = tables[d as usize - 1].clone();
            }
            if let Some(ts) = texts {
                r.log_csvs = ts;
                r.details_csv = c["details_text"].as_str().unwrap_or("").as_bytes().to_vec();
            }
            ("CheckHistory", r.encode_json_to_vec())
        } else {
            let mut r = pb::PeekHistoryRequest::decode_json(&req).unwrap();
            if let Some(ts) = picked.or(texts) {
                r.csvs = ts;
            }
            ("PeekHistory", r.encode_json_to_vec())
        };
        let (status, out) = call(
            a,
            &format!("VisitService/{method}"),
            std::str::from_utf8(&body).unwrap(),
            &as_(&h.owner),
        );
        let out = get(&out);
        if c["code"].is_null() {
            assert_eq!(status, StatusCode::OK, "{name}: {out}");
            if let Some(d) = differ("", &out, &c["out"]) {
                panic!("{name}: {d}");
            }
        } else {
            assert_eq!(
                (out["code"].as_str(), out["message"].as_str()),
                (c["code"].as_str(), c["message"].as_str()),
                "{name}"
            );
        }
        compared += 1;
    }
    // The checks that read today's date can only be compared on the day the
    // Go server's answers were written.
    let least = if same_day { 60 } else { 30 };
    assert!(compared > least, "{compared}");

    // Queries, on the team's own database.
    let (theirs, mut conn) = outside();
    let (inv, vis, com) = example::history(example::today() - 2);
    let (inv, vis) = (keep_lines(&inv, 3000), keep_lines(&vis, 2000));
    load(&mut conn, "invoices", &inv);
    load(&mut conn, "visits", &vis);
    load(&mut conn, "companies", &com);
    let peek = |who: &str, body: Value| {
        let (status, out) = call(a, "VisitService/PeekHistory", &body.to_string(), &as_(who));
        (status, get(&out))
    };
    let postgres = json!({"driver": "postgres", "dsn": theirs});
    let (status, b) = peek(
        &h.editor,
        json!({"queries": ["select * from invoices"], "connection": postgres}),
    );
    assert_eq!(status, StatusCode::FORBIDDEN, "{b}");
    assert_eq!(b["message"], "Only admins can connect a database.");
    let (_, b) = peek(
        &h.owner,
        json!({"queries": ["select 1"], "connection": {"driver": "postgres", "dsn": url_of_test()}}),
    );
    assert_eq!(
        b["message"],
        "That is this server's own database. Point at another database."
    );
    let (_, b) = peek(
        &h.owner,
        json!({"queries": ["select 1"], "connection": {"driver": "sqlite", "dsn": "x.db"}}),
    );
    assert_eq!(
        b["message"],
        "SQLite databases can't be read by this server. Copy the table to PostgreSQL, MySQL or MariaDB, or export it as CSV and upload that."
    );
    // A table that isn't UTF-8 is read with a mark for each letter that isn't known.
    let (status, b) = peek(&h.owner, json!({"csvs": ["bmFtZQpKb3PpCg=="]}));
    assert_eq!(status, StatusCode::OK, "{b}");
    assert_eq!(b["tables"][0]["rows"][0]["cells"], json!(["Jos\u{fffd}"]));
    let (status, b) = peek(
        &h.owner,
        json!({"queries": ["select 1"], "connection": {"connectionId": id()}}),
    );
    assert_eq!(status, StatusCode::NOT_FOUND, "{b}");
    assert_eq!(b["message"], "No such connection.");
    // A query shows its first rows as the upload of the same table does.
    let b64 = |b: &[u8]| {
        let req = pb::PeekHistoryRequest {
            csvs: vec![b.to_vec(), com.clone()],
            ..Default::default()
        };
        get(std::str::from_utf8(&req.encode_json_to_vec()).unwrap())["csvs"].clone()
    };
    let (status, by_query) = peek(
        &h.owner,
        json!({"queries": ["select * from invoices order by invoice_no collate \"C\", date collate \"C\"", "select * from companies"], "connection": postgres}),
    );
    assert_eq!(status, StatusCode::OK, "{by_query}");
    let sorted = {
        let text = std::str::from_utf8(&inv).unwrap();
        let mut lines: Vec<&str> = text.lines().skip(1).collect();
        lines.sort_by_key(|l| {
            let c = split_csv(l);
            (c[0].clone(), c[1].clone())
        });
        let mut out = text.lines().next().unwrap().to_owned() + "\n";
        for l in lines.iter().take(6) {
            out.push_str(l);
            out.push('\n');
        }
        out
    };
    let (_, by_upload) = peek(&h.owner, json!({"csvs": b64(sorted.as_bytes())}));
    if let Some(d) = differ("", &by_query, &by_upload) {
        panic!("query and upload peeks: {d}");
    }
    // A history read by queries is the history uploaded.
    let spec: Value = get(example::HISTORY_SPEC);
    let spec_proto = |queries: bool| {
        let mut s = spec.clone();
        let logs = s["logs"].as_array_mut().unwrap();
        logs[0]["query"] = json!(if queries {
            "select * from invoices"
        } else {
            ""
        });
        logs[1]["query"] = json!(if queries { "select * from visits" } else { "" });
        s["details"]["query"] = json!(if queries {
            "select * from companies"
        } else {
            ""
        });
        s["question"]["aheadDays"] = s["question"]["ahead"].clone();
        s
    };
    let check = |body: Value| {
        let (status, out) = call(
            a,
            "VisitService/CheckHistory",
            &body.to_string(),
            &as_(&h.owner),
        );
        (status, get(&out))
    };
    let (status, by_query) = check(json!({"spec": spec_proto(true), "connection": postgres}));
    assert_eq!(status, StatusCode::OK, "{by_query}");
    let up = pb::CheckHistoryRequest {
        log_csvs: vec![inv.clone(), vis.clone()],
        details_csv: com.clone(),
        ..Default::default()
    };
    let mut up = get(std::str::from_utf8(&up.encode_json_to_vec()).unwrap());
    up["spec"] = spec_proto(false);
    let (status, by_upload) = check(up);
    assert_eq!(status, StatusCode::OK, "{by_upload}");
    assert!(
        by_upload["findings"]["entities"].as_i64().unwrap() > 10,
        "{by_upload}"
    );
    if let Some(d) = differ("", &by_query, &by_upload) {
        panic!("query and upload checks: {d}");
    }
    let (status, b) =
        check(json!({"spec": spec_proto(true), "connection": postgres, "logCsvs": b64(&inv)}));
    assert_eq!(status, StatusCode::BAD_REQUEST, "{b}");
    assert_eq!(
        b["message"],
        "Give each history one way: a file or a database query."
    );
}

/// What the library makes of a forecast's files on the server's today,
/// as the server should answer.
fn read_as_library(
    orders: &[u8],
    visits: &[u8],
    promos: &[u8],
    days_off: &[u8],
    look: Look,
) -> fcast::History {
    let mut h = read_forecast(orders, visits, promos, 0).unwrap();
    h.look = look;
    add_days_off(&mut h, days_off, false, Vec::new()).unwrap();
    h
}

fn write_files(fc: &tables::VisitForecast, files: &[(&str, &[u8])]) {
    let dir = test_data().join("visit_forecasts");
    std::fs::create_dir_all(&dir).unwrap();
    for (kind, b) in files {
        std::fs::write(dir.join(format!("{}.{kind}.csv", fc.id)), b).unwrap();
    }
}

fn forecast(team: &str, name: &str) -> tables::VisitForecast {
    tables::VisitForecast {
        id: id(),
        create_time: at("2026-03-01T00:00:00Z"),
        name: name.into(),
        team_id: Some(team.into()),
        driver: String::new(),
        dsn: String::new(),
        orders_query: String::new(),
        visits_query: String::new(),
        findings: json!({"OrderDelay": 2}),
        chance_job_id: String::new(),
        amount_job_id: String::new(),
        chance_model_id: String::new(),
        amount_model_id: String::new(),
        error: String::new(),
        created_by: "fo@example.com".into(),
        taught_at: None,
        teaches: 0,
        repeat_seconds: 0,
        next_run: None,
        history_months: 0,
        proof: json!({}),
        connection_id: String::new(),
        promos_query: String::new(),
        days_off_query: String::new(),
        question: String::new(),
        recent_days: 14,
        longer_days: 60,
        average_days: 180,
        ahead_days: 0,
        spec: json!({}),
    }
}

fn plan(team: &str, forecast: &str, runs: i64) -> tables::VisitPlan {
    tables::VisitPlan {
        id: id(),
        create_time: at("2026-03-01T00:00:00Z"),
        name: "Results".into(),
        team_id: Some(team.into()),
        model_id: String::new(),
        dataset_id: String::new(),
        driver: String::new(),
        dsn: String::new(),
        customers_query: String::new(),
        salespeople_query: String::new(),
        settings: json!({"days": 5, "forecast_id": forecast}),
        status: 3,
        error: String::new(),
        stage: String::new(),
        done: 1,
        total: 1,
        start_date: String::new(),
        end_date: String::new(),
        customers: 0,
        left_out: 0,
        unassigned: 0,
        unplaced: 0,
        failed: 0,
        salespeople: 2,
        visits: 0,
        km: 0.0,
        covered: 0.0,
        need_look: 0,
        warnings: vec![],
        areas: json!([]),
        created_by: "fo@example.com".into(),
        start_time: None,
        end_time: None,
        repeat_seconds: 0,
        schedule: json!({}),
        next_run: None,
        runs,
        connection_id: String::new(),
        days_off: json!([]),
        work_days: 5,
    }
}

fn person(plan: &str, id_: &str, name: &str, detail: Value) -> tables::VisitPlanSalesperson {
    tables::VisitPlanSalesperson {
        id: id(),
        create_time: at("2026-03-01T00:00:00Z"),
        plan_id: plan.into(),
        salesperson_id: id_.into(),
        name: name.into(),
        area: String::new(),
        search_text: String::new(),
        customers: 0,
        visits: 0,
        km: 0.0,
        covered: 0.0,
        likely_left: 0,
        problem: String::new(),
        need_look: false,
        detail,
        work_days: 5,
        days_off: json!([]),
    }
}

/// A salesperson's days of visits, from `first` on, to the customers.
fn days(first: i64, customers: &[&str]) -> Value {
    let days: Vec<Value> = (0..5)
        .map(|k| {
            let visits: Vec<Value> = customers
                .iter()
                .skip(k as usize)
                .step_by(3)
                .map(|c| json!({"id": c, "name": c, "lat": 0, "lon": 0, "priority": 0.25 + 0.1 * k as f64}))
                .collect();
            json!({"day": k + 1, "date": example::date(first + k), "km": 1.0, "end": 900, "visits": visits})
        })
        .collect();
    json!({"lat": 0, "lon": 0, "start": 480, "end": 1020, "days": days,
           "left": [{"id": "C-0100", "lat": 0, "lon": 0, "priority": 0.5}, {"id": "C-0101", "lat": 0, "lon": 0, "priority": 0.75}]})
}

/// GetForecastCustomer and GetVisitPlanResults read a forecast's files
/// or queries and answer as the engines do; the errors are Go's.
#[test]
fn forecast_customers_and_plan_results_are_read() {
    if url_of_test().is_empty() {
        eprintln!("MIMIR_TEST_DATABASE_URL is not set; skipping");
        return;
    }
    let _one_at_a_time = serial();
    let h = home();
    let today = example::today();
    let (orders, visits, promos) = example::orders(today);
    let days_off = example::days_off(today);
    let mut up = forecast(&h.team.id, "Uploaded");
    up.insert(&h.db).unwrap();
    write_files(
        &up,
        &[
            ("orders", &orders),
            ("visits", &visits),
            ("promos", &promos),
            ("daysoff", &days_off),
        ],
    );
    let look = Look {
        recent: 14,
        longer: 60,
        average: 180,
    };
    let lib = read_as_library(&orders, &visits, &promos, &days_off, look);

    let rust = server(url_of_test());
    let a = rust.addr;
    let customer = |who: &str, fc: &str, id_: &str, lang: &str| {
        let (status, out) = call(
            a,
            "VisitService/GetForecastCustomer",
            &json!({"forecastId": fc, "customerId": id_, "language": lang}).to_string(),
            &as_(who),
        );
        (status, get(&out))
    };
    for (id_, lang) in [
        ("C-0001", "en"),
        ("C-0042", "id"),
        ("  C-0007 ", "en"),
        ("nobody", "id"),
        ("C-0180", ""),
    ] {
        let (status, b) = customer(&h.editor, &up.id, id_, lang);
        assert_eq!(status, StatusCode::OK, "{b}");
        let want = json!({"customer": json_of(&results::customer(&lib, id_.trim(), lang, today))});
        if let Some(d) = differ("", &b, &want) {
            panic!("{id_}: {d}");
        }
    }
    assert_eq!(
        customer(&h.owner, &up.id, "C-0001", "en").1["customer"]["found"],
        true
    );
    let (status, b) = customer(&h.owner, &up.id, " ", "en");
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(b["message"], "Say which customer.");
    let (status, b) = customer(&h.owner, &id(), "C-0001", "en");
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(b["message"], "That visit forecast doesn't exist.");

    // Forecasts whose orders can't be read say why.
    let mut gone = forecast(&h.team.id, "Gone");
    gone.insert(&h.db).unwrap();
    let mut bad = forecast(&h.team.id, "Bad");
    bad.insert(&h.db).unwrap();
    write_files(&bad, &[("orders", b"who,when\nC1,2025-01-01\n")]);
    let mut learned = forecast(&h.team.id, "From a history");
    learned.spec = json!({"logs": [{"who": "id", "when": "day"}]});
    learned.insert(&h.db).unwrap();
    let mut elsewhere = forecast(&h.team.id, "SQLite");
    elsewhere.driver = "sqlite".into();
    elsewhere.orders_query = "select * from orders".into();
    elsewhere.dsn = SecretBox::new(&KEY)
        .seal(
            "orders.db",
            &format!("visit_forecasts.dsn:{}", elsewhere.id),
        )
        .unwrap();
    elsewhere.insert(&h.db).unwrap();
    for (fc, code, why) in [
        (
            &gone,
            "failed_precondition",
            "The uploaded orders are gone. Make a new forecast with the files.",
        ),
        (
            &bad,
            "failed_precondition",
            "The orders need the columns customer_id, order_date, amount.",
        ),
        (
            &learned,
            "failed_precondition",
            "This is a model from a history, not from orders and visits.",
        ),
        (
            &elsewhere,
            "failed_precondition",
            "The orders or visits query didn't give rows: SQLite databases can't be read by this server. Copy the table to PostgreSQL, MySQL or MariaDB, or export it as CSV and upload that.",
        ),
    ] {
        let (_, b) = customer(&h.owner, &fc.id, "C-0001", "en");
        assert_eq!(
            (b["code"].as_str(), b["message"].as_str()),
            (Some(code), Some(why)),
            "{}",
            fc.name
        );
    }

    // A forecast read by queries reads the same orders.
    let (theirs, mut conn) = outside();
    load(&mut conn, "orders", &orders);
    load(&mut conn, "visits", &visits);
    load(&mut conn, "promos", &promos);
    let mut queried = forecast(&h.team.id, "Queried");
    queried.driver = "postgres".into();
    queried.orders_query = "select * from orders".into();
    queried.visits_query = "select * from visits".into();
    queried.promos_query = "select * from promos".into();
    queried.dsn = SecretBox::new(&KEY)
        .seal(&theirs, &format!("visit_forecasts.dsn:{}", queried.id))
        .unwrap();
    queried.insert(&h.db).unwrap();
    // With no days off of its own it takes the company's.
    let company = example::days_off(today + 9);
    let set_company = |csv: &[u8]| {
        let req = pb::UpdateCompanyDaysOffRequest {
            days_off: Some(pb::CompanyDaysOff {
                source: if csv.is_empty() { "" } else { "upload" }.into(),
                csv: csv.to_vec(),
                ..Default::default()
            }),
        };
        let body = String::from_utf8(req.encode_json_to_vec()).unwrap();
        let (status, out) = call(
            a,
            "SettingsService/UpdateCompanyDaysOff",
            &body,
            &as_(&h.owner),
        );
        assert_eq!(status, StatusCode::OK, "{out}");
    };
    let mut theirs_off = read_forecast(&orders, &visits, &promos, 0).unwrap();
    theirs_off.look = look;
    let ds = settings::daysoff::read(&company).unwrap();
    add_days_off(&mut theirs_off, &[], false, ds).unwrap();
    set_company(&company);
    for id_ in ["C-0003", "C-0099"] {
        let (status, b) = customer(&h.owner, &queried.id, id_, "en");
        assert_eq!(status, StatusCode::OK, "{b}");
        let want = json!({"customer": json_of(&results::customer(&theirs_off, id_, "en", today))});
        if let Some(d) = differ("", &b, &want) {
            panic!("queried {id_}: {d}");
        }
    }
    set_company(&[]);
    let mut no_days_off = lib.clone();
    no_days_off.days_off = None;
    let (_, b) = customer(&h.owner, &queried.id, "C-0003", "en");
    let want =
        json!({"customer": json_of(&results::customer(&no_days_off, "C-0003", "en", today))});
    if let Some(d) = differ("", &b, &want) {
        panic!("queried without days off: {d}");
    }
    let mut broken = queried.clone();
    broken.id = id();
    broken.orders_query = "select * from nowhere".into();
    broken.dsn = SecretBox::new(&KEY)
        .seal(&theirs, &format!("visit_forecasts.dsn:{}", broken.id))
        .unwrap();
    broken.insert(&h.db).unwrap();
    let (_, b) = customer(&h.owner, &broken.id, "C-0001", "en");
    assert_eq!(b["code"], "failed_precondition", "{b}");
    assert!(
        b["message"]
            .as_str()
            .unwrap()
            .starts_with("The orders or visits query didn't give rows: "),
        "{b}"
    );

    // How a plan's visits went, by the forecast's orders.
    let results_of = |plan: &str| {
        let (status, out) = call(
            a,
            "VisitService/GetVisitPlanResults",
            &json!({"planId": plan}).to_string(),
            &as_(&h.owner),
        );
        assert_eq!(status, StatusCode::OK, "{out}");
        get(&out)
    };
    let mut made = plan(&h.team.id, &up.id, 1);
    made.insert(&h.db).unwrap();
    let ids: Vec<String> = (1..=30).map(|n| format!("C-{n:04}")).collect();
    let ids: Vec<&str> = ids.iter().map(String::as_str).collect();
    let rows = [
        person(&made.id, "S-2", "Budi", days(today - 40, &ids[..15])),
        person(&made.id, "S-1", "Ana", days(today - 30, &ids[10..])),
        person(&made.id, "S-3", "Ana", days(today - 3, &ids[5..20])),
    ];
    for r in &rows {
        r.clone().insert(&h.db).unwrap();
    }
    let mut people: Vec<&tables::VisitPlanSalesperson> = rows.iter().collect();
    people.sort_by(|x, y| (&x.name, &x.salesperson_id).cmp(&(&y.name, &y.salesperson_id)));
    let people: Vec<Person> = people
        .into_iter()
        .map(|p| Person::new(p.salesperson_id.clone(), p.name.clone(), &p.detail))
        .collect();
    let want = json!({"results": json_of(&results::plan(&lib, &people, 2, today, true))});
    let got = results_of(&made.id);
    assert!(got["results"]["planned"].as_i64().unwrap() > 0, "{got}");
    if let Some(d) = differ("", &got, &want) {
        panic!("plan results: {d}");
    }
    let mut on_gone = plan(&h.team.id, &gone.id, 1);
    on_gone.insert(&h.db).unwrap();
    assert_eq!(
        results_of(&on_gone.id)["results"]["problem"],
        "The uploaded orders are gone. Make a new forecast with the files."
    );
    let mut deleted = plan(&h.team.id, &id(), 1);
    deleted.insert(&h.db).unwrap();
    assert_eq!(
        results_of(&deleted.id)["results"]["problem"],
        "The plan's sales forecast was deleted, so its orders can't be read."
    );
}

/// What a plan's salespeople hold of their visits can come to gigabytes, of
/// which its results take a few numbers: they are read a few at a time.
#[test]
fn the_results_of_a_large_plan_are_read_in_parts() {
    let url = url_of_test();
    if url.is_empty() {
        eprintln!("MIMIR_TEST_DATABASE_URL is not set; skipping");
        return;
    }
    let _one_at_a_time = serial();
    let h = home();
    let today = example::today();
    let (orders, visits, promos) = example::orders(today);
    let fc = forecast(&h.team.id, "Large");
    fc.clone().insert(&h.db).unwrap();
    let files: [(&str, &[u8]); 3] = [
        ("orders", &orders),
        ("visits", &visits),
        ("promos", &promos),
    ];
    write_files(&fc, &files);
    let mut made = plan(&h.team.id, &fc.id, 1);
    made.insert(&h.db).unwrap();
    // Sixty salespeople with a kilobyte on each of forty customers, several of
    // whom share a name.
    let ids: Vec<String> = (1..=60).map(|n| format!("C-{n:04}")).collect();
    let ids: Vec<&str> = ids.iter().map(String::as_str).collect();
    let mut rows = Vec::new();
    for n in 0..60 {
        let mut detail = days(today - 40 + n % 20, &ids[n as usize % 20..][..40]);
        for d in detail["days"].as_array_mut().unwrap() {
            for v in d["visits"].as_array_mut().unwrap() {
                v["reason"] = "They order every other week. ".repeat(35).into();
            }
        }
        let mut sp = person(
            &made.id,
            &format!("S-{n:02}"),
            &format!("Ana {}", n % 7),
            detail,
        );
        sp.insert(&h.db).unwrap();
        rows.push(sp);
    }
    rows.sort_by(|x, y| (&x.name, &x.salesperson_id).cmp(&(&y.name, &y.salesperson_id)));
    let people: Vec<Person> = rows
        .iter()
        .map(|p| Person::new(p.salesperson_id.clone(), p.name.clone(), &p.detail))
        .collect();
    let mut lib = read_forecast(&orders, &visits, &promos, 0).unwrap();
    lib.look = Look {
        recent: 14,
        longer: 60,
        average: 180,
    };
    let want = json!({"results": json_of(&results::plan(&lib, &people, 2, today, true))});
    assert!(want["results"]["ordered"].as_i64().unwrap() > 0, "{want}");

    let line = Line::to(&url);
    let rust = server(line.url());
    let (status, out) = call(
        rust.addr,
        "VisitService/GetVisitPlanResults",
        &json!({"planId": made.id}).to_string(),
        &as_(&h.owner),
    );
    let came = line.came();
    assert_eq!(status, StatusCode::OK, "{out}");
    if let Some(d) = differ("", &get(&out), &want) {
        panic!("plan results: {d}");
    }
    let all: usize = rows.iter().map(|sp| sp.detail.to_string().len()).sum();
    assert!(came.bytes > all, "{came:?} of {all}");
    assert!(came.most < all / 5, "{came:?} of {all}");
}
