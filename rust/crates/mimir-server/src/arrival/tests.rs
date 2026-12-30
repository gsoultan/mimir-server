// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::pin::Pin;
use std::rc::Rc;
use std::sync::atomic::{AtomicI64, Ordering};

use kinetio::time::{sleep, timeout};
use kinetio_http::codec::h1::{parse_head, Limits};
use kinetio_http::stream::ResponseWriter;
use kinetio_http::{Headers, Service};

use super::*;
use crate::db::Database;
use crate::front::Front;
use crate::limits::SMALL;
use crate::memguard;
use crate::proxies::Proxies;
use crate::refusal;
use crate::seen::Changes;
use crate::ui::Ui;
use crate::uploads::{BUSY, PLACE, USUAL_UPLOAD};

/// A call that anyone may make.
const SIGN_IN: &str = "/mimir.v1.AuthService/SignIn";
/// One without a file.
const CHAT: &str = "/mimir.v1.PredictService/Chat";
/// One that carries a file.
const CREATE: &str = "/mimir.v1.DatasetService/CreateDataset";

const GRPC: (&str, &str) = ("content-type", "application/grpc");
const JSON: (&str, &str) = ("content-type", "application/json");

/// No time at all: a body is taken in as far as it is here.
fn none(_: u64) -> Duration {
    Duration::ZERO
}

/// More time than a test has.
fn plenty(_: u64) -> Duration {
    Duration::from_secs(600)
}

fn arrivals(slots: usize, patience: fn(u64) -> Duration) -> Arrivals {
    Arrivals {
        gate: Gate::waiting(slots, memguard::Guard::off(), patience),
        guard: None,
    }
}

/// Takes all there is at a gate of one place.
fn fill(gate: &Arc<Gate>) -> Vec<Slot> {
    let mut taken = vec![gate.take(None).unwrap()];
    taken.extend(std::iter::from_fn(|| gate.take(Some(USUAL_UPLOAD))));
    assert!(gate.take(Some(1)).is_none());
    taken
}

impl Arrivals {
    /// What becomes of `body`, whatever is left of it.
    async fn became(&self, req: &Request<'_>, body: BodyReader) -> Result<Here, Box<Response>> {
        self.take_in(req, body).await.0
    }
}

/// Does `work`, which fails rather than wait for good.
fn run<F: Future>(work: F) -> F::Output {
    let work = timeout(Duration::from_secs(8), work);
    let done = kinetio::Runtime::new().unwrap().block_on(work);
    done.expect("something is still waited for")
}

/// A POST to `call`, or what `call` says before its address, as a
/// connection reads it. What it points to is never given back, as it is
/// only a test's.
fn request(call: &str, headers: &[(&str, &str)]) -> &'static Request<'static> {
    let (method, target) = call.split_once(' ').unwrap_or(("POST", call));
    let mut head = format!("{method} {target} HTTP/1.1\r\nhost: a\r\n");
    for (name, value) in headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    head.push_str("\r\n");
    let head: &'static [u8] = Vec::leak(head.into_bytes());
    let index = Vec::leak(vec![Default::default(); 8]);
    let limits = Limits {
        max_body: usize::MAX,
        ..Limits::default()
    };
    let read = parse_head(head, index, &limits).unwrap().unwrap();
    let headers = Headers::new(head, &index[..read.header_count]);
    let target = std::str::from_utf8(&head[read.target.0..read.target.1]).unwrap();
    let request = Request::new(read.method, target, read.version, headers, b"");
    Box::leak(Box::new(request))
}

/// A body of `n` bytes that is here already.
fn body_of(n: usize) -> BodyReader {
    let (body, _, sent) = exchange();
    sent.deliver(|into| into.resize(n, b'x'));
    sent.end();
    body
}

/// The five bytes that gRPC sends ahead of a message of `n`.
fn head_of(n: usize) -> [u8; 5] {
    let [a, b, c, d] = u32::try_from(n).unwrap().to_be_bytes();
    [0, a, b, c, d]
}

/// A body with a message of `n` bytes as gRPC sends one, here already. The
/// caller hasn't said that it is done.
fn message_of(n: usize) -> BodyReader {
    let (body, _, sent) = exchange();
    sent.deliver(|into| {
        into.extend_from_slice(&head_of(n));
        into.resize(5 + n, b'x');
    });
    body
}

/// All of `body` as its handler reads it, or `None` when it is cut short.
async fn all(mut body: BodyReader) -> Option<Vec<u8>> {
    let mut all = Vec::new();
    while body.read(&mut all).await.ok()? > 0 {}
    Some(all)
}

/// What `work` comes to, if it is done after another look at it.
async fn look<T>(mut work: Pin<&mut impl Future<Output = T>>) -> Option<T> {
    let looked = poll_fn(|cx| Poll::Ready(work.as_mut().poll(cx)));
    match looked.await {
        Poll::Ready(done) => Some(done),
        Poll::Pending => None,
    }
}

fn header<'a>(answer: &'a Response, name: &str) -> Option<&'a str> {
    answer.headers().get(name)
}

fn text(answer: &Response) -> &str {
    std::str::from_utf8(answer.body_ref().as_bytes()).unwrap()
}

/// Whether `answer` is `refusal` as Connect tells it.
fn tells(answer: &Response, refusal: &Refusal) -> bool {
    answer.status_code() == refusal.status
        && text(answer).contains(refusal.code)
        && text(answer).contains(refusal.words)
}

#[test]
fn a_body_that_is_here_isnt_timed() {
    run(async {
        let arrivals = arrivals(1, none);
        // Ahead of its handler, as over HTTP/2.
        let req = request(SIGN_IN, &[JSON]);
        let (body, slot) = arrivals.became(req, body_of(5)).await.unwrap();
        assert!(slot.is_none());
        assert_eq!(all(body).await.unwrap(), b"xxxxx");
        // In gRPC a call begins with its message, and in what Connect
        // streams: the end may come later or never.
        for kind in [GRPC, ("content-type", "application/connect+json")] {
            let req = request(SIGN_IN, &[kind]);
            let (body, _) = arrivals.became(req, message_of(3)).await.unwrap();
            assert_eq!(all(body).await.unwrap(), b"\0\0\0\0\x03xxx");
        }
        // Right behind its head, as over HTTP/1.1.
        let req = request(SIGN_IN, &[JSON, ("content-length", "5")]);
        let (body, _, sent) = exchange();
        let mut taking = pin!(arrivals.became(req, body));
        assert!(look(taking.as_mut()).await.is_none());
        sent.deliver(|into| into.extend_from_slice(b"hello"));
        sent.end();
        let (body, _) = taking.await.unwrap();
        assert_eq!(all(body).await.unwrap(), b"hello");
    });
}

#[test]
fn a_body_that_stalls_is_cut_off() {
    run(async {
        let arrivals = arrivals(1, none);
        for (path, said, takes) in [
            (SIGN_IN, "100", 0),
            (CHAT, "100000", 0),
            (CHAT, "5000000", 5),
            (CREATE, "100", 0),
            (CREATE, "5000000", 5),
        ] {
            let req = request(path, &[JSON, ("content-length", said)]);
            let (body, _, sent) = exchange();
            sent.deliver(|into| into.extend_from_slice(b"some of it"));
            let mut taking = pin!(arrivals.take_in(req, body));
            assert!(look(taking.as_mut()).await.is_none(), "{path} {said}");
            assert_eq!(arrivals.gate.taken(), takes, "{path} {said}");
            let (told, rest) = taking.await;
            let told = told.unwrap_err();
            assert!(tells(&told, &TOO_SLOW), "{path} {said}: {told:?}");
            assert!(rest.is_none(), "no more is waited for");
            // The next one has its place.
            assert_eq!(arrivals.gate.taken(), 0, "{path} {said}");
        }
        // The message of a gRPC call says its size, and one that says
        // nothing takes a place as it grows. They lose it the same way.
        let grown = vec![b'x'; 2 << 20];
        for (kind, came, takes) in [(GRPC, &head_of(2 << 20)[..], 3), (JSON, &grown, PLACE)] {
            let (body, _, sent) = exchange();
            sent.deliver(|into| into.extend_from_slice(came));
            let mut taking = pin!(arrivals.became(request(CREATE, &[kind]), body));
            assert!(look(taking.as_mut()).await.is_none());
            assert_eq!(arrivals.gate.taken(), takes, "{kind:?}");
            let told = taking.await.unwrap_err();
            if kind == GRPC {
                assert_eq!(header(&told, "grpc-status"), Some("4"));
                assert_eq!(header(&told, "grpc-message"), Some(TOO_SLOW.words));
            } else {
                assert!(tells(&told, &TOO_SLOW), "{told:?}");
            }
            assert_eq!(arrivals.gate.taken(), 0, "{kind:?}");
        }
    });
}

#[test]
fn a_trickle_is_cut_off_as_well() {
    run(async {
        // All of it has this long, however often a piece comes.
        let arrivals = arrivals(1, |_| Duration::from_millis(30));
        let (body, _, sent) = exchange();
        kinetio::spawn(async move {
            loop {
                sent.deliver(|into| into.push(b'x'));
                sleep(Duration::from_millis(1)).await;
            }
        });
        let req = request(CREATE, &[JSON, ("content-length", "5000000")]);
        let told = arrivals.became(req, body).await.unwrap_err();
        assert!(tells(&told, &TOO_SLOW), "{told:?}");
        assert_eq!(arrivals.gate.taken(), 0);
    });
}

#[test]
fn a_size_says_whether_a_place_is_needed() {
    run(async {
        let arrivals = arrivals(1, plenty);
        let slots = fill(&arrivals.gate);
        // There is no place left: up to 1 MB does without.
        for said in [Some("1048576"), None] {
            let said = said.map(|n| ("content-length", n));
            let headers: Vec<_> = [JSON].into_iter().chain(said).collect();
            let req = request(CREATE, &headers);
            let taken = arrivals.became(req, body_of(1 << 20)).await;
            assert!(taken.unwrap().1.is_none());
        }
        // More doesn't, whether it says so or not. Nothing is read of what
        // says so.
        let req = request(CREATE, &[JSON, ("content-length", "1048577")]);
        let (body, _, sent) = exchange();
        sent.deliver(|into| into.push(b'x'));
        let told = arrivals.became(req, body).await.unwrap_err();
        assert!(tells(&told, &BUSY), "{told:?}");
        assert_eq!(sent.take_consumed(), 0);
        let large = (1 << 20) + 1;
        let req = request(CREATE, &[GRPC]);
        let told = arrivals.became(req, message_of(large)).await;
        assert_eq!(header(&told.unwrap_err(), "grpc-status"), Some("8"));
        let small = arrivals.became(req, message_of(1 << 19)).await;
        assert!(small.unwrap().1.is_none());
        let grown = arrivals.became(request(CREATE, &[JSON]), body_of(large));
        assert!(tells(&grown.await.unwrap_err(), &BUSY));
        // It is held until the call is answered.
        drop(slots);
        let (body, slot) = arrivals.became(req, message_of(large)).await.unwrap();
        assert_eq!(all(body).await.unwrap().len(), 5 + large);
        assert_eq!(arrivals.gate.taken(), 2);
        drop(slot);
        assert_eq!(arrivals.gate.taken(), 0);
    });
}

#[test]
fn a_call_without_a_file_is_held_to_the_small_limit() {
    run(async {
        let arrivals = arrivals(1, plenty);
        // Others of the second one's service take 256 MB.
        for (path, most) in [
            (SIGN_IN, limits::OPEN),
            (CHAT, SMALL),
            ("/mimir.v1.SolutionService/LookupSolution", SMALL),
        ] {
            // The five bytes that gRPC sends ahead of a message are free.
            let over = most + 6;
            let req = request(path, &[JSON, ("content-length", &over.to_string())]);
            let (body, _, sent) = exchange();
            sent.deliver(|into| into.push(b'x'));
            let told = arrivals.became(req, body).await.unwrap_err();
            assert!(tells(&told, limits::too_large(path)), "{path}: {told:?}");
            assert!(text(&told).contains(&most.to_string()), "{path}: {told:?}");
            assert_eq!(sent.take_consumed(), 0, "{path}");
            let grown = arrivals.became(request(path, &[JSON]), body_of(over));
            assert!(tells(&grown.await.unwrap_err(), limits::too_large(path)));
            // The head of a message says it as well: no more is waited for.
            let (body, _, sent) = exchange();
            sent.deliver(|into| into.extend_from_slice(&head_of(most + 1)));
            let req = request(path, &[GRPC]);
            let told = arrivals.became(req, body).await.unwrap_err();
            assert_eq!(header(&told, "grpc-status"), Some("8"), "{path}");
            let (body, slot) = arrivals.became(req, message_of(most)).await.unwrap();
            assert_eq!(all(body).await.unwrap().len(), 5 + most, "{path}");
            assert_eq!(slot.is_some(), most == SMALL, "{path}");
        }
        let req = request(CREATE, &[GRPC]);
        let taken = arrivals.became(req, message_of(SMALL + 1)).await;
        assert!(taken.unwrap().1.is_some());
    });
}

#[test]
fn a_health_check_is_a_kilobyte_at_most() {
    run(async {
        let arrivals = arrivals(1, none);
        let check = "/grpc.health.v1.Health/Check";
        let told = [
            arrivals.became(
                request(check, &[JSON, ("content-length", "1030")]),
                body_of(0),
            ),
            arrivals.became(request(check, &[JSON]), body_of(1030)),
        ];
        for told in told {
            let told = told.await.unwrap_err();
            assert_eq!(told.status_code(), StatusCode::TOO_MANY_REQUESTS);
            assert!(text(&told).contains("Send at most 1024 bytes."), "{told:?}");
        }
        let taken = arrivals.became(request(check, &[GRPC]), message_of(1024));
        assert!(taken.await.is_ok());
    });
}

#[test]
fn large_ones_are_refused_while_memory_is_short() {
    run(async {
        let arrivals = Arrivals {
            gate: Gate::within(4, memguard::Guard::reading(100, || 99)),
            guard: None,
        };
        for path in [CHAT, CREATE] {
            for said in [Some("2097152"), None] {
                let said = said.map(|n| ("content-length", n));
                let headers: Vec<_> = [JSON].into_iter().chain(said).collect();
                let req = request(path, &headers);
                let told = arrivals.became(req, body_of(2 << 20)).await.unwrap_err();
                assert!(tells(&told, &LOW_MEMORY), "{told:?}");
                assert_eq!(header(&told, "retry-after"), Some("30"));
            }
            let small = arrivals.became(request(path, &[JSON]), body_of(100));
            assert!(small.await.is_ok(), "{path}");
        }
        assert_eq!(arrivals.gate.taken(), 0);
    });
}

/// Memory can run short while a file is on its way: it stays where it is
/// until there is some again, rather than take what is left.
#[test]
fn a_large_body_waits_for_memory() {
    run(async {
        let used = Arc::new(AtomicI64::new(10));
        let read = Arc::clone(&used);
        let memory = memguard::Guard::reading(100, move || read.load(Ordering::SeqCst));
        let set = |n| {
            used.store(n, Ordering::SeqCst);
            memory.measure();
        };
        let within = |patience| Arrivals {
            gate: Gate::waiting(1, memory.clone(), patience),
            guard: None,
        };
        let arrivals = within(plenty);
        let req = request(CREATE, &[JSON, ("content-length", "5000000")]);
        let (body, _, sent) = exchange();
        sent.deliver(|into| into.push(b'x'));
        let mut taking = pin!(arrivals.became(req, body));
        assert!(look(taking.as_mut()).await.is_none());
        assert_eq!(sent.take_consumed(), 1);
        set(99);
        sent.deliver(|into| into.resize(10, b'x'));
        assert!(look(taking.as_mut()).await.is_none());
        sent.deliver(|into| into.resize(20, b'x'));
        sent.end();
        assert!(look(taking.as_mut()).await.is_none());
        assert!(sent.take_consumed() <= 10, "it went on");
        set(10);
        let (body, slot) = taking.await.unwrap();
        assert!(all(body).await.is_some() && slot.is_some());
        // Not for good: once its time is over it hears what it waited for.
        let arrivals = within(|_| Duration::from_millis(20));
        let (body, _, sent) = exchange();
        sent.deliver(|into| into.push(b'x'));
        let mut taking = pin!(arrivals.became(req, body));
        assert!(look(taking.as_mut()).await.is_none());
        set(99);
        sent.deliver(|into| into.push(b'x'));
        let told = taking.await.unwrap_err();
        assert!(tells(&told, &LOW_MEMORY), "{told:?}");
        assert_eq!(arrivals.gate.taken(), 0);
    });
}

/// Anyone can send as many of these as they like and leave them unfinished.
#[test]
fn many_unfinished_bodies_dont_take_the_last_of_the_memory() {
    run(async {
        let used = Arc::new(AtomicI64::new(10));
        let read = Arc::clone(&used);
        let memory = memguard::Guard::reading(100, move || read.load(Ordering::SeqCst));
        let arrivals = Arrivals {
            gate: Gate::waiting(1, memory.clone(), plenty),
            guard: None,
        };
        let req = request(CHAT, &[JSON]);
        // 60 KB each, 36 MB in all.
        let mut waiting = Vec::new();
        for _ in 0..600 {
            let (body, _, sent) = exchange();
            sent.deliver(|into| into.resize(60_000, b'x'));
            let mut taking = Box::pin(arrivals.became(req, body));
            assert!(look(taking.as_mut()).await.is_none());
            waiting.push((taking, sent));
        }
        used.store(99, Ordering::SeqCst);
        memory.measure();
        let (mut one, sent) = waiting.pop().unwrap();
        sent.deliver(|into| into.push(b'x'));
        let told = look(one.as_mut()).await.unwrap().unwrap_err();
        assert!(tells(&told, &LOW_MEMORY), "{told:?}");
        // What is whole at once, or nearly nothing, is still served.
        assert!(arrivals.became(req, body_of(60_000)).await.is_ok());
        let (body, _, sent) = exchange();
        sent.deliver(|into| into.resize(1000, b'x'));
        let mut small = pin!(arrivals.became(req, body));
        assert!(look(small.as_mut()).await.is_none());
        sent.end();
        assert!(small.await.is_ok());
        // And everything is once most of them are gone.
        waiting.truncate(300);
        let (mut one, sent) = waiting.pop().unwrap();
        sent.deliver(|into| into.push(b'x'));
        assert!(look(one.as_mut()).await.is_none());
        sent.end();
        assert!(one.await.is_ok());
    });
}

#[test]
fn a_compressed_request_is_refused_unread() {
    const LIST: &str = "/mimir.v1.ModelService/ListModels";
    const GET: &str = "GET /mimir.v1.ModelService/ListModels?encoding=json&message=x";
    let kind = |kind: &'static str| ("content-type", kind);
    run(async {
        let arrivals = arrivals(1, none);
        let refused = async |call: &str, headers: &[(&str, &str)]| {
            let (body, _, sent) = exchange();
            sent.deliver(|into| into.extend_from_slice(b"\x1f\x8b"));
            let told = arrivals.became(request(call, headers), body).await;
            assert_eq!(sent.take_consumed(), 0, "{call} {headers:?}");
            *told.expect_err(call)
        };
        for (asks, answers) in [
            ("application/grpc", "application/grpc"),
            ("application/grpc+proto", "application/grpc"),
            ("application/grpc-web+proto", "application/grpc-web+proto"),
        ] {
            let told = refused(LIST, &[kind(asks), ("grpc-encoding", "gzip")]).await;
            assert_eq!(told.status_code(), StatusCode::OK, "{asks}");
            assert_eq!(header(&told, "content-type"), Some(answers));
            assert_eq!(header(&told, "grpc-status"), Some("12"), "{asks}");
            assert_eq!(header(&told, "grpc-message"), Some(COMPRESSED.words));
            assert_eq!(header(&told, "grpc-accept-encoding"), Some("identity"));
        }
        // Connect says it like HTTP, or in the address of a GET.
        let coded = ("Content-Encoding", "gzip");
        let gzip = format!("{GET}&compression=gzip");
        for told in [
            refused(LIST, &[JSON, coded]).await,
            refused(LIST, &[kind("application/proto"), coded]).await,
            refused(&gzip, &[]).await,
        ] {
            assert!(tells(&told, &COMPRESSED), "{told:?}");
            assert_eq!(told.status_code(), StatusCode::NOT_IMPLEMENTED);
            assert_eq!(header(&told, "accept-encoding"), Some("identity"));
        }
        let stream = kind("application/connect+json");
        let told = refused(LIST, &[stream, ("connect-content-encoding", "br")]).await;
        assert_eq!(told.status_code(), StatusCode::OK);
        assert_eq!(header(&told, "content-type"), Some(stream.1));
        assert_eq!(header(&told, "connect-accept-encoding"), Some("identity"));
        let end = &told.body_ref().as_bytes()[5..];
        assert!(end.starts_with(br#"{"error":{"code":"unimplemented","#));
        // What stands beside the API is plain HTTP.
        for call in ["/v1/chat/completions", "/api/uploads", "/mcp"] {
            let told = refused(call, &[JSON, coded]).await;
            assert_eq!(told.status_code(), StatusCode::UNSUPPORTED_MEDIA_TYPE);
            assert_eq!(text(&told), format!("{}\n", COMPRESSED.words));
            assert_eq!(header(&told, "accept-encoding"), Some("identity"));
        }
        // Saying that it isn't compressed is fine.
        for (call, header) in [
            (LIST, ("grpc-encoding", "identity")),
            (LIST, ("content-encoding", "Identity")),
            (LIST, ("content-encoding", "")),
            (LIST, ("accept-encoding", "gzip")),
            (LIST, ("grpc-accept-encoding", "gzip")),
            ("/v1/chat/completions", ("content-encoding", "identity")),
        ] {
            let taken = arrivals.became(request(call, &[header]), body_of(3)).await;
            assert!(taken.is_ok(), "{call} {header:?}");
        }
        let taken = arrivals.became(request(GET, &[]), body_of(0)).await;
        assert!(taken.is_ok());
    });
}

#[test]
fn a_workers_link_isnt_waited_for() {
    run(async {
        let arrivals = arrivals(1, none);
        let (body, _, _sent) = exchange();
        let req = request(LINK, &[("content-type", "application/connect+proto")]);
        let taking = pin!(arrivals.became(req, body));
        let (_, slot) = look(taking).await.unwrap().unwrap();
        assert!(slot.is_none());
    });
}

#[test]
fn what_stands_beside_the_api_reads_its_own_body() {
    run(async {
        let arrivals = arrivals(1, none);
        for (path, said, large) in [
            ("/v1/audio/transcriptions", Some("2097152"), true),
            ("/v1/audio/transcriptions", None, true),
            ("/v1/audio/transcriptions", Some("1048576"), false),
            ("/v1/chat/completions", Some("2097152"), true),
            ("/v1/chat/completions", None, false),
        ] {
            let said = said.map(|n| ("content-length", n));
            let req = request(path, &said.into_iter().collect::<Vec<_>>());
            let (body, _, sent) = exchange();
            let taking = pin!(arrivals.became(req, body));
            let (body, slot) = look(taking).await.unwrap().unwrap();
            assert_eq!(slot.is_some(), large, "{path} {said:?}");
            // It has what comes later too.
            sent.deliver(|into| into.extend_from_slice(b"later"));
            sent.end();
            assert_eq!(all(body).await.unwrap(), b"later");
        }
    });
}

#[test]
fn a_large_body_comes_only_from_those_who_may_send_it() {
    run(async {
        let proxies = Rc::new(Proxies::parse("").unwrap());
        let guard = Guard::new(Database::new(None), proxies, Arc::default());
        let arrivals = Arrivals {
            guard: Some(guard),
            ..arrivals(1, plenty)
        };
        // Nobody is signed in here. The call itself says so, before it
        // reads what then isn't sent.
        let (body, _, sent) = exchange();
        sent.deliver(|into| into.extend_from_slice(b"some of it"));
        let req = request(CREATE, &[JSON, ("content-length", "5000000")]);
        let (taken, rest) = arrivals.take_in(req, body).await;
        let (body, slot) = taken.unwrap();
        assert_eq!((sent.take_consumed(), slot.is_none()), (0, true));
        assert_eq!(arrivals.gate.taken(), 0);
        assert_eq!(all(body).await, None);
        // It is still there to be thrown away.
        sent.end();
        assert_eq!(all(rest.unwrap()).await.unwrap(), b"some of it");
        // The same goes for what needs no place but is more than a few words.
        for (said, free) in [("65536", true), ("65537", false)] {
            let (body, _, sent) = exchange();
            sent.deliver(|into| into.extend_from_slice(b"some of it"));
            sent.end();
            let req = request(CREATE, &[JSON, ("content-length", said)]);
            let (body, _) = arrivals.take_in(req, body).await.0.unwrap();
            assert_eq!(all(body).await.is_some(), free, "{said}");
        }
    });
}

/// Answers with what it was sent, but only after a while.
struct Slow;

impl Service for Slow {
    async fn call(&self, _: Request<'_>) -> Response {
        Response::new(StatusCode::NOT_FOUND)
    }

    fn is_stream(&self, _: &Request<'_>) -> bool {
        true
    }

    async fn call_stream(&self, _: Request<'_>, body: BodyReader, response: ResponseWriter) {
        let sent = all(body).await.unwrap();
        sleep(Duration::from_millis(20)).await;
        refusal::send(Response::text(sent), response).await;
    }
}

/// A front before [`Slow`] that gives a sign-in no time to arrive, and tells
/// `changes` of it.
fn front(changes: &Arc<Changes>) -> Front<Slow> {
    let proxies = Rc::new(Proxies::parse("").unwrap());
    Front::new(Slow, Ui::new(std::env::temp_dir()), proxies)
        .serving([SIGN_IN.to_owned()])
        .uploads(arrivals(1, none).gate)
        .changes(Arc::clone(changes))
}

/// What it answers a sign-in with `body`: the status, and how many changes
/// it has seen.
fn answer(body: BodyReader) -> (StatusCode, u64) {
    run(async {
        let changes = Arc::new(Changes::default());
        let front = front(&changes);
        let (_, response, answered) = exchange();
        let req = *request(SIGN_IN, &[JSON]);
        front.call_stream(req, body, response).await;
        let status = answered.take_head().unwrap().status;
        (status, changes.count())
    })
}

#[test]
fn answering_isnt_timed() {
    assert_eq!(answer(body_of(5)), (StatusCode::OK, 1));
}

#[test]
fn what_never_arrives_changes_nothing() {
    // Callers are remembered as long as no such change is under way, so it
    // may not begin before it is all here.
    let (body, _, _sent) = exchange();
    assert_eq!(answer(body), (StatusCode::GATEWAY_TIMEOUT, 0));
}

#[test]
fn what_is_refused_is_thrown_away_after_the_answer() {
    run(async {
        let front = front(&Arc::default());
        for headers in [("content-length", "20000000"), ("content-encoding", "gzip")] {
            let (body, _, sent) = exchange();
            let (_, response, answered) = exchange();
            sent.deliver(|into| into.push(b'x'));
            let req = *request(SIGN_IN, &[JSON, headers]);
            let mut call = pin!(front.call_stream(req, body, response));
            // The caller has its answer, and may send all of it even so.
            assert!(look(call.as_mut()).await.is_none(), "{headers:?}");
            let status = answered.take_head().unwrap().status;
            assert!(status.as_u16() >= 400, "{headers:?}");
            sent.deliver(|into| into.push(b'x'));
            assert!(look(call.as_mut()).await.is_none(), "{headers:?}");
            assert_eq!(sent.take_consumed(), 2, "{headers:?}");
            sent.end();
            call.await;
        }
    });
}
