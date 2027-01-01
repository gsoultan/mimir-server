// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! A console that serves on its own, from the outside.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod process;

use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::{Duration, Instant};

use process::http::{console, Client};
use process::{base, port, Folder, Fresh};

#[test]
fn https_with_its_own_certificate() {
    let Some(base) = base() else { return };
    let (db, data) = (Fresh::new(&base, "tls"), Folder::new("tls"));
    let at = port();
    let server = console(&db, &data, at, &["-tls-auto"]);
    let client = Client::secure(at, &format!("{}/tls/console.crt", data.0));
    let ok = client.get("/healthz", "");
    assert_eq!((ok.status, ok.text().as_str()), (200, "ok\n"));
    assert_eq!(
        ok.header("strict-transport-security"),
        "max-age=31536000; includeSubDomains"
    );
    let cookie = client.sign_in();
    assert!(cookie.starts_with("__Host-mimir_session="), "{cookie}");
    assert!(cookie.contains("; Secure"), "{cookie}");
    // Nothing answers without TLS on that address.
    assert_ne!(Client::plain(at).get("/healthz", "").status, 200);
    let log = server.log.join("\n");
    assert!(log.contains(r#""tls":true"#), "{log}");
    server.terminate();
    assert!(server.end().0.success());
}

/// A core stays on its CPU to answer fast, and a thread starts out where
/// the one that started it is: unless told otherwise, all that a core
/// starts would run on that one CPU.
#[test]
#[cfg(target_os = "linux")]
fn only_the_cores_stay_on_one_cpu() {
    let Some(base) = base() else { return };
    let (db, data) = (Fresh::new(&base, "cpus"), Folder::new("cpus"));
    let at = port();
    let server = console(&db, &data, at, &[]);
    // Checks a password on a helper thread.
    Client::plain(at).sign_in();
    let threads = server.threads();
    let named = |what| {
        threads
            .iter()
            .filter(move |(name, _)| name.starts_with(what))
    };
    let cpus = mimir_os::cpus::count();
    assert_eq!(named("kinetio-core-").count(), cpus, "{threads:?}");
    assert_eq!(named("looma-").count(), cpus - 1, "{threads:?}");
    assert_ne!(named("kinetio-blockin").count(), 0, "{threads:?}");
    assert!(
        named("kinetio-core-").all(|(_, on)| on.parse::<u32>().is_ok()),
        "{threads:?}"
    );
    // A thread that has only just started is about to let go.
    let until = Instant::now() + Duration::from_secs(5);
    loop {
        let mut others = server.threads();
        others.retain(|(name, _)| !name.starts_with("kinetio-core-"));
        let all = others.first().map(|(_, on)| on.clone());
        others.retain(|(_, on)| Some(on) != all.as_ref());
        if others.is_empty() {
            break;
        }
        assert!(Instant::now() < until, "{others:?} and not on {all:?}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn backup_download() {
    let Some(base) = base() else { return };
    let (db, data) = (Fresh::new(&base, "download"), Folder::new("download"));
    let at = port();
    let server = console(&db, &data, at, &[]);
    let client = Client::plain(at);
    let cookie = client.sign_in();
    assert!(
        cookie.starts_with("mimir_session=") && !cookie.contains("Secure"),
        "{cookie}"
    );
    let cookie = format!("cookie: {}\r\n", cookie.split(';').next().unwrap());
    let out = client.get("/api/backup", "");
    assert_eq!(out.status, 403);
    assert_eq!(out.text(), "Sign in as an admin to download a backup.\n");
    let key = client.get("/api/backup", "authorization: Bearer mimir_nope\r\n");
    assert_eq!(key.status, 403);
    let elsewhere = format!("{cookie}origin: https://evil.example\r\n");
    let site = client.get("/api/backup", &elsewhere);
    assert_eq!(site.status, 403, "{}", site.text());
    assert_eq!(client.send("POST", "/api/backup", &cookie, "").status, 405);

    let dump = client.get("/api/backup", &cookie);
    assert_eq!(dump.status, 200, "{}", dump.text());
    assert!(
        dump.body.starts_with(b"PGDMP"),
        "{} {:?}",
        dump.head,
        &dump.body[..20]
    );
    assert_eq!(dump.header("content-length"), dump.body.len().to_string());
    assert_eq!(dump.header("cache-control"), "no-store");
    assert_eq!(dump.header("x-content-type-options"), "nosniff");
    let name = dump.header("content-disposition");
    assert!(
        name.starts_with("attachment; filename=\"mimir-20") && name.ends_with(".dump\""),
        "{name}"
    );
    drop(server);
}

/// What is under way when the server is told to stop has time to finish.
#[test]
fn a_file_being_sent_is_taken_in_before_a_stop() {
    let Some(base) = base() else { return };
    let (db, data) = (Fresh::new(&base, "stopping"), Folder::new("stopping"));
    let at = port();
    let mut server = console(&db, &data, at, &[]);
    let cookie = Client::plain(at).sign_in();
    let cookie = cookie.split(';').next().unwrap();
    let file = [7u8; 200_000];
    let head = format!(
        "POST /api/uploads HTTP/1.1\r\nhost: localhost:{at}\r\ncookie: {cookie}\r\n\
         content-type: application/octet-stream\r\ncontent-length: {}\r\n\r\n",
        file.len()
    );
    let mut tcp = TcpStream::connect(("127.0.0.1", at)).unwrap();
    tcp.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    tcp.write_all(head.as_bytes()).unwrap();
    tcp.write_all(&file[..100_000]).unwrap();
    std::thread::sleep(Duration::from_millis(300));
    server.terminate();
    server.wait_for(r#""msg":"shutting down""#);
    std::thread::sleep(Duration::from_secs(6));
    tcp.write_all(&file[100_000..]).unwrap();
    let mut answer = String::new();
    tcp.read_to_string(&mut answer).unwrap();
    assert!(answer.starts_with("HTTP/1.1 200 "), "{answer}");
    assert!(answer.contains(r#""upload":"#), "{answer}");
    let (status, log) = server.end();
    assert!(status.success(), "{log:?}");
}

#[test]
fn requests_are_counted_and_logged() {
    let Some(base) = base() else { return };
    let (db, data) = (Fresh::new(&base, "obs"), Folder::new("obs"));
    let at = port();
    let mut server = console(&db, &data, at, &["-metrics-token", "s3cret"]);
    let client = Client::plain(at);
    let kept = client.get("/made/up", "x-request-id: trace-42\r\n");
    assert_eq!(kept.header("x-request-id"), "trace-42");
    let made = client.get("/healthz", "x-request-id: not one\r\n");
    assert_eq!(made.header("x-request-id").len(), 36, "{}", made.head);
    client.sign_in();
    let json = "content-type: application/json\r\n";
    let list = "/mimir.v1.UserService/ListUsers";
    let refused = client.send("POST", list, &format!("{json}x-request-id: r-1\r\n"), "{}");
    assert_eq!(refused.status, 401, "{}", refused.text());
    assert_eq!(refused.header("x-request-id"), "r-1");
    let nothing = "/mimir.v1.UserService/MadeUp";
    client.send("POST", nothing, json, "{}");

    let closed = client.get("/metrics", "");
    assert_eq!(
        (closed.status, closed.text().as_str()),
        (401, "unauthorized\n")
    );
    assert_eq!(
        closed.header("www-authenticate"),
        r#"Bearer realm="metrics""#
    );
    let wrong = client.get("/metrics", "authorization: Bearer s3cre\r\n");
    assert_eq!(wrong.status, 401);
    let scrape = client.get("/metrics", "authorization: Bearer s3cret\r\n");
    assert_eq!(scrape.status, 200);
    assert!(scrape
        .header("content-type")
        .starts_with("text/plain; version=0.0.4"));
    let text = scrape.text();
    for line in [
        r#"mimir_http_requests_total{code="401",method="GET",route="/metrics"} 2"#,
        r#"mimir_http_requests_total{code="401",method="POST",route="rpc"} 1"#,
        r#"mimir_rpc_requests_total{code="unauthenticated",procedure="/mimir.v1.UserService/ListUsers"} 1"#,
        r#"mimir_rpc_errors_total{code="unauthenticated",procedure="/mimir.v1.UserService/ListUsers"} 1"#,
        r#"mimir_rpc_requests_total{code="ok",procedure="/mimir.v1.AuthService/SignIn"} 1"#,
        r#"mimir_rpc_duration_seconds_count{procedure="/mimir.v1.AuthService/SignIn"} 1"#,
        "mimir_models_loaded 0",
        "mimir_memory_pressure 0",
        "mimir_panics_recovered_total 0",
    ] {
        assert!(text.lines().any(|l| l == line), "no {line} in\n{text}");
    }
    assert!(!text.contains("MadeUp"), "{text}");
    assert!(text.contains("\nprocess_resident_memory_bytes "), "{text}");

    server.wait_for(r#""path":"/metrics""#);
    let log = server.log.join("\n");
    let line = server
        .log
        .iter()
        .find(|l| l.contains(r#""request_id":"r-1""#))
        .unwrap_or_else(|| panic!("no line for r-1 in\n{log}"));
    assert!(
        line.contains(&format!(
            r#""level":"INFO","msg":"request","method":"POST","path":"{list}","proto":"HTTP/1.1","status":401,"duration_ms":"#
        )),
        "{line}"
    );
    assert!(!log.contains(r#""path":"/healthz""#), "{log}");
    server.terminate();
    assert!(server.end().0.success());
}
