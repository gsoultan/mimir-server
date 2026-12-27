// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The web app from the built `web/dist`, as the Go server's `uiHandler`
//! in internal/server/server.go serves it: unknown paths without an
//! extension fall back to index.html so the app's own routes survive a
//! reload, fingerprinted files are cached for good, and the Brotli or gzip
//! copy the build stored goes out when the browser takes it.

use std::path::{Path, PathBuf};
use std::rc::Rc;

use kinetio_http::{Method, Request, Response, StatusCode};

/// The built web app on disk.
#[derive(Clone, Debug)]
pub struct Ui {
    root: Rc<Path>,
}

/// The copies the build stores, smallest first.
const ENCODINGS: [(&str, &str); 2] = [("br", ".br"), ("gzip", ".gz")];

impl Ui {
    pub fn new(root: impl Into<PathBuf>) -> Ui {
        Ui {
            root: Rc::from(root.into()),
        }
    }

    /// Answers a request for the app.
    pub async fn serve(&self, req: &Request<'_>) -> Response {
        if !matches!(req.method(), Method::Get | Method::Head) {
            return text(StatusCode::METHOD_NOT_ALLOWED, "method not allowed\n");
        }
        let Some(mut name) = clean(req.path()) else {
            return text(StatusCode::NOT_FOUND, "404 page not found\n");
        };
        if name.is_empty() {
            name = "index.html".to_owned();
        }
        if !self.is_file(&name).await {
            if extension(&name).is_some() {
                return text(StatusCode::NOT_FOUND, "404 page not found\n");
            }
            name = "index.html".to_owned();
        }
        if !self.is_file("index.html").await {
            return text(
                StatusCode::NOT_FOUND,
                "The web UI isn't built. Run `make web`, or use the API directly.\n",
            );
        }
        let immutable = name.starts_with("assets/")
            || (name.starts_with("wasm/") && name != "wasm/runtime.json");
        let mut response = Response::new(StatusCode::OK).header(
            "cache-control",
            if immutable {
                "public, max-age=31536000, immutable"
            } else {
                "no-cache"
            },
        );
        response = response.header("content-type", content_type(&name));
        let mut file = name.clone();
        if name != "index.html" {
            let accepted = req.header("accept-encoding").unwrap_or("");
            let mut stored = false;
            for (token, ext) in ENCODINGS {
                let copy = format!("{name}{ext}");
                if !self.is_file(&copy).await {
                    continue;
                }
                stored = true;
                if accepts(accepted, token) {
                    response = response.header("content-encoding", token);
                    file = copy;
                    break;
                }
            }
            // With a stored copy, the answer depends on Accept-Encoding even
            // when the plain file goes out.
            if stored {
                response = response.header("vary", "Accept-Encoding");
            }
        }
        match kinetio::fs::read(self.root.join(&file)).await {
            Ok(bytes) => response.body(bytes),
            Err(err) => {
                eprintln!("ui: read {file}: {err}");
                text(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "500 Internal Server Error\n",
                )
            }
        }
    }

    async fn is_file(&self, name: &str) -> bool {
        kinetio::fs::metadata(self.root.join(name))
            .await
            .is_ok_and(|m| m.is_file())
    }
}

fn text(status: StatusCode, body: &'static str) -> Response {
    Response::text(body)
        .status(status)
        .header("x-content-type-options", "nosniff")
}

/// The file a URL path names, relative to the app's root: percent-decoded
/// and with `.` and `..` resolved as Go's `path.Clean` does, so it cannot
/// leave the root. `None` for a path no file can have.
fn clean(path: &str) -> Option<String> {
    let decoded = percent_decode(path)?;
    let mut parts: Vec<&str> = Vec::new();
    for part in decoded.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            p if p.contains('\\') || p.contains('\0') => return None,
            p => parts.push(p),
        }
    }
    Some(parts.join("/"))
}

fn percent_decode(s: &str) -> Option<String> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while let Some(&b) = bytes.get(i) {
        if b == b'%' {
            let hex = bytes.get(i + 1..i + 3)?;
            let hex = std::str::from_utf8(hex).ok()?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(b);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn extension(name: &str) -> Option<&str> {
    let base = name.rsplit('/').next().unwrap_or(name);
    base.rfind('.').map(|i| &base[i..])
}

/// The type Go's `mime.TypeByExtension` gives the files a build holds.
fn content_type(name: &str) -> &'static str {
    match extension(name).map(str::to_ascii_lowercase).as_deref() {
        Some(".html" | ".htm") => "text/html; charset=utf-8",
        Some(".css") => "text/css; charset=utf-8",
        Some(".js" | ".mjs") => "text/javascript; charset=utf-8",
        Some(".json" | ".map") => "application/json",
        Some(".webmanifest") => "application/manifest+json",
        Some(".wasm") => "application/wasm",
        Some(".svg") => "image/svg+xml",
        Some(".png") => "image/png",
        Some(".jpg" | ".jpeg") => "image/jpeg",
        Some(".gif") => "image/gif",
        Some(".webp") => "image/webp",
        Some(".avif") => "image/avif",
        Some(".ico") => "image/vnd.microsoft.icon",
        Some(".woff") => "font/woff",
        Some(".woff2") => "font/woff2",
        Some(".txt") => "text/plain; charset=utf-8",
        Some(".xml") => "text/xml; charset=utf-8",
        Some(".pdf") => "application/pdf",
        _ => "application/octet-stream",
    }
}

/// Whether `header` (an Accept-Encoding value) takes `token`, leaving out
/// codings refused with `q=0`.
fn accepts(header: &str, token: &str) -> bool {
    header.split(',').any(|part| {
        let mut pieces = part.split(';');
        let name = pieces.next().unwrap_or("").trim();
        if !name.eq_ignore_ascii_case(token) {
            return false;
        }
        !pieces.any(|p| {
            p.trim()
                .to_ascii_lowercase()
                .strip_prefix("q=")
                .and_then(|q| q.trim().parse::<f64>().ok())
                .is_some_and(|q| q == 0.0)
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_stay_inside_the_root() {
        assert_eq!(clean("/").as_deref(), Some(""));
        assert_eq!(clean("/assets/app.js").as_deref(), Some("assets/app.js"));
        assert_eq!(clean("/a/../../etc/passwd").as_deref(), Some("etc/passwd"));
        assert_eq!(clean("/%2e%2e/%2e%2e/etc").as_deref(), Some("etc"));
        assert_eq!(clean("//x/./y/").as_deref(), Some("x/y"));
        assert_eq!(clean("/a%5cb"), None);
        assert_eq!(clean("/a%00"), None);
        assert_eq!(clean("/bad%zz"), None);
        assert_eq!(clean("/cut%2"), None);
    }

    #[test]
    fn encodings() {
        assert!(accepts("gzip, deflate, br", "br"));
        assert!(accepts("GZIP;q=0.5", "gzip"));
        assert!(!accepts("br;q=0, gzip", "br"));
        assert!(!accepts("br; q=0.0", "br"));
        assert!(!accepts("", "gzip"));
        assert!(!accepts("brotli", "br"));
    }

    #[test]
    fn types() {
        assert_eq!(content_type("index.html"), "text/html; charset=utf-8");
        assert_eq!(
            content_type("assets/a.b.JS"),
            "text/javascript; charset=utf-8"
        );
        assert_eq!(content_type("wasm/runtime.wasm"), "application/wasm");
        assert_eq!(content_type("assets/x"), "application/octet-stream");
        assert_eq!(extension("a.b/c"), None);
    }
}
