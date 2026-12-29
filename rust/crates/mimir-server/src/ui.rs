// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The web app, built into the server (build.rs) or, while it is being
//! worked on, from a folder (`--web-dir`): unknown paths without an
//! extension fall back to index.html so the app's own routes survive a
//! reload, fingerprinted files are cached for good, and the Brotli or gzip
//! copy the build stored goes out when the browser takes it.

use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use kinetio_http::{Body, Method, Request, Response, StatusCode};

use crate::files;

/// A set of files by name, sorted.
type Built = &'static [(&'static str, &'static [u8])];

/// The web app this server was built with.
static BUILT: Built = include!(concat!(env!("OUT_DIR"), "/web.rs"));

/// The largest file unpacked for a browser that takes no copy: far more
/// than any the app has.
const MAX_FILE: u64 = 64 << 20;

/// The built web app.
#[derive(Clone, Debug)]
pub struct Ui {
    from: Source,
}

/// Where its files are.
#[derive(Clone, Debug)]
enum Source {
    Server(Built),
    Folder(Rc<Path>),
}

/// The copies the build stores, smallest first.
const ENCODINGS: [(&str, &str); 2] = [("br", ".br"), ("gzip", ".gz")];

impl Ui {
    /// The app in the folder `root`, or the one built into the server when
    /// that names none.
    pub fn new(root: impl Into<PathBuf>) -> Ui {
        let root = root.into();
        let from = if root.as_os_str().is_empty() {
            Source::Server(BUILT)
        } else {
            Source::Folder(Rc::from(root))
        };
        Ui { from }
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
        if !self.has(&name).await {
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
        match self.read(&file).await {
            Ok(bytes) => response.body(bytes),
            Err(err) => {
                crate::log::error(
                    "web app: read a file",
                    &[("file", file.into()), ("error", err.to_string().into())],
                );
                text(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "500 Internal Server Error\n",
                )
            }
        }
    }

    /// Whether the app has the file `name`, even if only packed.
    async fn has(&self, name: &str) -> bool {
        match &self.from {
            Source::Server(built) => {
                find(built, name).is_some() || find(built, &format!("{name}.gz")).is_some()
            }
            Source::Folder(_) => self.is_file(name).await,
        }
    }

    async fn is_file(&self, name: &str) -> bool {
        match &self.from {
            Source::Server(built) => find(built, name).is_some(),
            Source::Folder(root) => kinetio::fs::metadata(root.join(name))
                .await
                .is_ok_and(|m| m.is_file()),
        }
    }

    /// A file's bytes; those of one kept only packed, unpacked.
    async fn read(&self, name: &str) -> std::io::Result<Body> {
        let built = match &self.from {
            Source::Folder(root) => return Ok(kinetio::fs::read(root.join(name)).await?.into()),
            Source::Server(built) => built,
        };
        if let Some(bytes) = find(built, name) {
            return Ok(Body::Static(bytes));
        }
        let Some(packed) = find(built, &format!("{name}.gz")) else {
            return Err(std::io::ErrorKind::NotFound.into());
        };
        let unpacked = files::aside(move || {
            let mut out = Vec::new();
            let mut from = flate2::read::GzDecoder::new(packed).take(MAX_FILE);
            from.read_to_end(&mut out).map(|_| out)
        });
        Ok(unpacked.await?.into())
    }
}

fn find(built: Built, name: &str) -> Option<&'static [u8]> {
    let at = built.binary_search_by(|(n, _)| (*n).cmp(name)).ok()?;
    built.get(at).map(|(_, bytes)| *bytes)
}

fn text(status: StatusCode, body: &'static str) -> Response {
    Response::text(body)
        .status(status)
        .header("x-content-type-options", "nosniff")
}

/// The file a URL path names, relative to the app's root: percent-decoded and
/// with `.` and `..` resolved, so it cannot leave the root. `None` for a path
/// no file can have.
fn clean(path: &str) -> Option<String> {
    let decoded = percent_decode(path)?;
    let mut parts: Vec<&str> = Vec::new();
    for part in decoded.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            p if p.contains(['\\', '\0']) => return None,
            // "C:" is a place of its own on Windows, outside any folder.
            p if cfg!(windows) && p.contains(':') => return None,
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
#[allow(clippy::unwrap_used)]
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
        assert_eq!(clean("/C:/x").is_none(), cfg!(windows));
        assert_eq!(clean("/bad%zz"), None);
        assert_eq!(clean("/cut%2"), None);
    }

    #[test]
    fn files_kept_packed_go_out_packed_or_not() {
        use std::io::Write as _;
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        gz.write_all(b"let a = 1;").unwrap();
        let gz: &'static [u8] = gz.finish().unwrap().leak();
        let files: Vec<(&'static str, &'static [u8])> =
            vec![("assets/a.js.gz", gz), ("index.html", b"<p>")];
        let ui = Ui {
            from: Source::Server(files.leak()),
        };
        kinetio::Runtime::new().unwrap().block_on(async move {
            for (name, want) in [
                ("assets/a.js.gz", gz),
                ("assets/a.js", &b"let a = 1;"[..]),
                ("index.html", b"<p>"),
            ] {
                let got = ui.read(name).await.unwrap();
                assert_eq!(got.as_bytes(), want, "{name}");
            }
            assert!(ui.read("assets/b.js").await.is_err());
            assert!(ui.has("assets/a.js").await && !ui.is_file("assets/a.js").await);
        });
    }

    #[test]
    fn the_files_built_in_are_sorted() {
        assert!(BUILT.is_sorted_by_key(|(name, _)| *name));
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
