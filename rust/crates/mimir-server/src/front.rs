// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What answers each request: this server for what it serves already (the
//! health checks and the web app), the Go server behind it for the rest.
//! A path moves here from [`Route::Upstream`] as its service is ported.

use std::rc::Rc;

use kinetio_http::stream::{BodyReader, ResponseWriter};
use kinetio_http::{HeaderList, Request, Response, Service, StatusCode};

use crate::proxies::Proxies;
use crate::ui::Ui;
use crate::upstream::Upstream;

/// The session cookies, as internal/auth/interceptor.go names them.
const SESSION_COOKIE: &str = "mimir_session";
const SECURE_SESSION_COOKIE: &str = "__Host-mimir_session";

/// The Go server's handlers other than the web app, by path: what the mux
/// in internal/server/server.go registers. Everything else is the app.
const GO_PREFIXES: [&str; 5] = ["/mimir.v1.", "/grpc.", "/api/", "/v1/", "/auth/sso/"];
const GO_PATHS: [&str; 2] = ["/mcp", "/metrics"];

/// Who answers a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Route {
    /// The health checks, served here.
    Local,
    /// The web app, served here.
    Ui,
    /// Everything not ported yet, passed to the Go server.
    Upstream,
}

/// Which of the three answers `path`.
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
    ui: Ui,
    upstream: Option<Upstream>,
    proxies: Rc<Proxies>,
}

impl<L: Service> Front<L> {
    pub fn new(local: L, ui: Ui, upstream: Option<Upstream>, proxies: Rc<Proxies>) -> Front<L> {
        Front {
            local,
            ui,
            upstream,
            proxies,
        }
    }

    /// Whether the browser reached us over HTTPS: a trusted proxy's word,
    /// since this server serves plain HTTP.
    fn https(&self, req: &Request<'_>) -> bool {
        req.peer().is_some_and(|p| self.proxies.trusts(p.ip()))
            && req
                .header("x-forwarded-proto")
                .is_some_and(|v| v.trim().eq_ignore_ascii_case("https"))
    }

    /// The Go server's `harden`: a request carrying a session cookie from
    /// another site is refused.
    fn cross_site(&self, req: &Request<'_>) -> bool {
        let https = self.https(req);
        let name = if https {
            SECURE_SESSION_COOKIE
        } else {
            SESSION_COOKIE
        };
        has_cookie(req, name) && !same_origin(req)
    }

    /// The Go server's `harden` headers, on an answer given here.
    fn harden(&self, req: &Request<'_>, response: Response) -> Response {
        let mut response = response
            .header("x-content-type-options", "nosniff")
            .header("x-frame-options", "DENY")
            .header("referrer-policy", "same-origin")
            .header("permissions-policy", "camera=(), microphone=(), geolocation=()")
            .header("cross-origin-opener-policy", "same-origin")
            .header("cross-origin-resource-policy", "same-origin")
            .header(
                "content-security-policy",
                "default-src 'self'; script-src 'self' 'wasm-unsafe-eval'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; worker-src 'self' blob:; connect-src 'self'; frame-ancestors 'none'; base-uri 'self'; form-action 'self'; object-src 'none'",
            );
        if self.https(req) {
            response = response.header(
                "strict-transport-security",
                "max-age=31536000; includeSubDomains",
            );
        }
        response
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
        let route = route(req.path());
        if route != Route::Upstream && self.cross_site(&req) {
            return self.harden(
                &req,
                Response::text("Cross-site requests can't use your sign-in.\n")
                    .status(StatusCode::FORBIDDEN),
            );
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
            // Only reached when there is no Go server to pass it to.
            Route::Upstream => self.not_served(&req),
        }
    }

    fn is_stream(&self, req: &Request<'_>) -> bool {
        match route(req.path()) {
            Route::Local => self.local.is_stream(req),
            Route::Ui => false,
            Route::Upstream => self.upstream.is_some(),
        }
    }

    async fn call_stream(&self, req: Request<'_>, body: BodyReader, response: ResponseWriter) {
        match (route(req.path()), &self.upstream) {
            (Route::Upstream, Some(upstream)) => upstream.forward(req, body, response).await,
            (Route::Local, _) => self.local.call_stream(req, body, response).await,
            _ => response.respond(StatusCode::NOT_FOUND, HeaderList::new()),
        }
    }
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
