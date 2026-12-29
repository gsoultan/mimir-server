// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What goes around everything a core serves: each request gets its id, a
//! line in the log and its place in the metrics and in a trace, and one
//! whose handler breaks gets an answer and leaves the others alone. The
//! outer handlers of internal/server/server.go: `obs.RequestIDs`,
//! `obs.TraceHTTP`, `Metrics.HTTP`, `safe.HTTP` and `logRequests`.

use std::cell::Cell;
use std::future::{poll_fn, Future};
use std::pin::{pin, Pin};
use std::rc::Rc;
use std::sync::Arc;
use std::task::Poll;
use std::time::Instant;

use kinetio_http::stream::{BodyReader, ResponseWriter};
use kinetio_http::{HeaderList, Method, Request, Response, Service, StatusCode, Version};
use kinetio_http_service::stream::{exchange, Transport};
use mimir_trace::{Context, Span, PARENT, STATE};

use super::{request_id, Metrics};
use crate::background::caught;
use crate::log;
use crate::outbound::http::status_text;
use crate::refusal::{self, Speaks, BROKE};
use crate::sso::redirects;

/// The header that names the trace a request was part of.
const TRACED: &str = "traceresponse";

/// What an answer nobody waited for counts as: the status connect-go gives
/// a canceled call.
const GONE: u16 = 499;

/// The paths whose good answers aren't logged: probes and scrapes come
/// every few seconds and say nothing.
const QUIET: [&str; 3] = ["/healthz", "/readyz", "/metrics"];

/// How much is done for each request.
#[derive(Clone, Debug)]
pub enum Watching {
    /// Nothing: the Go server behind this one does it.
    Nothing,
    /// An id and a log line: a server that isn't set up yet.
    Requests,
    /// And the metrics and the traces.
    Everything(Arc<Metrics>),
}

/// A service, watched.
#[derive(Clone, Debug)]
pub struct Watched<S> {
    inner: S,
    watching: Watching,
}

impl<S> Watched<S> {
    pub const fn new(inner: S, watching: Watching) -> Watched<S> {
        Watched { inner, watching }
    }

    /// Begins to watch a request; `None` when it isn't to be.
    fn see(&self, req: &Request<'_>) -> Option<Seen> {
        let id = request_id::of(req.header(request_id::HEADER));
        let (metrics, span) = match &self.watching {
            Watching::Nothing => return None,
            Watching::Requests => (None, Span::default()),
            Watching::Everything(metrics) => (Some(metrics.clone()), span(req, &id)),
        };
        Some(Seen {
            metrics,
            span,
            id,
            method: req.method(),
            path: req.path().to_owned(),
            version: req.version(),
            speaks: Speaks::of(req),
            since: Instant::now(),
            status: Cell::new(None),
        })
    }
}

/// A request being answered. It is counted and logged when it is dropped,
/// so also when its caller went away part way.
struct Seen {
    metrics: Option<Arc<Metrics>>,
    /// Ends when all else is said of the request.
    span: Span,
    id: Rc<str>,
    method: Method,
    path: String,
    version: Version,
    speaks: Speaks,
    since: Instant,
    /// The answer's, once it has one.
    status: Cell<Option<StatusCode>>,
}

/// The span of a request, part of the caller's trace when it sent one.
/// Without tracing, that trace still goes along to the workers the request
/// reaches.
fn span(req: &Request<'_>, id: &str) -> Span {
    let caller = req.header(PARENT);
    let caller = caller.and_then(|parent| Context::read(Some(parent), req.header(STATE)));
    mimir_trace::serve(caller, || {
        let (method, route) = (req.method().as_str(), route(req.path()));
        let about = [
            ("http.request.method", method.into()),
            ("http.route", route.into()),
            ("url.path", req.path().into()),
            (
                "user_agent.original",
                req.header("user-agent").unwrap_or_default().into(),
            ),
            ("mimir.request_id", id.into()),
        ];
        (format!("{method} {route}"), about)
    })
}

impl Seen {
    /// Does the handler's work; `None` when it broke. It takes the work
    /// pinned: a future that is passed on whole is kept once more by each
    /// that takes it, and a handler's is thousands of bytes.
    async fn working<T>(&self, work: Pin<&mut impl Future<Output = T>>) -> Option<T> {
        let what = format!("{} {}", self.method, self.path);
        let work = pin!(self.span.around(caught(&what, work)));
        request_id::carrying(self.id.clone(), work).await
    }

    /// The headers that let a caller find the request again.
    fn marks(&self) -> impl Iterator<Item = (&'static str, String)> {
        let traced = self.span.context().map(|c| (TRACED, c.parent()));
        [(request_id::HEADER, self.id.to_string())]
            .into_iter()
            .chain(traced)
    }

    fn mark(&self, headers: &mut HeaderList) {
        for (name, value) in self.marks() {
            // Only what fits a header is an id.
            let _ = headers.insert(name, value);
        }
    }

    fn marked(&self, answer: Response) -> Response {
        self.marks()
            .fold(answer, |answer, (name, value)| answer.header(name, value))
    }
}

impl Drop for Seen {
    fn drop(&mut self) {
        let took = self.since.elapsed();
        let status = self.status.get().map_or(GONE, StatusCode::as_u16);
        let method = self.method.as_str();
        if let Some(metrics) = &self.metrics {
            metrics.request(method, route(&self.path), status, took);
        }
        self.span.set("http.response.status_code", status);
        if status >= 500 {
            self.span.fail(status_text(status));
        }
        if status < 400 && QUIET.contains(&self.path.as_str()) {
            return;
        }
        let millis = u64::try_from(took.as_millis()).unwrap_or(u64::MAX);
        let fields = [
            ("method", method.into()),
            ("path", self.path.as_str().into()),
            ("proto", proto(self.version).into()),
            ("status", status.into()),
            ("duration_ms", millis.into()),
        ];
        let say = || log::info("request", &fields);
        self.span.within(|| request_id::within(&self.id, say));
    }
}

/// The protocol as Go's `Request.Proto` names it.
fn proto(version: Version) -> &'static str {
    match version {
        Version::Http10 => "HTTP/1.0",
        Version::Http11 => "HTTP/1.1",
        Version::Http2 => "HTTP/2.0",
        Version::Http3 => "HTTP/3.0",
        _ => "HTTP",
    }
}

/// A path's name in the metrics: one of a fixed set, so that made-up paths
/// add no series. Calls are counted by procedure as well (see
/// [`super::rpc`]).
fn route(path: &str) -> &'static str {
    match path {
        "/healthz" => "/healthz",
        "/readyz" => "/readyz",
        "/metrics" => "/metrics",
        "/api/backup" => "/api/backup",
        "/api/uploads" => "/api/uploads",
        "/mcp" => "mcp",
        "/api/ask-data" => "ask-data",
        p if p.starts_with("/mimir.v1.") || p.starts_with("/grpc.health.v1.") => "rpc",
        p if p.starts_with("/v1/") => "openai",
        p if p.starts_with(redirects::PATH) => "sso",
        _ => "ui",
    }
}

impl<S: Service> Service for Watched<S> {
    async fn call(&self, req: Request<'_>) -> Response {
        let Some(seen) = self.see(&req) else {
            return self.inner.call(req).await;
        };
        let answer = seen.working(pin!(self.inner.call(req))).await;
        let answer = answer.unwrap_or_else(|| BROKE.answer(seen.speaks));
        seen.status.set(Some(answer.status_code()));
        seen.marked(answer)
    }

    fn is_stream(&self, req: &Request<'_>) -> bool {
        self.inner.is_stream(req)
    }

    async fn call_stream(&self, req: Request<'_>, body: BodyReader, response: ResponseWriter) {
        let Some(seen) = self.see(&req) else {
            return self.inner.call_stream(req, body, response).await;
        };
        // The handler writes to an exchange of ours, so that the status it
        // answers with is seen on its way to the caller.
        let (_, writer, here) = exchange();
        let work = pin!(self.inner.call_stream(req, body, writer));
        let work = pin!(seen.working(work));
        let mut response = Some(response);
        if passed_on(work, &here, &mut response, &seen).await {
            return;
        }
        match response {
            Some(response) if seen.status.get().is_none() => {
                seen.status.set(Some(BROKE.status));
                let answer = seen.marked(BROKE.answer(seen.speaks));
                refusal::send(answer, response).await;
            }
            // Too late for a status: breaking here as well has the
            // connection cut rather than end as if all had been sent.
            Some(_) => std::panic::resume_unwind(Box::new("the handler broke part way")),
            None => {}
        }
    }
}

/// Does the handler's `work` while its answer goes from `here` to
/// `response`. False when the handler broke before its answer ended.
async fn passed_on(
    mut work: Pin<&mut impl Future<Output = Option<()>>>,
    here: &Transport,
    response: &mut Option<ResponseWriter>,
    seen: &Seen,
) -> bool {
    let mut relay = pin!(relay(here, response, seen));
    let (mut worked, mut relayed) = (false, false);
    poll_fn(|cx| {
        if !worked {
            // What it writes is looked at right after, so it needn't wake
            // anyone.
            here.set_waker(None);
            match work.as_mut().poll(cx) {
                Poll::Ready(Some(())) => worked = true,
                Poll::Ready(None) => return Poll::Ready(false),
                Poll::Pending => {}
            }
        }
        relayed = relayed || relay.as_mut().poll(cx).is_ready();
        if worked && relayed {
            Poll::Ready(true)
        } else {
            Poll::Pending
        }
    })
    .await
}

/// A piece of an answer.
enum Piece {
    Body(Vec<u8>),
    End(Option<HeaderList>),
}

/// Passes an answer on as it comes, no faster than the caller reads it.
async fn relay(here: &Transport, response: &mut Option<ResponseWriter>, seen: &Seen) {
    let mut head = next(here, Transport::take_head).await;
    seen.mark(&mut head.headers);
    seen.status.set(Some(head.status));
    if head.end {
        if let Some(response) = response.take() {
            response.respond(head.status, head.headers);
        }
        return;
    }
    if let Some(response) = response {
        response.send_head(head.status, head.headers);
    }
    loop {
        let end = match (next(here, piece).await, response.as_mut()) {
            (Piece::Body(mut chunk), Some(out)) => {
                if out.write_vec(&mut chunk).await.is_ok() {
                    continue;
                }
                // The caller is gone: so is this exchange, which the
                // handler finds out as it writes or reads on.
                here.close();
                None
            }
            (Piece::End(trailers), _) => trailers,
            (Piece::Body(_), None) => None,
        };
        if let Some(response) = response.take() {
            response.finish(end);
        }
        return;
    }
}

/// The next piece of the body, or its end.
fn piece(here: &Transport) -> Option<Piece> {
    let mut chunk = Vec::new();
    here.outbound(|out| std::mem::swap(&mut chunk, out));
    if !chunk.is_empty() {
        return Some(Piece::Body(chunk));
    }
    if let Some(trailers) = here.take_finish() {
        return Some(Piece::End(trailers));
    }
    here.is_drained().then_some(Piece::End(None))
}

/// Waits until `look` finds something.
async fn next<T>(here: &Transport, look: impl Fn(&Transport) -> Option<T>) -> T {
    poll_fn(|cx| {
        here.set_waker(Some(cx.waker().clone()));
        look(here).map_or(Poll::Pending, Poll::Ready)
    })
    .await
}

#[cfg(test)]
mod tests;
