// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What answers each request: the API and the calls beside it, the pages
//! outside it, or the web app.

use std::collections::HashSet;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use kinetio_http::stream::{BodyReader, ResponseWriter};
use kinetio_http::{HeaderList, Method, Request, Response, Service, StatusCode};

use crate::arrival::Arrivals;
use crate::auth::Guard;
use crate::downloads::upload::passed_over;
use crate::pages::Pages;
use crate::proxies::Proxies;
use crate::refusal;
use crate::seen::Changes;
use crate::sso::redirects::is_callback;
use crate::ui::Ui;
use crate::uploads::Gate;

/// The session cookies, over HTTP and over HTTPS.
const SESSION_COOKIE: &str = "mimir_session";
const SECURE_SESSION_COOKIE: &str = "__Host-mimir_session";

/// What is a program's to call and never a page of the web app, whether or
/// not it is served.
const CALL_PREFIXES: [&str; 5] = ["/mimir.v1.", "/grpc.", "/api/", "/v1/", "/auth/sso/"];
const CALL_PATHS: [&str; 2] = ["/mcp", "/metrics"];

/// The security headers on every answer.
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
    /// The API, the calls beside it and the health checks.
    Local,
    /// The web app.
    Ui,
    /// One of the [`Pages`].
    Page,
    /// A call nothing here serves.
    Nothing,
}

/// Which of them answers `path`, before any API method is added.
pub fn route(path: &str) -> Route {
    if path == "/healthz" || path == "/readyz" || path.starts_with("/grpc.health.v1.Health/") {
        return Route::Local;
    }
    if CALL_PATHS.contains(&path) || CALL_PREFIXES.iter().any(|p| path.starts_with(p)) {
        return Route::Nothing;
    }
    Route::Ui
}

/// The server's root service.
pub struct Front<L> {
    local: L,
    /// The API methods served, as `/package.Service/Method`.
    served: HashSet<String>,
    /// Which plain HTTP calls under /api and /v1, and at /mcp, are served.
    plain: fn(&Request<'_>) -> bool,
    ui: Ui,
    pages: Pages,
    proxies: Rc<Proxies>,
    /// Takes in what the calls are sent.
    arrivals: Arrivals,
    /// Told of every call that may change who may do what.
    changes: Arc<Changes>,
    /// Set for a server that isn't set up yet; true once setup is done and
    /// the full server is on its way.
    not_yet: Option<Arc<AtomicBool>>,
}

impl<L: Service> Front<L> {
    pub fn new(local: L, ui: Ui, proxies: Rc<Proxies>) -> Front<L> {
        Front {
            local,
            served: HashSet::new(),
            plain: |_| false,
            ui,
            pages: Pages::new(),
            proxies,
            arrivals: Arrivals {
                gate: Gate::new(0),
                guard: None,
            },
            changes: Arc::default(),
            not_yet: None,
        }
    }

    /// Answer 503 for every call not served, as a server that isn't set up
    /// yet does. `finished` says that setup is done and the full server is
    /// starting.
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

    /// Serve these pages.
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

    /// Cap the uploads read at once with `gate`, which every core shares.
    pub fn uploads(mut self, gate: Arc<Gate>) -> Front<L> {
        self.arrivals.gate = gate;
        self
    }

    /// Take in large bodies only from those `guard` lets make the call.
    pub fn guarded(mut self, guard: Guard) -> Front<L> {
        self.arrivals.guard = Some(guard);
        self
    }

    /// Serve these API methods.
    pub fn serving(mut self, paths: impl IntoIterator<Item = String>) -> Front<L> {
        self.served.extend(paths);
        self
    }

    /// Serve the plain HTTP calls `serves` says, whose paths name
    /// things and so can't be listed.
    pub fn plain(mut self, serves: fn(&Request<'_>) -> bool) -> Front<L> {
        self.plain = serves;
        self
    }

    /// Who answers `req`.
    fn route(&self, req: &Request<'_>) -> Route {
        let path = req.path();
        let plain = || path.starts_with("/api/") || path.starts_with("/v1/") || path == "/mcp";
        if self.served.contains(path) || (plain() && (self.plain)(req)) {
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

    /// Whether to refuse a request because it carries a session cookie from
    /// another site, but for a sign-in provider sending the browser back.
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

    /// The security headers of an answer.
    fn harden_headers(
        &self,
        req: &Request<'_>,
    ) -> impl Iterator<Item = (&'static str, &'static str)> {
        HARDEN.into_iter().chain(self.https(req).then_some(HSTS))
    }

    /// `response` with the security headers.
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
        if self.cross_site(&req) {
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
                let response = Box::pin(self.ui.serve(&req)).await;
                self.harden(&req, response)
            }
            // Pages are always streamed.
            Route::Page | Route::Nothing => self.not_served(&req),
        }
    }

    fn is_stream(&self, req: &Request<'_>) -> bool {
        // What reads no body doesn't wait for one either: that of a gRPC
        // stream only ends once its caller has been answered.
        let sends = !reads(req);
        if self.too_early(req.path()).is_some() {
            return sends;
        }
        match self.route(req) {
            Route::Local => self.local.is_stream(req),
            Route::Ui => sends || self.ui.is_stream(),
            Route::Nothing => sends,
            Route::Page => true,
        }
    }

    async fn call_stream(&self, req: Request<'_>, body: BodyReader, response: ResponseWriter) {
        let early = self.too_early(req.path()).is_some();
        match self.route(&req) {
            // Boxed, as is all that is rare and large here: a call makes room
            // for the largest of what it may do, and is moved whole.
            Route::Page if !early => Box::pin(self.page(&req, response)).await,
            Route::Ui if reads(&req) && self.ui.is_stream() => {
                Box::pin(self.file(&req, response)).await;
            }
            Route::Local if !early => self.local_stream(req, body, response).await,
            _ => Box::pin(self.unread(req, body, response)).await,
        }
    }
}

impl<L: Service> Front<L> {
    /// A streamed call: the API's (gRPC, gRPC-Web and Connect), and those
    /// beside it.
    async fn local_stream(&self, req: Request<'_>, body: BodyReader, response: ResponseWriter) {
        let Some(response) = self.admit(&req, response).await else {
            return;
        };
        let (here, rest) = self.arrivals.take_in(&req, body).await;
        match here {
            // The slot is held until the call is answered.
            Ok((body, _slot)) => {
                // Not before all of it is here: callers aren't remembered
                // while who may do what may be changing.
                let _change = self.changes.begin(req.path());
                self.local.call_stream(req, body, response).await;
            }
            Err(answer) => Box::pin(refusal::send(*answer, response)).await,
        }
        if let Some(mut rest) = rest {
            Box::pin(passed_over(&mut rest)).await;
        }
    }

    /// A request whose body nobody reads: it is answered at once, and what
    /// comes of the body is thrown away.
    async fn unread(&self, req: Request<'_>, mut body: BodyReader, response: ResponseWriter) {
        let answer = self.call(req).await;
        refusal::send(answer, response).await;
        passed_over(&mut body).await;
    }

    /// One of the [`Pages`].
    async fn page(&self, req: &Request<'_>, response: ResponseWriter) {
        let _change = self.changes.begin(req.path());
        if let Some(response) = self.admit(req, response).await {
            self.pages.serve(req, response).await;
        }
    }

    /// A file of the web app that goes out as it is read.
    async fn file(&self, req: &Request<'_>, response: ResponseWriter) {
        if let Some(response) = self.admit(req, response).await {
            self.ui.send(req, response).await;
        }
    }

    /// Gives a streamed answer what `call` gives the others: a cross-site
    /// request with a session is refused, which leaves `None`, and every
    /// answer carries the security headers.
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
}

/// Whether `req` only asks for something, and sends nothing.
fn reads(req: &Request<'_>) -> bool {
    matches!(req.method(), Method::Get | Method::Head)
}

/// Whether a server without its database can't answer `path`.
fn needs_setup(path: &str) -> bool {
    path.starts_with("/v1/")
        || path.starts_with("/mimir.v1.")
        || path.starts_with("/grpc.")
        || path.starts_with("/api/uploads/")
        || matches!(
            path,
            "/readyz" | "/metrics" | "/api/backup" | "/api/uploads"
        )
}

/// Whether `req` carries the cookie `name` with a value.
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

/// Whether the page that sent `req` is this server's own: the browser's
/// Sec-Fetch-Site, or else the Origin header against the host asked for.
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
            assert_eq!(route(path), Route::Nothing, "{path}");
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
