// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Callers who leave before they have their answer. The server then lets go of
//! what it was doing for them, wherever in it that waits. And calls answered on
//! the test's own thread, so that it knows how far they are.

use std::future::{poll_fn, Future};
use std::pin::pin;
use std::task::Poll;

use kinetio_http::codec::h1::{parse_head, Limits};
use kinetio_http::{Headers, Method, Request, Service, StatusCode, Version};
use kinetio_http_service::stream::exchange;

use super::{json, Duration, CHROME};

/// Does `work` until it waits for the `n`th time, and leaves it there. What
/// came of it when it was done before that.
pub async fn leave_at<T>(n: usize, work: impl Future<Output = T>) -> Option<T> {
    let mut work = pin!(work);
    let mut waits = 0;
    poll_fn(|cx| {
        let done = work.as_mut().poll(cx).map(Some);
        waits += usize::from(done.is_pending());
        if waits == n {
            return Poll::Ready(None);
        }
        done
    })
    .await
}

/// Does what `work` gives, again and again: whoever asks leaves the first time
/// it waits, then the second, and so on until it is done before they leave.
/// `went_on` then looks at what they left behind, and whether it went on without
/// them.
///
/// How often it waits changes a little from one time to the next, above all where
/// one that was left took its connection to the database with it, which
/// `went_on` can make up for by asking the database something. So all of this
/// is done over until some of it has gone on.
pub async fn leave_everywhere<T>(
    mut work: impl AsyncFnMut() -> T,
    mut went_on: impl AsyncFnMut() -> bool,
) -> T {
    let mut some = false;
    for _ in 0..20 {
        let mut n = 1;
        let done = loop {
            if let Some(done) = leave_at(n, work()).await {
                break done;
            }
            some |= went_on().await;
            n += 1;
            assert!(n < 1000, "it waits without end");
        };
        if some {
            return done;
        }
        went_on().await;
    }
    panic!("nothing went on without whoever asked");
}

/// Waits until `so`, which what was left behind may still be working on, for ten
/// seconds at most.
pub async fn soon(so: impl Fn() -> bool) -> bool {
    within(1000, so).await
}

/// The same for a moment only, where it may also never come: what was left
/// behind can need a little longer than whoever looks for it.
pub async fn shortly(so: impl Fn() -> bool) -> bool {
    within(3, so).await
}

/// Looks every ten milliseconds, this many times.
async fn within(times: usize, so: impl Fn() -> bool) -> bool {
    for _ in 0..times {
        if so() {
            return true;
        }
        kinetio::time::sleep(Duration::from_millis(10)).await;
    }
    so()
}

/// What came of a request.
pub struct Told {
    pub status: StatusCode,
    pub body: Vec<u8>,
    /// False when it broke off.
    pub whole: bool,
}

/// Asks `front` for `path` as whoever's cookie it is, here on this thread, as
/// one core of the server is asked. `midway` is done once the first of the
/// answer's body has come.
pub async fn ask(
    front: &impl Service,
    cookie: &str,
    (method, path): (Method, &str),
    body: &[u8],
    midway: impl FnOnce(),
) -> Told {
    let head = format!(
        "GET / HTTP/1.1\r\nhost: localhost\r\ncontent-type: application/json\r\n\
         cookie: {cookie}\r\nuser-agent: {CHROME}\r\n\r\n"
    );
    let mut index = [Default::default(); 8];
    let read = parse_head(head.as_bytes(), &mut index, &Limits::default());
    let found = &index[..read.unwrap().unwrap().header_count];
    let headers = Headers::new(head.as_bytes(), found);
    let request = Request::new(method, path, Version::Http11, headers, body);
    assert!(front.is_stream(&request), "{path} isn't streamed");
    let (reader, writer, here) = exchange();
    here.deliver(|to| to.extend_from_slice(body));
    here.end();
    let mut work = pin!(front.call_stream(request, reader, writer));
    let (mut working, mut midway) = (true, Some(midway));
    let mut told = Told {
        status: StatusCode::OK,
        body: Vec::new(),
        whole: false,
    };
    poll_fn(|cx| {
        here.set_waker(Some(cx.waker().clone()));
        working = working && work.as_mut().poll(cx).is_pending();
        loop {
            if here.is_aborted() {
                return Poll::Ready(());
            }
            if let Some(head) = here.take_head() {
                told.status = head.status;
                told.whole = head.end;
            }
            let had = told.body.len();
            here.outbound(|out| told.body.append(out));
            if told.body.len() == had {
                break;
            }
            if let Some(midway) = midway.take() {
                midway();
            }
        }
        told.whole = told.whole || here.take_finish().is_some();
        if told.whole {
            Poll::Ready(())
        } else {
            Poll::Pending
        }
    })
    .await;
    told
}

/// What `front` says to a Connect JSON call that works.
pub async fn answered(
    front: &impl Service,
    cookie: &str,
    method: &str,
    body: &serde_json::Value,
) -> serde_json::Value {
    let (path, body) = (format!("/mimir.v1.{method}"), body.to_string());
    let to = (Method::Post, path.as_str());
    let told = ask(front, cookie, to, body.as_bytes(), || ()).await;
    let said = String::from_utf8(told.body).unwrap();
    assert_eq!(told.status, StatusCode::OK, "{method}: {said}");
    assert!(told.whole, "{method} broke off");
    json(&said)
}
