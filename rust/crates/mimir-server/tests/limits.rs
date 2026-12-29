// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Request messages are read up to Go's limit for their service: an
//! upload of several MiB is served, a sign-in of 17 MiB is refused.
#![allow(clippy::unwrap_used, clippy::panic)]

mod common;
use base64::Engine as _;
use common::*;

#[test]
fn messages_are_read_up_to_go_s_limit_for_their_service() {
    let Ok(url) = std::env::var("MIMIR_TEST_DATABASE_URL") else {
        eprintln!("MIMIR_TEST_DATABASE_URL is not set; skipping");
        return;
    };
    let _one_at_a_time = serial();
    let db = PgDb::connect(&url).unwrap();
    let suffix = id();
    let mut home = tables::Team {
        id: id(),
        name: format!("Limits {suffix}"),
        create_time: at("2026-01-01T00:00:00Z"),
    };
    home.insert(&db).unwrap();
    let admin = user(&db, &home.id, &format!("lim-{suffix}@example.com"), 3, "");
    let (_, cookie) = session(&db, &admin);
    let dir = test_data().join("datasets");
    std::fs::create_dir_all(&dir).unwrap();
    let mut set = dataset(&home.id, "wide", 1, "2026-02-01T00:00:00Z");
    set.target = "label".into();
    set.columns = serde_json::json!([
        {"name": "note", "kind": "text"},
        {"name": "label", "kind": "category"},
    ]);
    set.insert(&db).unwrap();
    std::fs::write(dir.join(format!("{}.csv", set.id)), "note,label\nx,ya\n").unwrap();

    let rust = server(url.clone());
    let a = rust.addr;
    let as_admin = [("cookie", cookie.as_str()), ("user-agent", CHROME)];

    // About 6 MiB once in base64: over the 4 MiB a gRPC route reads by
    // default, under Go's 256 MiB for benchmarks. It is read, and refused
    // only for what it holds.
    let note = "n".repeat(500);
    let mut many = String::from("note,label\n");
    for _ in 0..10_001 {
        many.push_str(&note);
        many.push_str(",ya\n");
    }
    let csv = base64::engine::general_purpose::STANDARD.encode(many.as_bytes());
    assert!(csv.len() > 6 << 20, "{}", csv.len());
    let (status, body) = call(
        a,
        "BenchmarkService/CreateBenchmark",
        &format!(r#"{{"name":"big","datasetId":"{}","csv":"{csv}"}}"#, set.id),
        &as_admin,
    );
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(
        body.contains("a test holds at most 10000 rows; this has 10001"),
        "{body}"
    );

    // A sign-in over Go's 16 MiB for it, sent compressed: the server reads
    // all of it and refuses the message for its size once opened.
    let email = "e".repeat(17 << 20);
    let message = format!(r#"{{"email":"{email}","password":"x"}}"#);
    let mut zipped = Vec::new();
    kinetio_http::compress::gzip(
        &mut kinetio_http::compress::Deflater::new(),
        message.as_bytes(),
        &mut zipped,
    );
    assert!(zipped.len() < 1 << 20, "{}", zipped.len());
    let (status, body) = kinetio::Runtime::new().unwrap().block_on(async move {
        let res = Client::new()
            .post(&format!("http://{a}/mimir.v1.AuthService/SignIn"))
            .header("content-type", "application/json")
            .header("content-encoding", "gzip")
            .header("user-agent", CHROME)
            .body(zipped)
            .send()
            .await
            .unwrap();
        (res.status(), res.text().unwrap_or_default().to_owned())
    });
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{body}");
    assert!(body.contains("resource_exhausted"), "{body}");
    assert!(body.contains("16777216"), "{body}");
}

/// The head of an upload of `len` bytes to `CreateDataset`, over HTTP/1.1,
/// with these extra header lines.
fn upload_head(len: usize, extra: &str) -> String {
    format!(
        "POST /mimir.v1.DatasetService/CreateDataset HTTP/1.1\r\nhost: x\r\n\
         content-type: application/json\r\ncontent-length: {len}\r\n{extra}\r\n"
    )
}

/// What comes back on `s` until it closes or goes quiet.
fn answer(s: &mut std::net::TcpStream) -> String {
    use std::io::Read as _;
    s.set_read_timeout(Some(std::time::Duration::from_secs(5)))
        .unwrap();
    let mut got = Vec::new();
    let mut buf = [0u8; 4096];
    while let Ok(n) = s.read(&mut buf) {
        if n == 0 {
            break;
        }
        got.extend_from_slice(&buf[..n]);
        if got.windows(4).any(|w| w == b"\r\n\r\n") && got.ends_with(b"}") {
            break;
        }
    }
    String::from_utf8_lossy(&got).into_owned()
}

#[test]
fn uploads_past_the_cap_are_refused_as_go_refuses_them() {
    use std::io::Write as _;
    let Ok(url) = std::env::var("MIMIR_TEST_DATABASE_URL") else {
        eprintln!("MIMIR_TEST_DATABASE_URL is not set; skipping");
        return;
    };
    let _one_at_a_time = serial();
    let db = PgDb::connect(&url).unwrap();
    let suffix = id();
    let mut home = tables::Team {
        id: id(),
        name: format!("Uploads {suffix}"),
        create_time: at("2026-01-01T00:00:00Z"),
    };
    home.insert(&db).unwrap();
    let admin = user(&db, &home.id, &format!("up-{suffix}@example.com"), 3, "");
    let (_, cookie) = session(&db, &admin);
    let signed_in = format!("cookie: {cookie}\r\nuser-agent: {CHROME}\r\n");
    let rust = server(url);
    let a = rust.addr;
    let len = 5 << 20;
    // Four uploads that start and then wait hold the four slots. (One
    // without a sign-in is turned away before it is read.)
    let mut held = Vec::new();
    for _ in 0..mimir_server::uploads::DEFAULT_MAX_UPLOADS {
        let mut s = std::net::TcpStream::connect(a).unwrap();
        s.write_all(upload_head(len, &signed_in).as_bytes())
            .unwrap();
        s.write_all(br#"{"name":"slow","csv":""#).unwrap();
        held.push(s);
    }
    std::thread::sleep(std::time::Duration::from_millis(300));
    // A fifth is refused at once, unread, in Connect's shape.
    let mut fifth = std::net::TcpStream::connect(a).unwrap();
    fifth.write_all(upload_head(len, "").as_bytes()).unwrap();
    let got = answer(&mut fifth);
    assert!(got.starts_with("HTTP/1.1 429"), "{got}");
    assert!(
        got.ends_with(
            r#"{"code":"resource_exhausted","message":"The server is busy with other uploads. Try again in a moment."}"#
        ),
        "{got}"
    );
    // One that says it is small skips the gate.
    let small = br#"{"name":"small"}"#;
    let mut s = std::net::TcpStream::connect(a).unwrap();
    s.write_all(upload_head(small.len(), "").as_bytes())
        .unwrap();
    s.write_all(small).unwrap();
    let got = answer(&mut s);
    assert!(!got.starts_with("HTTP/1.1 429"), "{got}");
    // Once the four go away, their slots are free again: a big upload is
    // let through, and then turned away for want of a sign-in.
    drop(held);
    let mut tries = 0;
    loop {
        let mut s = std::net::TcpStream::connect(a).unwrap();
        s.write_all(upload_head(len, "").as_bytes()).unwrap();
        let got = answer(&mut s);
        if !got.starts_with("HTTP/1.1 429") {
            assert!(got.contains("unauthenticated"), "{got}");
            break;
        }
        tries += 1;
        assert!(tries < 50, "the slots were never given back: {got}");
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}
