// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Benchmarks made from uploaded rows, and checking a solution's rows
//! (`CheckSolution`), against a real database, as the Go server answers.
#![allow(clippy::unwrap_used, clippy::panic)]

mod common;
use base64::Engine as _;
use common::*;

fn b64(b: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(b)
}

#[test]
fn benchmarks_are_made_from_uploaded_rows_as_go_makes_them() {
    let Ok(url) = std::env::var("MIMIR_TEST_DATABASE_URL") else {
        eprintln!("MIMIR_TEST_DATABASE_URL is not set; skipping");
        return;
    };
    let _one_at_a_time = serial();
    let db = PgDb::connect(&url).unwrap();
    let suffix = id();
    let mut home = tables::Team {
        id: id(),
        name: format!("Solvers {suffix}"),
        create_time: at("2026-01-01T00:00:00Z"),
    };
    home.insert(&db).unwrap();
    let admin = user(&db, &home.id, &format!("sv-{suffix}@example.com"), 3, "");
    let (_, cookie) = session(&db, &admin);
    let dir = test_data().join("datasets");
    std::fs::create_dir_all(&dir).unwrap();
    // A table whose numbers were written 1.250,5 and dates day first, as
    // the Go server keeps them after reading it.
    let mut dots = dataset(&home.id, "dots", 1, "2026-02-01T00:00:00Z");
    dots.target = "label".into();
    dots.columns = serde_json::json!([
        {"name": "qty", "kind": "number", "reads": "comma"},
        {"name": "label", "kind": "category"},
        {"name": "tanggal", "kind": "text", "reads": "usual"},
    ]);
    dots.insert(&db).unwrap();
    std::fs::write(
        dir.join(format!("{}.csv", dots.id)),
        "qty,label,tanggal\n1250.5,ya,2026-03-05\n2,tidak,2026-03-06\n",
    )
    .unwrap();
    let mut broken = dataset(&home.id, "broken", 1, "2026-02-02T00:00:00Z");
    broken.insert(&db).unwrap();
    std::fs::write(
        dir.join(format!("{}.csv", broken.id)),
        "a,b\n1,2\n3,4\"5\n6,7\n",
    )
    .unwrap();

    let rust = server(url.clone());
    let a = rust.addr;
    let as_admin = [("cookie", cookie.as_str()), ("user-agent", CHROME)];
    let create = |name: &str, ds: &str, csv: &[u8]| {
        call(
            a,
            "BenchmarkService/CreateBenchmark",
            &format!(
                r#"{{"name":"{name}","datasetId":"{ds}","csv":"{}"}}"#,
                b64(csv)
            ),
            &as_admin,
        )
    };

    // Semicolons, thousands dots and day-first dates, put in plain form as
    // the dataset's columns are written.
    let (status, body) = create(
        "plain",
        &dots.id,
        "qty;label;tanggal\n1.250;ya;05/03/2026\n2,5;tidak;31/12/2026\n".as_bytes(),
    );
    assert_eq!(status, StatusCode::OK, "{body}");
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["benchmark"]["rows"], "2");
    assert_eq!(v["benchmark"]["target"], "label");
    let bench = v["benchmark"]["id"].as_str().unwrap().to_owned();
    let kept = std::fs::read_to_string(test_data().join("benchmarks").join(format!("{bench}.csv")))
        .unwrap();
    assert_eq!(
        kept,
        "qty,label,tanggal\n1250,ya,2026-03-05\n2.5,tidak,2026-12-31\n"
    );
    let events = tables::AuditEvent::query()
        .filter(tables::AuditEvent::TEAM_ID.eq(Some(home.id.clone())))
        .filter(tables::AuditEvent::ACTION.eq("benchmark.created".to_owned()))
        .all(&db)
        .unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].detail, "2 rows from dots");

    // Refusals, worded as Go words them.
    for (csv, want) in [
        (
            &b"qty;tanggal\n1;05/03/2026\n"[..],
            "the test rows need the answer column \\\"label\\\"",
        ),
        (
            b"qty;label\n1;ya\n",
            "the test rows need the dataset's \\\"tanggal\\\" column",
        ),
        (b"qty;label;tanggal\n", "the test has no rows"),
        (b"\n\n", "the test rows aren't a CSV with a header"),
        (
            b"qty,label,tanggal\n1,ya,\"x\"y\n",
            "the test rows can't be read: parse error on line 2, column 8: extraneous or missing \\\" in quoted-field",
        ),
    ] {
        let (status, body) = create("refused", &dots.id, csv);
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert!(body.contains(want), "{body}");
    }
    let mut many = String::from("qty,label,tanggal\n");
    for _ in 0..10_001 {
        many.push_str("1,ya,2026-01-01\n");
    }
    let (status, body) = create("many", &dots.id, many.as_bytes());
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(
        body.contains("a test holds at most 10000 rows; this has 10001"),
        "{body}"
    );

    // A broken table is refused with encoding/csv's words.
    let (status, body) = call(
        a,
        "BenchmarkService/CreateBenchmark",
        &format!(r#"{{"name":"held","datasetId":"{}"}}"#, broken.id),
        &as_admin,
    );
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(
        body.contains("parse error on line 3, column 4: bare \\\" in non-quoted-field"),
        "{body}"
    );
    // Bytes that aren't UTF-8 go to the Go server, which keeps them.
    let (status, body) = create("raw", &dots.id, b"qty,label,tanggal\n1,\xff,x\n");
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(body.contains("read by the Go server"), "{body}");
}
