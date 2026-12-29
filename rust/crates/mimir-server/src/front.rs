// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What answers each request: this server for what it serves already (the
//! health checks and the web app), the Go server behind it for the rest.
//! A path moves here from [`Route::Upstream`] as its service is ported.

use std::collections::HashSet;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use kinetio_http::stream::{BodyReader, ResponseWriter};
use kinetio_http::{HeaderList, Method, Request, Response, Service, StatusCode};
use kinetio_http_service::stream::exchange;

use crate::pages::Pages;
use crate::proxies::Proxies;
use crate::seen::Changes;
use crate::sso::redirects::is_callback;
use crate::ui::Ui;
use crate::uploads;
use crate::upstream::Upstream;

/// The session cookies, as internal/auth/interceptor.go names them.
const SESSION_COOKIE: &str = "mimir_session";
const SECURE_SESSION_COOKIE: &str = "__Host-mimir_session";

/// The Go server's handlers other than the web app, by path: what the mux
/// in internal/server/server.go registers. Everything else is the app.
const GO_PREFIXES: [&str; 5] = ["/mimir.v1.", "/grpc.", "/api/", "/v1/", "/auth/sso/"];
const GO_PATHS: [&str; 2] = ["/mcp", "/metrics"];

/// The security headers the Go server's `harden` puts on every answer.
const HARDEN: [(&str, &str); 7] = [
    ("x-content-type-options", "nosniff"),
    ("x-frame-options", "DENY"),
    ("referrer-policy", "same-origin"),
    ("permissions-policy", "camera=(), microphone=(), geolocation=()"),
    ("cross-origin-opener-policy", "same-origin"),
    ("cross-origin-resource-policy", "same-origin"),
    (
        "content-security-policy",
        "default-src 'self'; script-src 'self' 'wasm-unsafe-eval'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; worker-src 'self' blob:; connect-src 'self'; frame-ancestors 'none'; base-uri 'self'; form-action 'self'; object-src 'none'",
    ),
];

/// The answer to a cross-site request that carries a session.
const CROSS_SITE: &str = "Cross-site requests can't use your sign-in.\n";

/// Added to them when the browser came over HTTPS.
const HSTS: (&str, &str) = (
    "strict-transport-security",
    "max-age=31536000; includeSubDomains",
);

/// Who answers a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Route {
    /// The health checks, served here.
    Local,
    /// The web app, served here.
    Ui,
    /// One of the [`Pages`], served here.
    Page,
    /// Everything not ported yet, passed to the Go server.
    Upstream,
}

/// Which of the three answers `path`, before any API method is served
/// here.
pub fn route(path: &str) -> Route {
    if path == "/healthz" || path == "/readyz" || path.starts_with("/grpc.health.v1.Health/") {
        return Route::Local;
    }
    if GO_PATHS.contains(&path) || GO_PREFIXES.iter().any(|p| path.starts_with(p)) {
        return Route::Upstream;
    }
    Route::Ui
}

/// The server's root service.
pub struct Front<L> {
    local: L,
    /// The API methods served here, as `/package.Service/Method`.
    served: HashSet<String>,
    /// Of those, the ones served here for some requests only: an answer
    /// carrying [`PASS_HEADER`] goes to the Go server instead.
    partly: HashSet<String>,
    /// Which plain HTTP calls under /api are served here.
    plain: fn(&Request<'_>) -> bool,
    ui: Ui,
    pages: Pages,
    upstream: Option<Upstream>,
    proxies: Rc<Proxies>,
    /// How many uploads are read here at once, when capped.
    uploads: Option<Arc<uploads::Gate>>,
    /// Told of every call that may change who may do what.
    changes: Arc<Changes>,
    /// Set for a server that isn't set up yet; true once setup is done and
    /// the full server is on its way.
    not_yet: Option<Arc<AtomicBool>>,
}

impl<L: Service> Front<L> {
    pub fn new(local: L, ui: Ui, upstream: Option<Upstream>, proxies: Rc<Proxies>) -> Front<L> {
        Front {
            local,
            served: HashSet::new(),
            partly: HashSet::new(),
            plain: |_| false,
            ui,
            pages: Pages::new(),
            upstream,
            proxies,
            uploads: None,
            changes: Arc::default(),
            not_yet: None,
        }
    }

    /// Answer 503 for every call not served here, as a server that isn't
    /// set up yet does: Go's `SetupHandler`. `finished` says that setup is
    /// done and the full server is starting.
    pub fn not_yet(mut self, finished: Arc<AtomicBool>) -> Front<L> {
        self.not_yet = Some(finished);
        self
    }

    /// The 503 for `path`, if it is one a server not set up yet can't
    /// serve.
    fn too_early(&self, path: &str) -> Option<Response> {
        let finished = self.not_yet.as_ref()?;
        if self.served.contains(path) || !needs_setup(path) {
            return None;
        }
        // Connect's error shape, so the web app shows the message.
        let msg = if finished.load(Ordering::Acquire) {
            r#"{"code":"unavailable","message":"The server is starting. Try again in a moment."}"#
        } else {
            r#"{"code":"unavailable","message":"This server isn't set up yet. Finish setup first."}"#
        };
        Some(
            Response::text(msg)
                .status(StatusCode::SERVICE_UNAVAILABLE)
                .header("content-type", "application/json"),
        )
    }

    /// Serve these paths here.
    pub fn pages(mut self, pages: Pages) -> Front<L> {
        self.pages = pages;
        self
    }

    /// Tell `changes`, which every core's guard shares, of the calls that
    /// may change who may do what.
    pub fn changes(mut self, changes: Arc<Changes>) -> Front<L> {
        self.changes = changes;
        self
    }

    /// Cap the uploads read here at once with `gate`, which every core
    /// shares: internal/server/uploads.go.
    pub fn uploads(mut self, gate: Arc<uploads::Gate>) -> Front<L> {
        self.uploads = Some(gate);
        self
    }

    /// Serve these API methods here rather than pass them on: a service
    /// moves here method by method.
    pub fn serving(mut self, paths: impl IntoIterator<Item = String>) -> Front<L> {
        self.served.extend(paths);
        self
    }

    /// Serve these API methods here for the requests their handlers take,
    /// and pass the rest to the Go server: a handler answers with
    /// [`pass_to_go`] for a request it can't serve yet. Unary methods only.
    pub fn partly(mut self, paths: impl IntoIterator<Item = String>) -> Front<L> {
        for p in paths {
            self.served.insert(p.clone());
            self.partly.insert(p);
        }
        self
    }

    /// Serve here the plain HTTP calls `serves` says, whose paths name
    /// things and so can't be listed.
    pub fn plain(mut self, serves: fn(&Request<'_>) -> bool) -> Front<L> {
        self.plain = serves;
        self
    }

    /// Who answers `req`.
    fn route(&self, req: &Request<'_>) -> Route {
        let path = req.path();
        if self.served.contains(path) || (path.starts_with("/api/") && (self.plain)(req)) {
            return Route::Local;
        }
        if self.pages.takes(path) {
            return Route::Page;
        }
        route(path)
    }

    /// Whether the browser reached us over HTTPS.
    fn https(&self, req: &Request<'_>) -> bool {
        crate::auth::https(req, &self.proxies)
    }

    /// The Go server's `harden`: a request carrying a session cookie from
    /// another site is refused, but for a sign-in provider sending the
    /// browser back.
    fn cross_site(&self, req: &Request<'_>) -> bool {
        if req.method() == Method::Get && is_callback(req.path()) {
            return false;
        }
        let https = self.https(req);
        let name = if https {
            SECURE_SESSION_COOKIE
        } else {
            SESSION_COOKIE
        };
        has_cookie(req, name) && !same_origin(req)
    }

    /// The Go server's `harden` headers for an answer given here.
    fn harden_headers(
        &self,
        req: &Request<'_>,
    ) -> impl Iterator<Item = (&'static str, &'static str)> {
        HARDEN.into_iter().chain(self.https(req).then_some(HSTS))
    }

    /// `response` with the `harden` headers.
    fn harden(&self, req: &Request<'_>, response: Response) -> Response {
        self.harden_headers(req)
            .fold(response, |response, (name, value)| {
                response.header(name, value)
            })
    }

    fn not_served(&self, req: &Request<'_>) -> Response {
        self.harden(
            req,
            Response::text("404 page not found\n").status(StatusCode::NOT_FOUND),
        )
    }
}

impl<L: Service> Service for Front<L> {
    async fn call(&self, req: Request<'_>) -> Response {
        let route = self.route(&req);
        let _change = self.changes.begin(req.path());
        if route != Route::Upstream && self.cross_site(&req) {
            return self.harden(
                &req,
                Response::text(CROSS_SITE).status(StatusCode::FORBIDDEN),
            );
        }
        if let Some(response) = self.too_early(req.path()) {
            return self.harden(&req, response);
        }
        match route {
            Route::Local => {
                let response = self.local.call(req).await;
                self.harden(&req, response)
            }
            Route::Ui => {
                let response = self.ui.serve(&req).await;
                self.harden(&req, response)
            }
            // Pages are always streamed, and the rest is only reached when
            // there is no Go server to pass it to.
            Route::Page | Route::Upstream => self.not_served(&req),
        }
    }

    fn is_stream(&self, req: &Request<'_>) -> bool {
        if self.too_early(req.path()).is_some() {
            return false;
        }
        match self.route(req) {
            Route::Local => self.local.is_stream(req),
            Route::Ui => false,
            Route::Page => true,
            Route::Upstream => self.upstream.is_some(),
        }
    }

    async fn call_stream(&self, req: Request<'_>, body: BodyReader, response: ResponseWriter) {
        let route = self.route(&req);
        let _change = self.changes.begin(req.path());
        // Held until the call is answered. A cross-site request is
        // refused before the gate, as Go's `harden` runs first.
        let _slot = match (&self.uploads, route) {
            (Some(gate), Route::Local) if carries_large_file(&req) && !self.cross_site(&req) => {
                match gate.take() {
                    Some(slot) => Some(slot),
                    None => return self.refuse_upload(&req, response).await,
                }
            }
            _ => None,
        };
        match (route, &self.upstream) {
            (Route::Upstream, Some(upstream)) => upstream.forward(req, body, response).await,
            (Route::Local, Some(upstream)) if self.partly.contains(req.path()) => {
                self.local_or_go(req, body, response, upstream).await
            }
            (Route::Page, _) => self.page(&req, response).await,
            (Route::Local, _) => self.local_stream(req, body, response).await,
            _ => response.respond(StatusCode::NOT_FOUND, HeaderList::new()),
        }
    }
}

impl<L: Service> Front<L> {
    /// Go's `uploadGate.refuse` for an upload over the cap: in Connect's,
    /// gRPC's or gRPC-Web's shape when the caller speaks one, else as
    /// text.
    async fn refuse_upload(&self, req: &Request<'_>, mut response: ResponseWriter) {
        let mut headers = HeaderList::new();
        for (name, value) in self.harden_headers(req) {
            // Constant, valid headers: insert cannot fail.
            let _ = headers.insert(name, value);
        }
        let kind = req.header("content-type").unwrap_or_default();
        let kind = kind.split(';').next().unwrap_or_default().trim();
        if kind.starts_with("application/grpc") {
            // Trailers-only: the status rides in the head.
            let reply = if kind.starts_with("application/grpc-web") {
                "application/grpc-web+proto"
            } else {
                "application/grpc"
            };
            let _ = headers.insert("content-type", reply);
            let _ = headers.insert("grpc-status", "8");
            let _ = headers.insert("grpc-message", uploads::BUSY);
            return response.respond(StatusCode::OK, headers);
        }
        let connect = matches!(kind, "application/json" | "application/proto")
            || req.header("connect-protocol-version").is_some();
        let body = if connect {
            let _ = headers.insert("content-type", "application/json");
            format!(
                r#"{{"code":"resource_exhausted","message":"{}"}}"#,
                uploads::BUSY
            )
        } else {
            let _ = headers.insert("content-type", "text/plain; charset=utf-8");
            format!("{}\n", uploads::BUSY)
        };
        response.send_head(StatusCode::TOO_MANY_REQUESTS, headers);
        let _ = response.write(body.as_bytes()).await;
        response.finish(None);
    }

    /// A streamed call served here (gRPC, gRPC-Web and Connect).
    async fn local_stream(&self, req: Request<'_>, body: BodyReader, response: ResponseWriter) {
        if let Some(response) = self.admit(&req, response).await {
            self.local.call_stream(req, body, response).await;
        }
    }

    /// One of the [`Pages`].
    async fn page(&self, req: &Request<'_>, response: ResponseWriter) {
        if let Some(response) = self.admit(req, response).await {
            self.pages.serve(req, response).await;
        }
    }

    /// Gives a streamed answer what `call` gives the others: a cross-site
    /// request with a session is refused, which leaves `None`, and every
    /// answer carries the `harden` headers.
    async fn admit(
        &self,
        req: &Request<'_>,
        mut response: ResponseWriter,
    ) -> Option<ResponseWriter> {
        let mut headers = HeaderList::new();
        for (name, value) in self.harden_headers(req) {
            // Constant, valid headers: insert cannot fail.
            let _ = headers.insert(name, value);
        }
        if self.cross_site(req) {
            let _ = headers.insert("content-type", "text/plain; charset=utf-8");
            response.send_head(StatusCode::FORBIDDEN, headers);
            let _ = response.write(CROSS_SITE.as_bytes()).await;
            response.finish(None);
            return None;
        }
        response.add_headers(headers);
        Some(response)
    }

    /// A call served here unless its handler passes it on: the request is
    /// read whole so that it can go to the Go server after all.
    async fn local_or_go(
        &self,
        req: Request<'_>,
        mut body: BodyReader,
        mut response: ResponseWriter,
        upstream: &Upstream,
    ) {
        // As much as the call may send to the Go server: its message,
        // at Go's limit for the service, in one envelope.
        let most = crate::limits::for_path(req.path()).saturating_add(ENVELOPE);
        // It must keep coming, as Go bounds an upload's reading: two
        // minutes and a second a MiB.
        let size = content_length(&req).map_or(most as u64, |n| n.min(most as u64));
        let mut bytes = Vec::new();
        let read = async {
            loop {
                match body.read(&mut bytes).await {
                    Ok(0) => return true,
                    Ok(_) if bytes.len() > most => return false,
                    Ok(_) => {}
                    Err(_) => return false,
                }
            }
        };
        match kinetio::time::timeout(uploads::patience(size), read).await {
            Ok(true) => {}
            Ok(false) if bytes.len() > most => {
                return response.respond(StatusCode::PAYLOAD_TOO_LARGE, HeaderList::new())
            }
            Ok(false) => return,
            Err(_) => return response.respond(StatusCode::REQUEST_TIMEOUT, HeaderList::new()),
        }
        let (reader, writer, here) = exchange();
        here.deliver(|b| b.extend_from_slice(&bytes));
        here.end();
        // The answer is relayed as it comes, unless its head says to pass.
        let relay = async {
            let head = std::future::poll_fn(|cx| {
                here.set_waker(Some(cx.waker().clone()));
                match here.take_head() {
                    Some(h) => std::task::Poll::Ready(h),
                    None => std::task::Poll::Pending,
                }
            })
            .await;
            if head.headers.get(PASS_HEADER).is_some() {
                // Let the handler finish its answer, unread, so that it
                // never waits on a full buffer.
                std::future::poll_fn(|cx| {
                    here.set_waker(Some(cx.waker().clone()));
                    here.outbound(Vec::clear);
                    if here.take_finish().is_some() || here.is_drained() {
                        return std::task::Poll::Ready(());
                    }
                    std::task::Poll::Pending
                })
                .await;
                return Some(response);
            }
            if head.end {
                response.respond(head.status, head.headers);
                return None;
            }
            response.send_head(head.status, head.headers);
            loop {
                let step = std::future::poll_fn(|cx| {
                    here.set_waker(Some(cx.waker().clone()));
                    let mut chunk = Vec::new();
                    here.outbound(|o| std::mem::swap(&mut chunk, o));
                    if !chunk.is_empty() {
                        return std::task::Poll::Ready(Ok(chunk));
                    }
                    if let Some(trailers) = here.take_finish() {
                        return std::task::Poll::Ready(Err(Some(trailers)));
                    }
                    if here.is_drained() {
                        return std::task::Poll::Ready(Err(None));
                    }
                    std::task::Poll::Pending
                })
                .await;
                match step {
                    Ok(mut chunk) => {
                        if response.write_vec(&mut chunk).await.is_err() {
                            here.close();
                            return None;
                        }
                    }
                    Err(Some(trailers)) => {
                        response.finish(trailers);
                        return None;
                    }
                    Err(None) => {
                        response.finish(None);
                        return None;
                    }
                }
            }
        };
        let (_, passed) =
            kinetio::future::join(self.local_stream(req, reader, writer), relay).await;
        if let Some(response) = passed {
            let (reader, _unused, again) = exchange();
            again.deliver(|b| b.extend_from_slice(&bytes));
            again.end();
            upstream.forward(req, reader, response).await;
        }
    }
}

/// Whether a server without its database can't answer `path`.
fn needs_setup(path: &str) -> bool {
    path.starts_with("/v1/")
        || path.starts_with("/mimir.v1.")
        || path.starts_with("/grpc.")
        || matches!(
            path,
            "/readyz" | "/metrics" | "/api/backup" | "/api/uploads"
        )
}

/// The response header a handler sets to have its call passed to the Go
/// server: see [`Front::partly`].
pub const PASS_HEADER: &str = "x-mimir-pass-to-go";

/// The bytes of a gRPC or Connect envelope around one message.
const ENVELOPE: usize = 5;

/// The answer of a handler that can't serve this request yet: in front of
/// the Go server it goes there; alone, the caller reads `why`.
pub fn pass_to_go(ctx: &kakarot::Ctx, why: &str) -> kakarot::Error {
    kakarot::grpcx::add_header(ctx, PASS_HEADER, "1");
    kakarot::Error::new(kakarot::Code::INVALID, why)
}

/// Whether `req` carries the cookie `name` with a value.
/// The length a request says its body has, if it says.
fn content_length(req: &Request<'_>) -> Option<u64> {
    req.header("content-length")?.trim().parse().ok()
}

/// Whether the request carries a whole file and doesn't say it is small:
/// what Go's upload gate counts.
fn carries_large_file(req: &Request<'_>) -> bool {
    uploads::carries_file(req.path())
        && !content_length(req).is_some_and(|n| n <= uploads::SMALL_UPLOAD)
}

fn has_cookie(req: &Request<'_>, name: &str) -> bool {
    req.headers()
        .iter()
        .filter(|h| h.name.eq_ignore_ascii_case("cookie"))
        .filter_map(|h| std::str::from_utf8(h.value).ok())
        .flat_map(|v| v.split(';'))
        .any(|part| {
            let (k, v) = part.trim().split_once('=').unwrap_or((part.trim(), ""));
            k == name && !v.is_empty()
        })
}

/// internal/auth/device.go's `SameOrigin`: the browser's Sec-Fetch-Site,
/// or else the Origin header against the host asked for.
fn same_origin(req: &Request<'_>) -> bool {
    if let Some(site) = req.header("sec-fetch-site").filter(|s| !s.is_empty()) {
        return site == "same-origin" || site == "none";
    }
    let Some(origin) = req.header("origin").filter(|o| !o.is_empty()) else {
        return true;
    };
    match (origin.split_once("://"), req.header("host")) {
        (Some((_, after)), Some(host)) => after.eq_ignore_ascii_case(host),
        (Some((_, after)), None) => after.is_empty(),
        (None, _) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn routes() {
        for path in ["/healthz", "/readyz", "/grpc.health.v1.Health/Check"] {
            assert_eq!(route(path), Route::Local, "{path}");
        }
        for path in [
            "/mimir.v1.ModelService/GetModel",
            "/grpc.reflection.v1.ServerReflection/X",
            "/api/uploads",
            "/api/models/m1/examples",
            "/v1/chat/completions",
            "/auth/sso/okta/callback",
            "/mcp",
            "/metrics",
        ] {
            assert_eq!(route(path), Route::Upstream, "{path}");
        }
        for path in [
            "/",
            "/models/abc",
            "/assets/app.js",
            "/mcpx",
            "/apis",
            "/healthzz",
        ] {
            assert_eq!(route(path), Route::Ui, "{path}");
        }
    }
}
