// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The Rust server in front of a stand-in for the Go server: what it
//! passes on, what it answers itself, and what it says when the server
//! behind it is gone. docs/rust-port.md has the check against the real
//! Go server.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::net::SocketAddr;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::mpsc;
use std::thread::JoinHandle;
use std::time::Duration;

use kinetio_http::client::{Client, Http2Client};
use kinetio_http::grpc::{Health, Routes};
use kinetio_http::routing::{get, stream};
use kinetio_http::stream::{BodyReader, ResponseWriter};
use kinetio_http::{
    serve_on, Config, HeaderList, Method, Request, Response, Router, Service, Shutdown, StatusCode,
};
use mimir_server::front::Front;
use mimir_server::health;
use mimir_server::memguard::Guard;
use mimir_server::proxies::Proxies;
use mimir_server::ui::Ui;
use mimir_server::upstream::Upstream;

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

/// The stand-in Go server: says what it was sent, and echoes a stream with
/// trailers, as a gRPC call has them.
fn go_server() -> Running {
    Running::start(|| {
        Router::new()
            .route(
                "/api/whoami",
                get(async |req: Request<'_>| {
                    let h = |name| req.header(name).unwrap_or("-").to_owned();
                    Response::text(format!(
                        "host={} xff={} xfp={} cookie={} connection={}",
                        h("host"),
                        h("x-forwarded-for"),
                        h("x-forwarded-proto"),
                        h("cookie"),
                        h("x-hop"),
                    ))
                    .header("x-from", "go")
                }),
            )
            .route(
                "/mimir.v1.TestService/Echo",
                stream(
                    Method::Post,
                    async |_: Request<'_>, mut body: BodyReader, mut out: ResponseWriter| {
                        let mut headers = HeaderList::new();
                        headers.insert("content-type", "application/grpc").unwrap();
                        out.send_head(StatusCode::OK, headers);
                        let mut piece = Vec::new();
                        while let Ok(1..) = body.read(&mut piece).await {
                            if out.write_vec(&mut piece).await.is_err() {
                                return;
                            }
                        }
                        let mut trailers = HeaderList::new();
                        trailers.insert("grpc-status", "0").unwrap();
                        trailers.insert("grpc-message", "echoed").unwrap();
                        out.finish(Some(trailers));
                    },
                ),
            )
    })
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

/// The Rust server, in front of `upstream` when there is one.
fn front(upstream: Option<SocketAddr>, trusted: &str) -> Running {
    let web = web_dir();
    let trusted = trusted.to_owned();
    Running::start(move || {
        let proxies = Rc::new(Proxies::parse(&trusted).unwrap());
        let upstream = upstream.map(|a| Upstream::new(&format!("http://{a}"), proxies.clone()));
        let local = Routes::new()
            .add_service(Health::new())
            .fallback(health::router(
                health::Database::new(None),
                upstream.clone(),
                Guard::off(),
            ));
        Front::new(local, Ui::new(web), upstream, proxies)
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
fn passes_calls_on_with_the_clients_host() {
    let go = go_server();
    let rust = front(Some(go.addr), "");
    let (status, body, headers) = get_text(
        &format!("http://{}/api/whoami", rust.addr),
        &[
            ("x-forwarded-for", "6.6.6.6"),
            ("cookie", "mimir_session=abc"),
            ("connection", "x-hop"),
            ("x-hop", "secret"),
        ],
    );
    assert_eq!(status, StatusCode::OK);
    assert_eq!(header(&headers, "x-from"), Some("go"));
    // The host the client asked for, not the Go server's; no word from an
    // untrusted client about where it is (and, from this machine, none of
    // our own); the cookie passed on; a hop-by-hop header dropped.
    assert_eq!(
        body,
        format!(
            "host={} xff=- xfp=- cookie=mimir_session=abc connection=-",
            rust.addr
        )
    );
}

#[test]
fn a_trusted_proxys_word_is_passed_on() {
    let go = go_server();
    let rust = front(Some(go.addr), "127.0.0.1");
    let (_, body, _) = get_text(
        &format!("http://{}/api/whoami", rust.addr),
        &[
            ("x-forwarded-for", "6.6.6.6"),
            ("x-forwarded-proto", "https"),
        ],
    );
    assert!(body.contains("xff=6.6.6.6, 127.0.0.1 xfp=https"), "{body}");
}

#[test]
fn streams_both_ways_with_trailers() {
    let go = go_server();
    let rust = front(Some(go.addr), "");
    let url = format!("http://{}", rust.addr);
    run(async move {
        let client = Http2Client::connect(&url, None).await.unwrap();
        let mut headers = HeaderList::new();
        headers.insert("content-type", "application/grpc").unwrap();
        headers.insert("te", "trailers").unwrap();
        let stream = Rc::new(
            client
                .request("POST", "/mimir.v1.TestService/Echo", &headers, false)
                .await
                .unwrap(),
        );
        // More than the flow-control windows hold: it finishes only if the
        // proxy sends and receives at once.
        const TOTAL: usize = 4 << 20;
        let writer = {
            let stream = stream.clone();
            kinetio::spawn(async move {
                let piece = vec![9u8; 32 * 1024];
                for _ in 0..TOTAL / piece.len() {
                    stream.write(&piece).await.unwrap();
                }
                stream.finish();
            })
        };
        let (status, head) = stream.response().await.unwrap();
        assert_eq!(status, StatusCode::OK);
        assert_eq!(head.get("content-type"), Some("application/grpc"));
        let (mut total, mut piece) = (0, Vec::new());
        loop {
            piece.clear();
            match stream.read(&mut piece).await.unwrap() {
                0 => break,
                n => total += n,
            }
        }
        writer.await.unwrap();
        assert_eq!(total, TOTAL);
        let trailers = stream.trailers().expect("trailers");
        assert_eq!(trailers.get("grpc-status"), Some("0"));
        assert_eq!(trailers.get("grpc-message"), Some("echoed"));
    });
}

#[test]
fn serves_the_web_app_itself() {
    let rust = front(None, "");
    let base = format!("http://{}", rust.addr);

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

    // Without a Go server, what it would answer is not found here.
    let (status, _, _) = get_text(&format!("{base}/api/whoami"), &[]);
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[test]
fn refuses_a_cross_site_request_with_a_session() {
    let rust = front(None, "");
    let (status, body, _) = get_text(
        &format!("http://{}/", rust.addr),
        &[
            ("cookie", "mimir_session=abc"),
            ("sec-fetch-site", "cross-site"),
        ],
    );
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(body.contains("Cross-site"));
    let (status, _, _) = get_text(
        &format!("http://{}/", rust.addr),
        &[
            ("cookie", "mimir_session=abc"),
            ("sec-fetch-site", "same-origin"),
        ],
    );
    assert_eq!(status, StatusCode::OK);
}

#[test]
fn says_so_when_the_go_server_is_gone() {
    // An address nothing listens on: bind, note it, let it go.
    let gone = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    let rust = front(Some(gone), "");
    let (status, body, headers) = get_text(&format!("http://{}/api/whoami", rust.addr), &[]);
    assert_eq!(status, StatusCode::BAD_GATEWAY);
    assert_eq!(header(&headers, "content-type"), Some("application/json"));
    assert!(body.contains("\"code\":\"unavailable\""), "{body}");
    let (status, _, _) = get_text(&format!("http://{}/readyz", rust.addr), &[]);
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    let (status, _, _) = get_text(&format!("http://{}/healthz", rust.addr), &[]);
    assert_eq!(status, StatusCode::OK);
}

kakarot::grpc_service!(SplitService = "mimir.v1.SplitService");

/// A method served here for some requests: "go" is passed on, "big" is a
/// long answer that has to be relayed in pieces, anything else is answered.
fn split_front(upstream: SocketAddr) -> Running {
    use mimir_api::mimir::v1 as pb;
    Running::start(move || {
        let proxies = Rc::new(Proxies::parse("").unwrap());
        let upstream = Upstream::new(&format!("http://{upstream}"), proxies.clone());
        let svc = kakarot::grpcx::Service::<SplitService>::new(&[]);
        svc.unary(
            "Pick",
            kakarot::Endpoint::new(
                async |ctx: kakarot::Ctx,
                       req: pb::ListTablesRequest|
                       -> kakarot::Result<pb::ListTablesResponse> {
                    let name = match req.connection_id.as_str() {
                        "go" => return Err(mimir_server::front::pass_to_go(&ctx, "not here")),
                        "big" => "x".repeat(300_000),
                        other => format!("here {other}"),
                    };
                    Ok(pb::ListTablesResponse {
                        tables: vec![pb::DbTable {
                            name,
                            ..Default::default()
                        }],
                    })
                },
            ),
        );
        let local = Routes::new().add_service(svc);
        Front::new(local, Ui::new(web_dir()), Some(upstream), proxies)
            .partly(["/mimir.v1.SplitService/Pick".to_owned()])
    })
}

/// The stand-in Go server's side of the split method: says what it got.
fn split_go() -> Running {
    Running::start(|| {
        Router::new().route(
            "/mimir.v1.SplitService/Pick",
            stream(
                Method::Post,
                async |_: Request<'_>, mut body: BodyReader, out: ResponseWriter| {
                    let mut got = Vec::new();
                    while let Ok(1..) = body.read(&mut got).await {}
                    let mut headers = HeaderList::new();
                    headers.insert("content-type", "application/json").unwrap();
                    headers.insert("x-from", "go").unwrap();
                    let mut out = out;
                    out.send_head(StatusCode::OK, headers);
                    let mut answer = format!(
                        r#"{{"tables":[{{"name":"go saw {}"}}]}}"#,
                        String::from_utf8_lossy(&got).replace('"', "'")
                    )
                    .into_bytes();
                    let _ = out.write_vec(&mut answer).await;
                    out.finish(None);
                },
            ),
        )
    })
}

fn post_json(url: &str, body: &str) -> (StatusCode, String, Vec<(String, String)>) {
    let (url, body) = (url.to_owned(), body.to_owned());
    run(async move {
        let res = Client::new()
            .post(&url)
            .header("content-type", "application/json")
            .body(body.into_bytes())
            .send()
            .await
            .unwrap();
        let headers = res
            .headers()
            .iter()
            .map(|(n, v)| (n.to_owned(), v.to_owned()))
            .collect();
        (
            res.status(),
            res.text().unwrap_or_default().to_owned(),
            headers,
        )
    })
}

#[test]
fn a_method_served_in_part_passes_the_rest_on() {
    let go = split_go();
    let rust = split_front(go.addr);
    let url = format!("http://{}/mimir.v1.SplitService/Pick", rust.addr);

    let (status, body, headers) = post_json(&url, r#"{"connectionId":"one"}"#);
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, r#"{"tables":[{"name":"here one"}]}"#);
    assert_eq!(header(&headers, "x-from"), None);
    assert_eq!(header(&headers, "x-mimir-pass-to-go"), None);
    assert_eq!(header(&headers, "x-content-type-options"), Some("nosniff"));

    // Passed on whole: the Go server reads the request as it was sent.
    let (status, body, headers) = post_json(&url, r#"{"connectionId":"go"}"#);
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body,
        r#"{"tables":[{"name":"go saw {'connectionId':'go'}"}]}"#
    );
    assert_eq!(header(&headers, "x-from"), Some("go"));
    assert_eq!(header(&headers, "x-mimir-pass-to-go"), None);

    // An answer past the writer's buffer is relayed as it comes.
    let (status, body, _) = post_json(&url, r#"{"connectionId":"big"}"#);
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body.len(), 300_000 + r#"{"tables":[{"name":""}]}"#.len());
}
