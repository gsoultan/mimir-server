// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What stands in front of the API: the web app's pages and files, the
//! security headers, and what is refused before anything is asked.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::net::SocketAddr;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::mpsc;
use std::thread::JoinHandle;
use std::time::Duration;

use kinetio_http::client::Client;
use kinetio_http::grpc::{Health, Routes};
use kinetio_http::{serve_on, Config, Service, Shutdown, StatusCode};
use mimir_server::front::Front;
use mimir_server::health;
use mimir_server::memguard::Guard;
use mimir_server::proxies::Proxies;
use mimir_server::ui::Ui;

struct Running {
    addr: SocketAddr,
    shutdown: Shutdown,
    thread: Option<JoinHandle<()>>,
}

impl Running {
    fn start<S, F>(make: F) -> Running
    where
        S: Service + 'static,
        F: FnOnce() -> S + Send + 'static,
    {
        let shutdown = Shutdown::new();
        let handle = shutdown.clone();
        let (tx, rx) = mpsc::channel();
        let thread = std::thread::spawn(move || {
            kinetio::Runtime::new().unwrap().block_on(async move {
                let listener = kinetio::net::TcpListener::bind("127.0.0.1:0").unwrap();
                tx.send(listener.local_addr().unwrap()).unwrap();
                serve_on(listener, make(), Config::default(), Some(handle))
                    .await
                    .unwrap();
            });
        });
        let addr = rx.recv_timeout(Duration::from_secs(10)).unwrap();
        Running {
            addr,
            shutdown,
            thread: Some(thread),
        }
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        self.shutdown.shutdown();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// A built web app with an index, a fingerprinted script and its gzip copy.
/// Each call gets its own folder: tests run at once, and rewriting a file
/// another test is reading would hand it an empty page.
fn web_dir() -> PathBuf {
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("mimir-front-test-{}-{n}", std::process::id()));
    std::fs::create_dir_all(dir.join("assets")).unwrap();
    std::fs::write(
        dir.join("index.html"),
        "<!doctype html><title>mimir</title>",
    )
    .unwrap();
    std::fs::write(dir.join("assets/app.js"), "console.log(1)").unwrap();
    std::fs::write(dir.join("assets/app.js.gz"), "pretend-gzip").unwrap();
    dir
}

/// The front with nothing but the health checks behind it.
fn front() -> Running {
    front_of(true)
}

/// The same of a server that is set up, or isn't yet.
fn front_of(set_up: bool) -> Running {
    let web = web_dir();
    Running::start(move || {
        let proxies = Rc::new(Proxies::parse("").unwrap());
        let local = Routes::new()
            .add_service(Health::new())
            .fallback(health::router(
                health::Database::new(None),
                health::Database::new(None),
                Guard::off(),
            ));
        let front = Front::new(local, Ui::new(web), proxies);
        if set_up {
            front
        } else {
            front.not_yet(Default::default())
        }
    })
}

fn run<F: std::future::Future>(f: F) -> F::Output {
    kinetio::Runtime::new().unwrap().block_on(f)
}

/// Text of a GET through the HTTP/1.1 client, with `headers`.
fn get_text(url: &str, headers: &[(&str, &str)]) -> (StatusCode, String, Vec<(String, String)>) {
    let url = url.to_owned();
    let headers: Vec<(String, String)> = headers
        .iter()
        .map(|(n, v)| ((*n).to_owned(), (*v).to_owned()))
        .collect();
    run(async move {
        let mut req = Client::new().get(&url);
        for (n, v) in &headers {
            req = req.header(n, v);
        }
        let res = req.send().await.unwrap();
        let out: Vec<(String, String)> = res
            .headers()
            .iter()
            .map(|(n, v)| (n.to_owned(), v.to_owned()))
            .collect();
        (res.status(), res.text().unwrap_or_default().to_owned(), out)
    })
}

fn header<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(n, _)| n.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.as_str())
}

#[test]
fn serves_the_web_app_itself() {
    let server = front();
    let base = format!("http://{}", server.addr);

    let (status, body, headers) = get_text(&format!("{base}/models/abc"), &[]);
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("<title>mimir</title>"));
    assert_eq!(header(&headers, "cache-control"), Some("no-cache"));
    assert_eq!(header(&headers, "x-frame-options"), Some("DENY"));
    assert!(header(&headers, "content-security-policy").is_some());

    let (status, body, headers) = get_text(
        &format!("{base}/assets/app.js"),
        &[("accept-encoding", "gzip")],
    );
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, "pretend-gzip");
    assert_eq!(header(&headers, "content-encoding"), Some("gzip"));
    assert_eq!(
        header(&headers, "content-type"),
        Some("text/javascript; charset=utf-8")
    );
    assert_eq!(
        header(&headers, "cache-control"),
        Some("public, max-age=31536000, immutable")
    );

    let (_, body, headers) = get_text(
        &format!("{base}/assets/app.js"),
        &[("accept-encoding", "gzip;q=0")],
    );
    assert_eq!(body, "console.log(1)");
    assert_eq!(header(&headers, "vary"), Some("Accept-Encoding"));

    let (status, _, _) = get_text(&format!("{base}/assets/missing.js"), &[]);
    assert_eq!(status, StatusCode::NOT_FOUND);

    // A call nobody serves isn't a page of the app.
    let (status, _, _) = get_text(&format!("{base}/api/whoami"), &[]);
    assert_eq!(status, StatusCode::NOT_FOUND);
}

/// The first line of the answer to a POST whose body never ends, as that of
/// a gRPC stream doesn't before its caller is answered.
fn answer_to_endless(at: SocketAddr, path: &str) -> String {
    use std::io::{BufRead as _, BufReader, Write as _};
    let mut s = std::net::TcpStream::connect(at).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    let head = format!(
        "POST {path} HTTP/1.1\r\nHost: a\r\nContent-Type: application/grpc\r\n\
         Transfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n"
    );
    s.write_all(head.as_bytes()).unwrap();
    let mut line = String::new();
    BufReader::new(s).read_line(&mut line).unwrap();
    line.trim_end().to_owned()
}

#[test]
fn what_nobody_serves_is_answered_before_its_body_ends() {
    let server = front();
    for path in [
        "/mimir.v1.ModelService/Nope",
        "/grpc.reflection.v1.ServerReflection/ServerReflectionInfo",
        "/api/nope",
    ] {
        let line = answer_to_endless(server.addr, path);
        assert_eq!(line, "HTTP/1.1 404 Not Found", "{path}");
    }
    // The web app takes no POST.
    let line = answer_to_endless(server.addr, "/models");
    assert!(line.starts_with("HTTP/1.1 4"), "{line}");

    let early = front_of(false);
    let line = answer_to_endless(early.addr, "/mimir.v1.WorkerService/Link");
    assert_eq!(line, "HTTP/1.1 503 Service Unavailable");
}

#[test]
fn refuses_a_cross_site_request_with_a_session() {
    let server = front();
    let (status, body, _) = get_text(
        &format!("http://{}/", server.addr),
        &[
            ("cookie", "mimir_session=abc"),
            ("sec-fetch-site", "cross-site"),
        ],
    );
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(body.contains("Cross-site"));
    let (status, _, _) = get_text(
        &format!("http://{}/", server.addr),
        &[
            ("cookie", "mimir_session=abc"),
            ("sec-fetch-site", "same-origin"),
        ],
    );
    assert_eq!(status, StatusCode::OK);
}

#[test]
fn without_a_database_it_is_up_but_not_ready() {
    let server = front();
    let (status, _, _) = get_text(&format!("http://{}/readyz", server.addr), &[]);
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    let (status, _, _) = get_text(&format!("http://{}/healthz", server.addr), &[]);
    assert_eq!(status, StatusCode::OK);
}
