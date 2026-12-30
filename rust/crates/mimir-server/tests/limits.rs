// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Request messages are read up to Go's limit for their service: an
//! upload of several MiB is served, a sign-in of 65 KiB is refused. So are
//! those that are compressed or don't arrive in time.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;
use std::io::Write as _;

use base64::Engine as _;
use common::*;
use kinetio::time::timeout;
use kinetio_http::grpc::{Channel, Code, Status};
use mimir_api::mimir::v1 as pb;
use mimir_server::memguard::Guard;
use mimir_server::uploads::{self, Gate};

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

    // A sign-in larger than what anyone may send: one that says so is refused
    // before it is read, and one that doesn't as soon as it is larger.
    let mut said = std::net::TcpStream::connect(a).unwrap();
    let head = |size: &str| {
        format!(
            "POST /mimir.v1.AuthService/SignIn HTTP/1.1\r\nhost: x\r\n\
             content-type: application/json\r\n{size}\r\n\r\n"
        )
    };
    said.write_all(head("content-length: 65542").as_bytes())
        .unwrap();
    let mut grown = std::net::TcpStream::connect(a).unwrap();
    grown
        .write_all(head("transfer-encoding: chunked").as_bytes())
        .unwrap();
    let mut message = br#"{"email":""#.to_vec();
    message.resize((64 << 10) + 6, b'e');
    grown
        .write_all(format!("{:x}\r\n", message.len()).as_bytes())
        .unwrap();
    grown.write_all(&message).unwrap();
    for refused in [&mut said, &mut grown] {
        let got = answer(refused);
        assert!(got.starts_with("HTTP/1.1 429"), "{got}");
        assert!(got.contains("resource_exhausted"), "{got}");
        assert!(got.contains("65536"), "{got}");
    }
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
fn uploads_past_the_cap_are_refused() {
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
    // The largest that a call takes: each has a place for itself.
    let len = 256 << 20;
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

/// Most programs send all of a file before they read an answer. They too
/// hear why it was refused, rather than find the connection gone.
#[test]
fn whoever_sends_all_of_it_first_hears_why_it_was_refused() {
    let Ok(url) = std::env::var("MIMIR_TEST_DATABASE_URL") else {
        eprintln!("MIMIR_TEST_DATABASE_URL is not set; skipping");
        return;
    };
    let _one_at_a_time = serial();
    let gate = Gate::new(1);
    let rust = server_with(url, |s| s.gate = Arc::clone(&gate));
    // Far more than a connection holds on its way.
    let file = vec![b'x'; 24 << 20];
    let sent = |extra: &str| {
        let mut s = std::net::TcpStream::connect(rust.addr).unwrap();
        s.write_all(upload_head(file.len(), extra).as_bytes())
            .unwrap();
        s.write_all(&file).expect("the connection is gone");
        answer(&mut s)
    };
    let place = gate.take(None).unwrap();
    let got = sent("");
    assert!(got.starts_with("HTTP/1.1 429"), "{got}");
    assert!(got.contains("busy with other uploads"), "{got}");
    let got = sent("content-encoding: gzip\r\n");
    assert!(got.starts_with("HTTP/1.1 501"), "{got}");
    assert!(got.contains("compressed requests"), "{got}");
    // So does whoever isn't signed in.
    drop(place);
    let got = sent("");
    assert!(got.starts_with("HTTP/1.1 401"), "{got}");
    assert!(got.contains("unauthenticated"), "{got}");
    assert_eq!(gate.taken(), 0);
}

/// The headers of someone who may upload.
fn uploader(url: &str) -> String {
    let db = PgDb::connect(url).unwrap();
    let suffix = id();
    let mut home = tables::Team {
        id: id(),
        name: format!("Slow {suffix}"),
        create_time: at("2026-01-01T00:00:00Z"),
    };
    home.insert(&db).unwrap();
    let admin = user(&db, &home.id, &format!("slow-{suffix}@example.com"), 3, "");
    let (_, cookie) = session(&db, &admin);
    format!("cookie: {cookie}\r\nuser-agent: {CHROME}\r\n")
}

/// The sizes of the requests that stop half way in these tests: a large
/// one, a small one, and any that doesn't say.
const LARGE: usize = (5 << 20) + 1;
const SMALL: usize = 777;
const UNSAID: u64 = 64 << 10;

/// How long those have, so that nobody waits for minutes. Any other has as
/// long as ever.
fn short(size: u64) -> Duration {
    let stops = [LARGE as u64, SMALL as u64, UNSAID];
    if stops.contains(&size) {
        Duration::from_millis(50)
    } else {
        uploads::patience(size)
    }
}

/// internal/server/uploads_test.go's `TestUploadSlowSenderLosesItsSlot`,
/// for every call.
#[test]
fn a_request_that_stops_half_way_loses_its_place() {
    let Ok(url) = std::env::var("MIMIR_TEST_DATABASE_URL") else {
        eprintln!("MIMIR_TEST_DATABASE_URL is not set; skipping");
        return;
    };
    let _one_at_a_time = serial();
    let signed_in = uploader(&url);
    // One place only.
    let gate = Gate::waiting(1, Guard::off(), short);
    let rust = server_with(url, |s| s.gate = Arc::clone(&gate));
    let a = rust.addr;
    for len in [LARGE, SMALL] {
        let mut stops = std::net::TcpStream::connect(a).unwrap();
        stops
            .write_all(upload_head(len, &signed_in).as_bytes())
            .unwrap();
        stops.write_all(br#"{"name":"slow","csv":""#).unwrap();
        let got = answer(&mut stops);
        assert!(got.starts_with("HTTP/1.1 504"), "{got}");
        assert!(
            got.ends_with(
                r#"{"code":"deadline_exceeded","message":"Your request took too long to arrive. Check your connection and try again."}"#
            ),
            "{got}"
        );
        assert_eq!(gate.taken(), 0);
    }
    // The next upload has the place, and all the time it needs.
    let mut next = std::net::TcpStream::connect(a).unwrap();
    let whole = format!(r#"{{"name":"","csv":"{}"}}"#, "A".repeat(2 << 20));
    next.write_all(upload_head(whole.len(), &signed_in).as_bytes())
        .unwrap();
    std::thread::sleep(Duration::from_millis(100));
    next.write_all(whole.as_bytes()).unwrap();
    let got = answer(&mut next);
    assert!(got.starts_with("HTTP/1.1 400"), "{got}");
}

const SIGN_IN: &str = "/mimir.v1.AuthService/SignIn";

/// The sign-in of someone who isn't there.
fn nobody() -> pb::SignInRequest {
    pb::SignInRequest {
        email: format!("nobody-{}@example.com", id()),
        password: "a long enough one".into(),
    }
}

/// What it is told over gRPC.
async fn sign_in(to: &Channel) -> Status {
    let told = to.unary::<_, pb::SignInResponse>(SIGN_IN, &nobody()).await;
    told.unwrap_err()
}

#[test]
fn grpc_says_so_in_its_own_way() {
    let Ok(url) = std::env::var("MIMIR_TEST_DATABASE_URL") else {
        eprintln!("MIMIR_TEST_DATABASE_URL is not set; skipping");
        return;
    };
    let _one_at_a_time = serial();
    let rust = server(url.clone());
    let stalling = server_with(url, |s| s.gate = Gate::waiting(1, Guard::off(), short));
    kinetio::Runtime::new().unwrap().block_on(async {
        let to = Channel::connect(&format!("http://{}", rust.addr)).await;
        let to = to.unwrap();
        let told = sign_in(&to).await;
        assert_eq!(told.code(), Code::Unauthenticated, "{told:?}");
        let told = sign_in(&to.clone().send_gzip(true)).await;
        assert_eq!(told.code(), Code::Unimplemented, "{told:?}");
        assert!(told.message().contains("compressed requests"), "{told:?}");
        // The connection goes on after that.
        assert_eq!(sign_in(&to).await.code(), Code::Unauthenticated);
        // What a call is told that sends `messages`, but not that it is done.
        let open = async |to: &Channel, messages: &[pb::SignInRequest]| {
            let started = to.call::<pb::SignInRequest, pb::SignInResponse>(SIGN_IN);
            let mut started = started.await.unwrap();
            for message in messages {
                started.send(message).await.unwrap();
            }
            let told = timeout(Duration::from_secs(8), started.message()).await;
            told.expect("it waits for more").unwrap_err()
        };
        // One whose message is here is answered.
        let told = open(&to, &[nobody()]).await;
        assert_eq!(told.code(), Code::Unauthenticated, "{told:?}");
        // One whose message never comes is given up.
        let to = Channel::connect(&format!("http://{}", stalling.addr)).await;
        let told = open(&to.unwrap(), &[]).await;
        assert_eq!(told.code(), Code::DeadlineExceeded, "{told:?}");
    });
}

/// An empty item of a list is two bytes of a message, or three of JSON, but
/// far more in memory.
#[test]
fn a_small_request_may_not_ask_for_a_lot_of_memory() {
    let Ok(url) = std::env::var("MIMIR_TEST_DATABASE_URL") else {
        eprintln!("MIMIR_TEST_DATABASE_URL is not set; skipping");
        return;
    };
    let _one_at_a_time = serial();
    let rust = server(url.clone());
    let db = PgDb::connect(&url).unwrap();
    let email = format!("lists-{}@example.com", id());
    let who = user(&db, &team(&db, "Lists").id, &email, 3, "");
    let (_, cookie) = session(&db, &who);
    let told = |kind: &str, body: &[u8]| {
        let headers = [
            ("content-type", kind),
            ("cookie", cookie.as_str()),
            ("user-agent", CHROME),
        ];
        let path = "/mimir.v1.SolutionService/AnswerSolution";
        let got = http(rust.addr, kinetio_http::Method::Post, path, body, &headers);
        (got.status, got.text().to_owned())
    };
    // Rows for a solution that isn't there, none of which says anything.
    let packed = |rows: usize| told("application/proto", &[0x12, 0].repeat(rows));
    let written = |rows: usize| {
        let list = "{},".repeat(rows - 1);
        told(
            "application/json",
            format!(r#"{{"rows":[{list}{{}}]}}"#).as_bytes(),
        )
    };
    for few in [packed(100), written(100)] {
        assert_ne!(few.0, 429, "{few:?}");
        assert_ne!(few.0, 200, "{few:?}");
    }
    for many in [packed(1_000_000), written(1_000_000)] {
        assert_eq!(many.0, 429, "{many:?}");
        assert!(many.1.contains("resource_exhausted"), "{many:?}");
        assert!(many.1.contains("too much memory"), "{many:?}");
    }
}

#[test]
fn compressed_requests_are_refused() {
    let Ok(url) = std::env::var("MIMIR_TEST_DATABASE_URL") else {
        eprintln!("MIMIR_TEST_DATABASE_URL is not set; skipping");
        return;
    };
    let _one_at_a_time = serial();
    let rust = server(url);
    let a = rust.addr;
    // A megabyte that takes a kilobyte.
    let email = "e".repeat(1 << 20);
    let message = format!(r#"{{"email":"{email}","password":"x"}}"#);
    let mut zipped = Vec::new();
    kinetio_http::compress::gzip(
        &mut kinetio_http::compress::Deflater::new(),
        message.as_bytes(),
        &mut zipped,
    );
    let sent = |path: &str, encoding: &str| {
        let url = format!("http://{a}{path}");
        let (encoding, zipped) = (encoding.to_owned(), zipped.clone());
        kinetio::Runtime::new().unwrap().block_on(async move {
            let res = Client::new()
                .post(&url)
                .header("content-type", "application/json")
                .header("content-encoding", &encoding)
                .header("user-agent", CHROME)
                .body(zipped)
                .send()
                .await
                .unwrap();
            let reads = res.headers().get("accept-encoding").unwrap_or_default();
            let text = res.text().unwrap_or_default();
            (res.status(), reads.to_owned(), text.to_owned())
        })
    };
    let (status, reads, text) = sent(SIGN_IN, "gzip");
    assert_eq!(status, StatusCode::NOT_IMPLEMENTED, "{text}");
    assert_eq!(reads, "identity");
    assert_eq!(
        text,
        r#"{"code":"unimplemented","message":"This server doesn't read compressed requests. Send it again without compression."}"#
    );
    for encoding in ["gzip", "br"] {
        let (status, reads, text) = sent("/v1/chat/completions", encoding);
        assert_eq!(status, StatusCode::UNSUPPORTED_MEDIA_TYPE, "{text}");
        assert_eq!(reads, "identity");
        assert!(text.contains("compressed requests"), "{text}");
    }
}
