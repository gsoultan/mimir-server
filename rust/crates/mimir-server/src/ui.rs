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
//!
//! Anyone may ask for these files, signed in or not, as often as they like
//! and without reading the answers. So no answer has a copy of its own: all
//! share the bytes built into the server, and a file of a folder is read a
//! piece at a time as it goes out.

use std::io::{self, Read as _};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{LazyLock, OnceLock};

use kinetio_http::stream::ResponseWriter;
use kinetio_http::{Body, Method, Request, Response, StatusCode};

use crate::downloads::reply::{self, Reply};
use crate::predict::places::Places;
use crate::{files, refusal};

/// A file of the app as it was built in.
#[derive(Debug)]
struct File {
    name: &'static str,
    bytes: &'static [u8],
    /// What is packed in it, once somebody has asked for that.
    unpacked: OnceLock<&'static [u8]>,
}

/// A set of files, sorted by name.
type Built = &'static [File];

// `FILES`, the web app this server was built with; build.rs writes it.
include!(concat!(env!("OUT_DIR"), "/web.rs"));

/// The largest file unpacked for a browser that takes no copy: far more
/// than any the app has.
const MAX_FILE: u64 = 64 << 20;

/// Whose turn it is to unpack a file. Whoever asks for the same one meanwhile
/// waits here, without a thread, and finds it done.
static UNPACKING: LazyLock<Places> = LazyLock::new(|| Places::new(1));

impl File {
    const fn new(name: &'static str, bytes: &'static [u8]) -> File {
        File {
            name,
            bytes,
            unpacked: OnceLock::new(),
        }
    }

    /// What this gzip file has packed in it. It is unpacked the first time
    /// and then stays in memory for as long as the server runs, for every
    /// answer to share. What bounds that is the app itself: about 20 MB when
    /// each of its files was asked for this way.
    async fn unpacked(&'static self) -> io::Result<&'static [u8]> {
        if let Some(bytes) = self.unpacked.get() {
            return Ok(bytes);
        }
        let turn = UNPACKING.take().await;
        if let Some(bytes) = self.unpacked.get() {
            return Ok(bytes);
        }
        let work = files::aside(move || {
            // Kept until it is done, also when whoever asked has left.
            let _turn = turn;
            let mut out = Vec::new();
            let mut from = flate2::read::GzDecoder::new(self.bytes).take(MAX_FILE);
            from.read_to_end(&mut out)?;
            Ok(*self
                .unpacked
                .get_or_init(|| Box::leak(out.into_boxed_slice())))
        });
        work.await
    }
}

fn find(built: Built, name: &str) -> Option<&'static File> {
    let at = built.binary_search_by(|f| f.name.cmp(name)).ok()?;
    built.get(at)
}

/// The bytes of the file `name`; those of one kept only packed, unpacked.
async fn read(built: Built, name: &str) -> io::Result<&'static [u8]> {
    if let Some(file) = find(built, name) {
        return Ok(file.bytes);
    }
    match find(built, &format!("{name}.gz")) {
        Some(packed) => packed.unpacked().await,
        None => Err(io::ErrorKind::NotFound.into()),
    }
}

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

/// The file that answers a request, and the headers it goes out with.
struct Found {
    file: String,
    headers: Vec<(&'static str, &'static str)>,
}

impl Ui {
    /// The app in the folder `root`, or the one built into the server when
    /// that names none.
    pub fn new(root: impl Into<PathBuf>) -> Ui {
        let root = root.into();
        let from = if root.as_os_str().is_empty() {
            Source::Server(&FILES)
        } else {
            Source::Folder(Rc::from(root))
        };
        Ui { from }
    }

    /// Whether the app's files go out with [`Ui::send`], as those of a folder
    /// do, and not with [`Ui::serve`].
    pub fn is_stream(&self) -> bool {
        matches!(self.from, Source::Folder(_))
    }

    /// Answers a request for the app built into the server.
    pub async fn serve(&self, req: &Request<'_>) -> Response {
        let Found { file, headers } = match self.look_up(req).await {
            Ok(found) => found,
            Err(why) => return why,
        };
        let bytes = match &self.from {
            Source::Server(built) => read(built, &file).await,
            // Those are sent.
            Source::Folder(_) => Err(io::ErrorKind::Unsupported.into()),
        };
        match bytes {
            Ok(bytes) => headers
                .into_iter()
                .fold(Response::new(StatusCode::OK), |answer, (name, value)| {
                    answer.header(name, value)
                })
                .body(Body::Static(bytes)),
            Err(e) => unreadable(file, &e),
        }
    }

    /// Answers a request for the app in a folder. A file takes no more
    /// memory than a piece of it, however large it is and however slowly the
    /// caller reads.
    pub async fn send(&self, req: &Request<'_>, to: ResponseWriter) {
        match self.open(req).await {
            Ok(reply) => reply.send(req, to, "web app").await,
            Err(why) => refusal::send(why, to).await,
        }
    }

    async fn open(&self, req: &Request<'_>) -> Result<Reply, Response> {
        let Source::Folder(root) = &self.from else {
            return Err(self.serve(req).await);
        };
        let Found { file, headers } = self.look_up(req).await?;
        let opened = async {
            let file = kinetio::fs::File::open(root.join(&file)).await?;
            let len = file.metadata().await?.len();
            Ok(reply::Body::File { file, from: 0, len })
        };
        let body = opened.await.map_err(|e| unreadable(file, &e))?;
        let headers = headers.into_iter().map(|(name, v)| (name, v.to_owned()));
        Ok(Reply {
            status: StatusCode::OK,
            headers: headers.collect(),
            body,
        })
    }

    /// The file `req` asks for, or why there is none to send.
    async fn look_up(&self, req: &Request<'_>) -> Result<Found, Response> {
        let missing = || text(StatusCode::NOT_FOUND, "404 page not found\n");
        if !matches!(req.method(), Method::Get | Method::Head) {
            let why = "method not allowed\n";
            return Err(text(StatusCode::METHOD_NOT_ALLOWED, why));
        }
        let mut name = clean(req.path()).ok_or_else(missing)?;
        if name.is_empty() {
            name = "index.html".to_owned();
        }
        if !self.has(&name).await {
            if extension(&name).is_some() {
                return Err(missing());
            }
            name = "index.html".to_owned();
        }
        if !self.is_file("index.html").await {
            return Err(text(
                StatusCode::NOT_FOUND,
                "The web UI isn't built. Run `make web`, or use the API directly.\n",
            ));
        }
        let immutable = name.starts_with("assets/")
            || (name.starts_with("wasm/") && name != "wasm/runtime.json");
        let mut headers = vec![
            (
                "cache-control",
                if immutable {
                    "public, max-age=31536000, immutable"
                } else {
                    "no-cache"
                },
            ),
            ("content-type", content_type(&name)),
        ];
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
                    headers.push(("content-encoding", token));
                    file = copy;
                    break;
                }
            }
            // With a stored copy, the answer depends on Accept-Encoding even
            // when the plain file goes out.
            if stored {
                headers.push(("vary", "Accept-Encoding"));
            }
        }
        Ok(Found { file, headers })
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
}

/// The answer when a file that is there can't be read.
fn unreadable(file: String, why: &io::Error) -> Response {
    crate::log::error(
        "web app: read a file",
        &[("file", file.into()), ("error", why.to_string().into())],
    );
    text(
        StatusCode::INTERNAL_SERVER_ERROR,
        "500 Internal Server Error\n",
    )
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
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use kinetio::future::join;
    use kinetio_http::{Headers, Version};
    use kinetio_http_service::stream::exchange;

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

    /// `text` as a file built in packed.
    fn packed(text: &[u8]) -> &'static [u8] {
        use std::io::Write as _;
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        gz.write_all(text).unwrap();
        gz.finish().unwrap().leak()
    }

    /// An app with one script that is kept only packed.
    fn app(gz: &'static [u8]) -> (Ui, Built) {
        let files = vec![
            File::new("assets/a.js.gz", gz),
            File::new("index.html", b"<p>"),
        ];
        let files: Built = files.leak();
        let from = Source::Server(files);
        (Ui { from }, files)
    }

    fn get(path: &str) -> Request<'_> {
        Request::new(Method::Get, path, Version::Http2, Headers::empty(), b"")
    }

    #[test]
    fn files_kept_packed_go_out_packed_or_not() {
        let gz = packed(b"let a = 1;");
        let (ui, files) = app(gz);
        kinetio::Runtime::new().unwrap().block_on(async move {
            for (name, want) in [
                ("assets/a.js.gz", gz),
                ("assets/a.js", &b"let a = 1;"[..]),
                ("index.html", b"<p>"),
            ] {
                assert_eq!(read(files, name).await.unwrap(), want, "{name}");
            }
            assert!(read(files, "assets/b.js").await.is_err());
            assert!(ui.has("assets/a.js").await && !ui.is_file("assets/a.js").await);
        });
    }

    /// Anyone may ask for a large file a hundred times and read none of the
    /// answers: that takes no more memory, and no more work, than once.
    #[test]
    fn a_file_is_unpacked_once_for_everyone() {
        let text = vec![b'a'; 1 << 20];
        let (ui, _) = app(packed(&text));
        kinetio::Runtime::new().unwrap().block_on(async {
            let request = get("/assets/a.js");
            let ask = || ui.serve(&request);
            let ((one, two), three) = join(join(ask(), ask()), ask()).await;
            let mut places = Vec::new();
            for answer in [one, two, three, ask().await] {
                let Body::Static(bytes) = answer.body_ref() else {
                    panic!("an answer with a copy of its own");
                };
                assert!(*bytes == text);
                places.push(bytes.as_ptr());
            }
            places.dedup();
            assert_eq!(places.len(), 1, "unpacked more than once");
        });
    }

    /// The same for the app in a folder: an answer nobody reads has a piece
    /// of the file in memory, not all of it.
    #[test]
    fn a_file_of_a_folder_goes_out_as_it_is_read() {
        const LARGE: usize = 3 << 20;
        let dir = std::env::temp_dir().join(format!("mimir-ui-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(dir.join("wasm")).unwrap();
        std::fs::write(dir.join("index.html"), "<p>").unwrap();
        std::fs::write(dir.join("wasm/a.wasm"), vec![7; LARGE]).unwrap();
        let ui = Ui::new(&dir);
        assert!(ui.is_stream() && !Ui::new("").is_stream());
        kinetio::Runtime::new().unwrap().block_on(async {
            let (_body, writer, transport) = exchange();
            let request = get("/wasm/a.wasm");
            let reading = async {
                let (mut all, mut most) = (0, 0);
                while all < LARGE && !transport.is_aborted() {
                    transport.outbound(|b| {
                        most = most.max(b.len());
                        all += b.len();
                        b.clear();
                    });
                    kinetio::yield_now().await;
                }
                (all, most)
            };
            let both = join(ui.send(&request, writer), reading);
            let long = std::time::Duration::from_secs(20);
            let ((), (all, most)) = kinetio::time::timeout(long, both).await.unwrap();
            assert_eq!(transport.announced_length(), Some(LARGE as u64));
            assert_eq!(all, LARGE);
            assert!(most <= 256 << 10, "{most} bytes at once");
        });
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_files_built_in_are_sorted() {
        assert!(FILES.is_sorted_by_key(|f| f.name));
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
