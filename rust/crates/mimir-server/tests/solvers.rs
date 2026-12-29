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
    // Bytes that aren't UTF-8 are kept as they are.
    let (status, body) = create("raw", &dots.id, b"qty,label,tanggal\n1,\xff,x\n");
    assert_eq!(status, StatusCode::OK, "{body}");
    let bench = json(&body)["benchmark"]["id"].as_str().unwrap().to_owned();
    let kept = test_data().join("benchmarks").join(format!("{bench}.csv"));
    let kept = std::fs::read(kept).unwrap();
    assert_eq!(kept, b"qty,label,tanggal\n1,\xff,x\n");
}

/// A workbook as a ZIP of stored (not compressed) parts.
fn workbook(sheet: &str, shared: Option<&str>, sheets: &str) -> Vec<u8> {
    const MAIN: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
    const RELS: &str = "http://schemas.openxmlformats.org/package/2006/relationships";
    const DOC: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
    let mut parts = vec![
        (
            "[Content_Types].xml".to_owned(),
            r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"></Types>"#.to_owned(),
        ),
        (
            "_rels/.rels".to_owned(),
            format!(
                r#"<Relationships xmlns="{RELS}"><Relationship Id="rId1" Type="{DOC}/officeDocument" Target="xl/workbook.xml"/></Relationships>"#
            ),
        ),
        (
            "xl/workbook.xml".to_owned(),
            format!(
                r#"<workbook xmlns="{MAIN}" xmlns:r="{DOC}"><sheets>{sheets}</sheets></workbook>"#
            ),
        ),
        (
            "xl/_rels/workbook.xml.rels".to_owned(),
            format!(
                r#"<Relationships xmlns="{RELS}"><Relationship Id="rId1" Type="{DOC}/worksheet" Target="worksheets/sheet1.xml"/></Relationships>"#
            ),
        ),
        (
            "xl/worksheets/sheet1.xml".to_owned(),
            format!(r#"<worksheet xmlns="{MAIN}"><sheetData>{sheet}</sheetData></worksheet>"#),
        ),
    ];
    if let Some(s) = shared {
        parts.push((
            "xl/sharedStrings.xml".to_owned(),
            format!(r#"<sst xmlns="{MAIN}">{s}</sst>"#),
        ));
    }
    let crc32 = |b: &[u8]| {
        let mut c = !0u32;
        for &x in b {
            c ^= u32::from(x);
            for _ in 0..8 {
                c = if c & 1 == 1 {
                    (c >> 1) ^ 0xedb8_8320
                } else {
                    c >> 1
                };
            }
        }
        !c
    };
    let (mut out, mut central) = (Vec::new(), Vec::new());
    for (name, body) in &parts {
        let (n, b) = (name.as_bytes(), body.as_bytes());
        let at = out.len() as u32;
        let fixed = |sig: u32| {
            let mut h = sig.to_le_bytes().to_vec();
            h.extend_from_slice(&[20, 0]);
            h
        };
        let mut common = Vec::new();
        common.extend_from_slice(&[0, 0, 0, 0, 0, 0]); // flags, stored, time
        common.extend_from_slice(&[0x21, 0]); // date
        common.extend_from_slice(&crc32(b).to_le_bytes());
        common.extend_from_slice(&(b.len() as u32).to_le_bytes());
        common.extend_from_slice(&(b.len() as u32).to_le_bytes());
        common.extend_from_slice(&(n.len() as u16).to_le_bytes());
        common.extend_from_slice(&[0, 0]); // extra
        out.extend(fixed(0x0403_4b50));
        out.extend_from_slice(&common);
        out.extend_from_slice(n);
        out.extend_from_slice(b);
        central.extend(fixed(0x0201_4b50));
        central.extend_from_slice(&[20, 0]);
        central.extend_from_slice(&common);
        central.extend_from_slice(&[0; 10]); // comment, disk, attributes
        central.extend_from_slice(&at.to_le_bytes());
        central.extend_from_slice(n);
    }
    let dir_at = out.len() as u32;
    let count = (parts.len() as u16).to_le_bytes();
    out.extend_from_slice(&central);
    out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    out.extend_from_slice(&[0, 0, 0, 0]);
    out.extend_from_slice(&count);
    out.extend_from_slice(&count);
    out.extend_from_slice(&(central.len() as u32).to_le_bytes());
    out.extend_from_slice(&dir_at.to_le_bytes());
    out.extend_from_slice(&[0, 0]);
    out
}

#[test]
fn solutions_rows_are_checked_as_go_checks_them() {
    let Ok(url) = std::env::var("MIMIR_TEST_DATABASE_URL") else {
        eprintln!("MIMIR_TEST_DATABASE_URL is not set; skipping");
        return;
    };
    let _one_at_a_time = serial();
    let db = PgDb::connect(&url).unwrap();
    let suffix = id();
    let mut home = tables::Team {
        id: id(),
        name: format!("Checks {suffix}"),
        create_time: at("2026-01-01T00:00:00Z"),
    };
    home.insert(&db).unwrap();
    let admin = user(&db, &home.id, &format!("ck-{suffix}@example.com"), 3, "");
    let (_, cookie) = session(&db, &admin);
    let rust = server(url.clone());
    let as_admin = [("cookie", cookie.as_str()), ("user-agent", CHROME)];
    let check = |rows: &[u8]| {
        call(
            rust.addr,
            "SolutionService/CheckSolution",
            &format!(r#"{{"rows":{{"csv":"{}"}}}}"#, b64(rows)),
            &as_admin,
        )
    };
    let people = r#"<row r="1"/><row r="2"><c r="A2" t="s"><v>0</v></c><c r="B2" t="s"><v>1</v></c></row><row r="3"><c r="A3"><v>31</v></c><c r="B3" t="s"><v>2</v></c></row><row r="4"><c r="A4"><v>45.5</v></c><c r="B4" t="inlineStr"><is><t>silver &amp; more</t></is></c></row><row r="6"><c r="B6" t="s"><v>2</v></c></row>"#;
    let shared = "<si><t>age</t></si><si><t>plan</t></si><si><r><t>go</t></r><r><t>ld</t></r></si>";
    let one_sheet = r#"<sheet name="People" sheetId="1" r:id="rId1"/>"#;

    // The answers the Go server gives for the same rows.
    let (status, body) = check(b"age,plan\n31,gold\n45.5,silver\n,gold\n");
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body,
        r#"{"columns":["age","plan"],"rows":"3","first":["31","gold"],"kinds":[{"name":"age","kind":"number","min":31,"max":45.5,"distinct":2},{"name":"plan","kind":"words","values":["gold","silver"],"distinct":2}],"sample":[{"values":["31","gold"]},{"values":["45.5","silver"]},{"values":["","gold"]}]}"#
    );
    // An Excel workbook: its first sheet, blank rows above the header
    // skipped and the gap at row 5 kept, as excelize reads it.
    let (status, body) = check(&workbook(people, Some(shared), one_sheet));
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body,
        r#"{"columns":["age","plan"],"rows":"4","first":["31","gold"],"kinds":[{"name":"age","kind":"number","min":31,"max":45.5,"distinct":2},{"name":"plan","kind":"words","values":["gold","silver & more"],"distinct":2}],"sample":[{"values":["31","gold"]},{"values":["45.5","silver & more"]},{"values":["",""]},{"values":["","gold"]}]}"#
    );
    for (rows, want) in [
        (
            workbook(people, Some("<si><t>age</si>"), one_sheet),
            "That Excel file can't be read: XML syntax error on line 1: element <t> closed by </si>. Save it as CSV and send that.",
        ),
        (
            workbook(people, Some(shared), ""),
            "That Excel file can't be read: it has no sheets. Save it as CSV and send that.",
        ),
        (
            b"PK\x03\x04 not really".to_vec(),
            "That Excel file can't be read: it isn't an Excel workbook. Save it as CSV and send that.",
        ),
    ] {
        let (status, body) = check(&rows);
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert!(body.contains(want), "{body}");
    }
    // Date cells read as Excel's numbers, and as dates in a date's format.
    let dates = r#"<row><c t="inlineStr"><is><t>when</t></is></c></row><row><c t="d"><v>2026-01-02T00:00:00Z</v></c></row>"#;
    let (status, body) = check(&workbook(dates, None, one_sheet));
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body.starts_with(r#"{"columns":["when"],"rows":"1","first":["46024"]"#),
        "{body}"
    );
    // An older Excel file isn't taken for CSV.
    let (status, body) = check(b"\xd0\xcf\x11\xe0\xa1\xb1\x1a\xe1 and more");
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(
        body.contains("That Excel file can't be read: it isn't an Excel workbook. Save it as CSV and send that."),
        "{body}"
    );
}
