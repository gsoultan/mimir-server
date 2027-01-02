// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::time::Duration;

use kinetio::time::timeout;
use kinetio_http::codec::h1::{parse_head, Limits};
use kinetio_http::Headers;

use super::wire::{ask, serve, BOTH, LONG};
use super::*;
use crate::keeping::keep;
use crate::predict::places::Places;

/// Answers by path, plainly or as a stream.
struct Sample;

impl Service for Sample {
    async fn call(&self, req: Request<'_>) -> Response {
        match req.path() {
            "/boom" => panic!("no luck"),
            "/slow" => kinetio::time::sleep(Duration::from_secs(60)).await,
            "/traced" => {
                let sent = mimir_trace::inject();
                let parent = sent.get(PARENT).map_or("", String::as_str);
                return Response::text(parent.to_owned());
            }
            _ => {}
        }
        let id = request_id::current().unwrap();
        Response::text(id.to_string())
    }

    fn is_stream(&self, req: &Request<'_>) -> bool {
        req.path().starts_with("/stream")
    }

    async fn call_stream(&self, req: Request<'_>, _: BodyReader, mut out: ResponseWriter) {
        match req.path() {
            "/stream/boom" => panic!("no luck"),
            "/stream/half" => {
                out.write(b"half").await.unwrap();
                kinetio::time::sleep(Duration::from_millis(1)).await;
                panic!("no luck");
            }
            "/stream/gives/up" => {
                out.write(b"half").await.unwrap();
                kinetio::time::sleep(Duration::from_millis(1)).await;
                return out.abort();
            }
            // Before anything of it has been sent.
            "/stream/gives/up/first" => {
                out.send_head(StatusCode::CREATED, HeaderList::new());
                return out.abort();
            }
            "/stream/said" => {
                out.send_sized_head(StatusCode::OK, HeaderList::new(), 9);
                if req.method() != Method::Head {
                    out.write(b"all of it").await.unwrap();
                }
                return out.finish(None);
            }
            "/stream/short" => {
                out.send_sized_head(StatusCode::OK, HeaderList::new(), 9);
                out.write(b"half").await.unwrap();
                kinetio::time::sleep(Duration::from_millis(1)).await;
                return out.finish(None);
            }
            "/stream/head" => return out.respond(StatusCode::NO_CONTENT, HeaderList::new()),
            _ => {}
        }
        let mut trailers = HeaderList::new();
        trailers.insert("grpc-status", "0").unwrap();
        out.send_head(StatusCode::CREATED, HeaderList::new());
        // More than one side holds for the other.
        for _ in 0..40 {
            if out.write(&[b'x'; 10_000]).await.is_err() {
                return;
            }
        }
        out.finish(Some(trailers));
    }
}

fn watched() -> (Watched<Sample>, Arc<Metrics>) {
    let metrics = Arc::new(Metrics::new());
    let watching = Watching::Everything(metrics.clone());
    (Watched::new(Sample, watching), metrics)
}

fn request(path: &str) -> Request<'_> {
    Request::new(Method::Get, path, Version::Http2, Headers::empty(), b"")
}

fn count(m: &Metrics, code: &str) -> u64 {
    let labels = [("code", code), ("method", "GET"), ("route", "ui")];
    m.http_requests.get(&labels)
}

/// What a streamed answer came to.
#[derive(Debug, Default)]
struct Got {
    status: u16,
    id: Option<String>,
    body: usize,
    trailers: usize,
    /// It didn't end, but broke off.
    broken: bool,
}

/// Reads a streamed answer as a transport does.
async fn read(service: &Watched<Sample>, path: &str) -> Got {
    let (body, writer, transport) = exchange();
    let work = service.call_stream(request(path), body, writer);
    let reading = async {
        let head = next(&transport, start).await.expect("a head");
        let mut got = Got {
            status: head.status.as_u16(),
            id: head.headers.get(request_id::HEADER).map(str::to_owned),
            ..Got::default()
        };
        if head.end {
            return got;
        }
        loop {
            match next(&transport, part).await {
                Part::Body(part) => got.body += part.len(),
                Part::End(trailers) => {
                    got.trailers = trailers.map_or(0, |t| t.len());
                    return got;
                }
                Part::Broken => {
                    got.broken = true;
                    return got;
                }
            }
        }
    };
    kinetio::future::join(work, reading).await.1
}

#[test]
fn every_answer_has_the_id_its_handler_saw() {
    let (service, metrics) = watched();
    kinetio::Runtime::new().unwrap().block_on(async {
        let answer = service.call(request("/a")).await;
        let id = answer.headers().get("x-request-id").unwrap();
        assert_eq!(
            (id.len(), id.as_bytes()),
            (36, answer.body_ref().as_bytes())
        );
    });
    assert_eq!(count(&metrics, "200"), 1);
}

#[test]
fn streams_pass_whole() {
    let (service, metrics) = watched();
    kinetio::Runtime::new().unwrap().block_on(async {
        let got = read(&service, "/stream").await;
        assert_eq!((got.status, got.body, got.trailers), (201, 400_000, 1));
        assert_eq!(got.id.unwrap().len(), 36);
        let head = read(&service, "/stream/head").await;
        assert_eq!((head.status, head.body), (204, 0));
    });
    assert_eq!((count(&metrics, "201"), count(&metrics, "204")), (1, 1));
}

#[test]
fn a_handler_that_breaks_answers_500() {
    let (service, metrics) = watched();
    let before = crate::background::panics();
    kinetio::Runtime::new().unwrap().block_on(async {
        let answer = service.call(request("/boom")).await;
        assert_eq!(answer.status_code().as_u16(), 500);
        let said = String::from_utf8_lossy(answer.body_ref().as_bytes()).into_owned();
        assert_eq!(said, format!("{}\n", BROKE.words));
        assert!(answer.headers().get("x-request-id").is_some());
        let got = read(&service, "/stream/boom").await;
        assert_eq!((got.status, got.body), (500, BROKE.words.len() + 1));
        // Half an answer is cut off rather than ended.
        assert!(read(&service, "/stream/half").await.broken);
    });
    assert!(crate::background::panics() >= before + 3);
    let errors = [("method", "GET"), ("route", "ui")];
    assert_eq!(metrics.http_errors.get(&errors), 2);
}

/// The caller sees that an answer isn't whole, whichever way that came
/// about, and that one is.
#[test]
fn a_part_of_an_answer_never_looks_whole() {
    kinetio::Runtime::new().unwrap().block_on(async {
        let at = serve(watched().0);
        for over in BOTH {
            for path in ["/stream/half", "/stream/gives/up", "/stream/short"] {
                let mut cut = ask(at, over, ("GET", path), &[]).await;
                assert_eq!(cut.status, 200, "{over:?} {path}");
                let got = timeout(LONG, cut.body()).await.unwrap();
                assert!(got.is_err(), "{over:?} {path}: {got:?}");
            }
            // One given up before any of it was sent is an error like any.
            let mut none = ask(at, over, ("GET", "/stream/gives/up/first"), &[]).await;
            assert_eq!(none.status, 500, "{over:?}");
            let words = format!("{}\n", BROKE.words).into_bytes();
            assert_eq!(none.body().await.unwrap(), words, "{over:?}");

            let mut whole = ask(at, over, ("GET", "/stream/said"), &[]).await;
            assert_eq!(whole.body().await.unwrap(), b"all of it", "{over:?}");
            let mut head = ask(at, over, ("HEAD", "/stream/said"), &[]).await;
            assert_eq!(head.body().await.unwrap(), b"", "{over:?}");
            // The library doesn't say it over HTTP/2.
            if over == wire::Over::Http1 {
                for said in [
                    whole.header("content-length"),
                    head.header("content-length"),
                ] {
                    assert_eq!(said, Some("9"));
                }
            }
        }
    });
}

/// More than any connection holds for a caller who doesn't read.
const LARGE: usize = 32 << 20;

/// Answers with `size` bytes, handed over at once as the API's calls do, to
/// whoever has the only turn.
struct Large {
    size: usize,
    turns: Places,
    /// How many answers were handed over, and where in memory the last was.
    handed: Rc<Cell<(usize, usize)>>,
}

impl Service for Large {
    async fn call(&self, _: Request<'_>) -> Response {
        Response::new(StatusCode::NOT_FOUND)
    }

    fn is_stream(&self, _: &Request<'_>) -> bool {
        true
    }

    async fn call_stream(&self, _: Request<'_>, _: BodyReader, mut out: ResponseWriter) {
        keep(self.turns.take().await);
        let mut answer = vec![7; self.size];
        let at = answer.as_ptr().addr();
        if out.write_vec(&mut answer).await.is_ok() {
            out.finish(None);
            self.handed.set((self.handed.get().0 + 1, at));
        }
    }
}

/// A phone on a slow line takes long over a model, which is in memory until
/// it has it. The next one mustn't get its room before.
#[test]
fn what_a_call_keeps_lasts_until_the_caller_has_its_answer() {
    const SOON: Duration = Duration::from_millis(50);
    kinetio::Runtime::new().unwrap().block_on(async {
        for over in BOTH {
            let (turns, handed) = (Places::new(1), Rc::default());
            let large = Large {
                size: LARGE,
                turns: turns.clone(),
                handed: Rc::clone(&handed),
            };
            let at = serve(Watched::new(large, Watching::Requests));
            for (n, leaves) in [(1, false), (2, true)] {
                let mut slow = ask(at, over, ("GET", "/"), &[]).await;
                // Its handler has long done its part.
                let over_to = async {
                    while handed.get().0 < n {
                        kinetio::time::sleep(Duration::from_millis(1)).await;
                    }
                };
                timeout(LONG, over_to).await.unwrap();
                let next = timeout(SOON, turns.take()).await;
                assert!(next.is_err(), "{over:?}: its room was given away");
                if leaves {
                    drop(slow);
                } else {
                    let got = timeout(LONG, slow.body()).await.unwrap();
                    assert_eq!(got.unwrap().len(), LARGE, "{over:?}");
                }
                let next = timeout(LONG, turns.take()).await;
                assert!(next.is_ok(), "{over:?}: its room was never given back");
            }
        }
    });
}

/// Only what is large is worth a copy: the rest goes on as it is.
#[test]
fn an_ordinary_answer_isnt_copied() {
    kinetio::Runtime::new().unwrap().block_on(async {
        for size in [1000, PIECE] {
            let handed = Rc::<Cell<_>>::default();
            let large = Large {
                size,
                turns: Places::new(1),
                handed: Rc::clone(&handed),
            };
            let service = Watched::new(large, Watching::Requests);
            let (body, writer, transport) = exchange();
            let work = service.call_stream(request("/"), body, writer);
            let reading = async {
                next(&transport, start).await.expect("a head");
                match next(&transport, part).await {
                    Part::Body(part) => (part.len(), part.as_ptr().addr()),
                    _ => panic!("no body"),
                }
            };
            let got = kinetio::future::join(work, reading).await.1;
            assert_eq!(got, (size, handed.get().1));
        }
    });
}

#[test]
fn a_caller_that_leaves_is_counted() {
    let (service, metrics) = watched();
    kinetio::Runtime::new().unwrap().block_on(async {
        let call = service.call(request("/slow"));
        let left = kinetio::time::timeout(Duration::from_millis(10), call).await;
        assert!(left.is_err());
        // One that stops reading ends its handler's writing.
        let (body, writer, transport) = exchange();
        transport.close();
        service.call_stream(request("/stream"), body, writer).await;
    });
    assert_eq!((count(&metrics, "499"), count(&metrics, "201")), (1, 1));
}

/// internal/obs/trace_test.go's `TestTraceHTTPNotTracing`: spans are never
/// recorded in these tests.
#[test]
fn a_callers_trace_goes_along_without_tracing() {
    const CALLER: &str = "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01";
    let (service, _) = watched();
    let ask = async |parent: Option<&str>| {
        let line = parent.map_or(String::new(), |v| format!("Traceparent: {v}\r\n"));
        let head = format!("GET /traced HTTP/1.1\r\nHost: a\r\n{line}\r\n");
        let mut index = [Default::default(); 4];
        let read = parse_head(head.as_bytes(), &mut index, &Limits::default());
        let found = &index[..read.unwrap().unwrap().header_count];
        let headers = Headers::new(head.as_bytes(), found);
        let request = Request::new(Method::Get, "/traced", Version::Http11, headers, b"");
        let answer = service.call(request).await;
        let named = answer.headers().get(TRACED).map(str::to_owned);
        let carried = String::from_utf8_lossy(answer.body_ref().as_bytes()).into_owned();
        (carried, named)
    };
    kinetio::Runtime::new().unwrap().block_on(async {
        let traced = (CALLER.to_owned(), Some(CALLER.to_owned()));
        assert_eq!(ask(Some(CALLER)).await, traced);
        assert_eq!(ask(None).await, (String::new(), None));
        assert_eq!(ask(Some("junk")).await, (String::new(), None));
    });
}

#[test]
fn routes_are_a_fixed_set() {
    for (path, name) in [
        ("/healthz", "/healthz"),
        ("/api/uploads", "/api/uploads"),
        ("/api/uploads/0123-4", "/api/uploads"),
        ("/mimir.v1.AuthService/Login", "rpc"),
        ("/grpc.health.v1.Health/Check", "rpc"),
        ("/v1/models", "openai"),
        ("/mcp", "mcp"),
        ("/api/ask-data", "ask-data"),
        ("/auth/sso/start", "sso"),
        ("/api/scorings/x/results", "ui"),
        ("/made/up", "ui"),
    ] {
        assert_eq!(route(path), name, "{path}");
    }
}
