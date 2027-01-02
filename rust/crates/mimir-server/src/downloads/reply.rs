// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What a plain HTTP call is answered: a small body, a file, or one made
//! while it is sent, and errors in the shapes Go's `uploadError` and
//! `apiError` give them. A file or a made body goes out a piece at a time,
//! each read or made on another thread, and the next only once the caller
//! has taken most of the last. How long a body is, is said beforehand where
//! that is known, and one that can't be finished is cut off, so that nobody
//! takes a part for the whole.

use std::future::Future;
use std::io;
use std::pin::Pin;
use std::time::SystemTime;

use chrono::{DateTime, NaiveDateTime, SubsecRound, Utc};
use kakarot::{Code, Error};
use kinetio_http::stream::ResponseWriter;
use kinetio_http::{HeaderList, Method, Request, StatusCode};

use crate::auth;
use crate::files;
use crate::settings::gojson::{quote, Obj};

// Statuses the HTTP library doesn't name.
const PARTIAL_CONTENT: u16 = 206;
const PRECONDITION_FAILED: u16 = 412;
const RANGE_NOT_SATISFIABLE: u16 = 416;

fn status(code: u16) -> StatusCode {
    StatusCode::from_u16(code).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR)
}

/// How much of a body is read or made at a time.
const PIECE: usize = 256 << 10;

/// A body made while it is sent, away from the serving core.
pub trait Make: Send + 'static {
    /// Adds about `most` bytes to `out`; false once there are no more.
    fn more(&mut self, most: usize, out: &mut Vec<u8>) -> io::Result<bool>;
}

/// A step of a body that waits on the database, on the core it started on.
pub type Next<'a> = Pin<Box<dyn Future<Output = Result<Option<Vec<u8>>, Error>> + 'a>>;

/// A body whose pieces come from the database.
pub trait Pages {
    /// The next piece; `None` after the last.
    fn next(&mut self) -> Next<'_>;
}

pub enum Body {
    Whole(Vec<u8>),
    File {
        file: kinetio::fs::File,
        from: u64,
        len: u64,
    },
    Made(Box<dyn Make>),
    Pages(Box<dyn Pages>),
}

impl Body {
    /// How many bytes it is; `None` for one that shows only as it is made.
    fn size(&self) -> Option<u64> {
        match self {
            Body::Whole(b) => Some(b.len() as u64),
            Body::File { len, .. } => Some(*len),
            Body::Made(_) | Body::Pages(_) => None,
        }
    }
}

/// An answer: its status, headers and body.
pub struct Reply {
    pub status: StatusCode,
    pub headers: Vec<(&'static str, String)>,
    pub body: Body,
}

impl Reply {
    pub fn new(status: StatusCode, content_type: &str, body: Body) -> Reply {
        Reply {
            status,
            headers: vec![
                ("content-type", content_type.to_owned()),
                ("cache-control", "no-store".to_owned()),
            ],
            body,
        }
    }

    /// A JSON answer, ended with a line as Go's encoder ends it.
    pub fn json(status: StatusCode, mut json: String) -> Reply {
        json.push('\n');
        Reply::new(status, "application/json", Body::Whole(json.into_bytes()))
    }

    /// A download, saved under `name`.
    pub fn download(content_type: &str, name: &str, body: Body) -> Reply {
        let mut reply = Reply::new(StatusCode::OK, content_type, body);
        reply.headers.push((
            "content-disposition",
            format!("attachment; filename=\"{name}\""),
        ));
        reply
    }

    /// Sends the answer; `log` names it when it stops part way.
    pub async fn send(self, req: &Request<'_>, mut to: ResponseWriter, log: &str) {
        let mut headers = HeaderList::new();
        for (name, value) in self.headers {
            // Names from people are cleaned, so every value is valid.
            let _ = headers.insert(name, value);
        }
        // With its size a browser shows how much is left; without it the body
        // goes out in chunks.
        match self.body.size() {
            Some(size) => to.send_sized_head(self.status, headers, size),
            None => to.send_head(self.status, headers),
        }
        if req.method() == Method::Head {
            return to.finish(None);
        }
        let sent = match self.body {
            Body::Whole(mut b) => to.write_vec(&mut b).await.map_err(|_| None),
            Body::File { file, from, len } => send_file(&mut to, &file, from, len).await,
            Body::Made(made) => send_made(&mut to, made).await,
            Body::Pages(pages) => send_pages(&mut to, pages).await,
        };
        match sent {
            Ok(()) => to.finish(None),
            // The caller went away.
            Err(None) => {}
            Err(Some(why)) => {
                crate::log::warn(log, &[("error", why.into())]);
                // Only finishing it, or letting go of it, says that it is
                // whole.
                to.abort();
            }
        }
    }
}

/// Why a body stopped part way; `None` when the caller did.
type Stopped = Option<String>;

async fn send_file(
    to: &mut ResponseWriter,
    file: &kinetio::fs::File,
    mut from: u64,
    mut len: u64,
) -> Result<(), Stopped> {
    let mut piece = Vec::with_capacity(PIECE);
    while len > 0 {
        piece.clear();
        let (n, mut read) = file.read_at(piece, from).await;
        let n = n.map_err(|e| Some(e.to_string()))? as u64;
        if n == 0 {
            return Err(Some("the file got shorter".into()));
        }
        // No more than the length said, if the file grew.
        read.truncate(usize::try_from(len).unwrap_or(usize::MAX));
        from += n;
        len = len.saturating_sub(n);
        to.write_vec(&mut read).await.map_err(|_| None)?;
        piece = read;
        piece.reserve(PIECE);
    }
    Ok(())
}

async fn send_made(to: &mut ResponseWriter, mut made: Box<dyn Make>) -> Result<(), Stopped> {
    loop {
        let (back, mut piece, more) = files::aside(move || {
            let mut piece = Vec::with_capacity(PIECE);
            let more = made.more(PIECE, &mut piece);
            (made, piece, more)
        })
        .await;
        made = back;
        to.write_vec(&mut piece).await.map_err(|_| None)?;
        match more {
            Ok(true) => {}
            Ok(false) => return Ok(()),
            Err(e) => return Err(Some(e.to_string())),
        }
    }
}

async fn send_pages(to: &mut ResponseWriter, mut pages: Box<dyn Pages>) -> Result<(), Stopped> {
    while let Some(mut piece) = pages.next().await.map_err(|e| Some(e.message))? {
        to.write_vec(&mut piece).await.map_err(|_| None)?;
    }
    Ok(())
}

/// How an error is written.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Shape {
    /// `{"code", "message"}`.
    Plain,
    /// Go's `apiError`, for the paths under /api/v2:
    /// `{"error": {"code", "message", "status"}}`.
    Nested,
}

/// Connect's name for an error's code and the HTTP status Go gives it.
fn code(e: &Error, shape: Shape) -> (&'static str, StatusCode) {
    let nested = shape == Shape::Nested;
    if e.is(Code::INVALID) {
        ("invalid_argument", StatusCode::BAD_REQUEST)
    } else if e.is(Code::UNAUTHORIZED) {
        ("unauthenticated", StatusCode::UNAUTHORIZED)
    } else if e.is(Code::FORBIDDEN) {
        ("permission_denied", StatusCode::FORBIDDEN)
    } else if e.is(Code::NOT_FOUND) {
        ("not_found", StatusCode::NOT_FOUND)
    } else if e.is(auth::failed_precondition()) {
        ("failed_precondition", status(PRECONDITION_FAILED))
    } else if e.is(auth::rate_limited()) {
        ("resource_exhausted", StatusCode::PAYLOAD_TOO_LARGE)
    } else if nested && e.is(Code::TIMEOUT) {
        ("deadline_exceeded", StatusCode::GATEWAY_TIMEOUT)
    } else if nested && e.is(Code::UNAVAILABLE) {
        ("unavailable", StatusCode::SERVICE_UNAVAILABLE)
    } else {
        ("internal", StatusCode::INTERNAL_SERVER_ERROR)
    }
}

/// The answer to a call that failed.
pub fn refuse(e: &Error, shape: Shape) -> Reply {
    let (name, status) = code(e, shape);
    let said = Obj::new().str("code", name).str("message", &e.message);
    let json = match shape {
        Shape::Plain => said.end(),
        Shape::Nested => {
            let said = said.int("status", i64::from(status.as_u16())).end();
            Obj::new().raw("error", &said).end()
        }
    };
    let mut reply = Reply::json(status, json);
    if shape == Shape::Plain {
        reply.headers.retain(|(name, _)| *name != "cache-control");
    }
    reply
}

/// Up to 15 characters: a cell that is a number to an app. One with leading
/// zeros isn't: an id like 007 stays text.
pub fn plain_number(v: &str) -> bool {
    let digits = v.strip_prefix('-').unwrap_or(v);
    let (whole, part) = match digits.split_once('.') {
        Some((whole, part)) => (whole, Some(part)),
        None => (digits, None),
    };
    let all = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    v.len() < 16 && all(whole) && (whole == "0" || !whole.starts_with('0')) && part.is_none_or(all)
}

/// A cell as JSON, a number when it is one, else text.
pub fn json_value(v: &str) -> String {
    if plain_number(v) {
        v.to_owned()
    } else {
        quote(v)
    }
}

/// A name made safe for a file.
pub fn file_name(name: &str) -> String {
    let safe: String = name
        .chars()
        .filter_map(|c| match c {
            'a'..='z' | 'A'..='Z' | '0'..='9' | '-' | '_' => Some(c),
            ' ' | '.' => Some('-'),
            _ => None,
        })
        .collect();
    if safe.is_empty() {
        return "scoring".into();
    }
    safe
}

pub(super) const HTTP_DATE: &str = "%a, %d %b %Y %H:%M:%S GMT";

fn http_date(s: &str) -> Option<DateTime<Utc>> {
    NaiveDateTime::parse_from_str(s.trim(), HTTP_DATE)
        .ok()
        .map(|t| t.and_utc())
}

/// The part of a file of `size` bytes a Range header asks for.
#[derive(Debug, PartialEq, Eq)]
enum Part {
    /// No range, or one served whole: several at once, or a form this
    /// doesn't read, which a server may ignore.
    All,
    /// From a byte, this many.
    Some(u64, u64),
    /// Past the end.
    None,
}

fn part_of(range: Option<&str>, size: u64) -> Part {
    let Some(asked) = range.and_then(|r| r.trim().strip_prefix("bytes=")) else {
        return Part::All;
    };
    let Some((from, to)) = asked
        .trim()
        .split_once('-')
        .filter(|_| !asked.contains(','))
    else {
        return Part::All;
    };
    let (from, to) = (from.trim(), to.trim());
    if from.is_empty() {
        // The last so many bytes.
        return match to.parse::<u64>() {
            Ok(0) => Part::None,
            Ok(n) => Part::Some(size - n.min(size), n.min(size)),
            Err(_) => Part::All,
        };
    }
    let Ok(from) = from.parse::<u64>() else {
        return Part::All;
    };
    let last = if to.is_empty() {
        u64::MAX
    } else {
        match to.parse::<u64>() {
            Ok(to) if to >= from => to,
            _ => return Part::All,
        }
    };
    if from >= size {
        return Part::None;
    }
    Part::Some(from, last.min(size - 1) - from + 1)
}

/// `file`: 304 when the caller has it as it is, a part when one is asked for.
/// `reply` has the headers and loses its body.
pub fn serve_content(
    req: &Request<'_>,
    file: kinetio::fs::File,
    size: u64,
    changed: Option<SystemTime>,
    mut reply: Reply,
) -> Reply {
    let changed = changed.map(|t| DateTime::<Utc>::from(t).trunc_subsecs(0));
    if let Some(t) = changed {
        reply
            .headers
            .push(("last-modified", t.format(HTTP_DATE).to_string()));
        let since = req.header("if-modified-since").and_then(http_date);
        if since.is_some_and(|since| t <= since) {
            reply.status = StatusCode::NOT_MODIFIED;
            reply.headers.retain(|(name, _)| *name != "content-type");
            reply.body = Body::Whole(Vec::new());
            return reply;
        }
    }
    reply.headers.push(("accept-ranges", "bytes".to_owned()));
    // A part of a file that has changed since the caller's part is no use.
    let same = req
        .header("if-range")
        .is_none_or(|v| changed.is_some() && http_date(v) == changed);
    let (from, len) = match part_of(req.header("range").filter(|_| same), size) {
        Part::All => (0, size),
        Part::Some(from, len) => {
            reply.status = status(PARTIAL_CONTENT);
            let last = (from + len).saturating_sub(1);
            reply
                .headers
                .push(("content-range", format!("bytes {from}-{last}/{size}")));
            (from, len)
        }
        Part::None => {
            reply.status = status(RANGE_NOT_SATISFIABLE);
            reply
                .headers
                .push(("content-range", format!("bytes */{size}")));
            (0, 0)
        }
    };
    reply.body = Body::File { file, from, len };
    reply
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use std::path::PathBuf;

    use kinetio::time::timeout;
    use kinetio_http::stream::BodyReader;
    use kinetio_http::{Response, Service};

    use super::*;
    use crate::obs::watched::wire::{ask, serve, Over, BOTH, LONG};
    use crate::obs::{Watched, Watching};

    const SIZE: usize = 700_000;

    /// Makes so many pieces, and fails after them when it `breaks`.
    #[derive(Clone, Copy)]
    struct Pieces {
        left: usize,
        breaks: bool,
    }

    impl Pieces {
        fn piece(&mut self) -> Result<Option<Vec<u8>>, &'static str> {
            match (self.left.checked_sub(1), self.breaks) {
                (Some(left), _) => {
                    self.left = left;
                    Ok(Some(vec![b'x'; PIECE]))
                }
                (None, true) => Err("the disk is gone"),
                (None, false) => Ok(None),
            }
        }
    }

    impl Make for Pieces {
        fn more(&mut self, _: usize, out: &mut Vec<u8>) -> io::Result<bool> {
            let piece = self.piece().map_err(io::Error::other)?;
            out.extend(piece.iter().flatten());
            Ok(piece.is_some())
        }
    }

    impl Pages for Pieces {
        fn next(&mut self) -> Next<'_> {
            let piece = self.piece();
            Box::pin(async { piece.map_err(|e| Error::new(Code::INTERNAL, e)) })
        }
    }

    /// Bodies of every kind by path, from the files in a folder.
    struct Bodies(PathBuf);

    impl Bodies {
        async fn reply(&self, req: &Request<'_>) -> Reply {
            let pieces = |left, breaks| Box::new(Pieces { left, breaks });
            let (name, more) = match req.path() {
                "/whole" => return Reply::json(StatusCode::OK, "{}".into()),
                "/made" => return csv(Body::Made(pieces(3, false))),
                "/made/breaks" => return csv(Body::Made(pieces(3, true))),
                "/pages" => return csv(Body::Pages(pieces(3, false))),
                "/pages/breaks" => return csv(Body::Pages(pieces(3, true))),
                // A file that got shorter since it was opened.
                "/short" => ("file", 1),
                path => (path.trim_start_matches('/'), 0),
            };
            let file = kinetio::fs::File::open(self.0.join(name)).await.unwrap();
            let about = file.metadata().await.unwrap();
            let changed = about.modified().ok();
            let reply = csv(Body::Whole(Vec::new()));
            serve_content(req, file, about.len() + more, changed, reply)
        }
    }

    fn csv(body: Body) -> Reply {
        Reply::download("text/csv; charset=utf-8", "a.csv", body)
    }

    impl Service for Bodies {
        async fn call(&self, _: Request<'_>) -> Response {
            Response::new(StatusCode::NOT_FOUND)
        }

        fn is_stream(&self, _: &Request<'_>) -> bool {
            true
        }

        async fn call_stream(&self, req: Request<'_>, _: BodyReader, to: ResponseWriter) {
            self.reply(&req).await.send(&req, to, "a test").await;
        }
    }

    /// A folder with a file of [`SIZE`] bytes and an empty one, removed after
    /// the test.
    struct Folder(PathBuf);

    impl Folder {
        fn new() -> Folder {
            let name = format!("mimir-bodies-{}", uuid::Uuid::new_v4());
            let dir = std::env::temp_dir().join(name);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("file"), content()).unwrap();
            std::fs::write(dir.join("empty"), b"").unwrap();
            Folder(dir)
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn content() -> Vec<u8> {
        (0..SIZE).map(|i| (i % 251) as u8).collect()
    }

    /// Over either protocol, with what goes around the server's calls and
    /// without it.
    #[test]
    fn a_download_is_whole_or_an_error() {
        let folder = Folder::new();
        kinetio::block_on(async {
            let bodies = || Bodies(folder.0.clone());
            let watched = serve(Watched::new(bodies(), Watching::Requests));
            for (at, over) in [watched, serve(bodies())]
                .into_iter()
                .flat_map(|at| BOTH.map(|over| (at, over)))
            {
                for (path, want) in [
                    ("/whole", b"{}\n".to_vec()),
                    ("/file", content()),
                    ("/empty", Vec::new()),
                    ("/made", vec![b'x'; 3 * PIECE]),
                    ("/pages", vec![b'x'; 3 * PIECE]),
                ] {
                    let mut got = ask(at, over, ("GET", path), &[]).await;
                    assert_eq!(got.status, 200, "{over:?} {path}");
                    let body = timeout(LONG, got.body()).await.unwrap();
                    assert!(body.unwrap() == want, "{over:?} {path}");
                }
                for path in ["/short", "/made/breaks", "/pages/breaks"] {
                    let mut got = ask(at, over, ("GET", path), &[]).await;
                    assert_eq!(got.status, 200, "{over:?} {path}");
                    let body = timeout(LONG, got.body()).await.unwrap();
                    let body = body.map(|b| b.len());
                    assert!(body.is_err(), "{over:?} {path} looks whole: {body:?}");
                }
            }
        });
    }

    /// What a browser goes by to show how much is left. The library says it
    /// over HTTP/1.1 alone.
    #[test]
    fn a_file_says_its_size_first() {
        let folder = Folder::new();
        kinetio::block_on(async {
            let service = Watched::new(Bodies(folder.0.clone()), Watching::Requests);
            let at = serve(service);
            let size = SIZE.to_string();
            let part = [("range", "bytes=10-19")];
            let past = [("range", "bytes=700000-")];
            for (asked, headers, status, length, sent) in [
                (("GET", "/file"), &[][..], 200, size.as_str(), SIZE),
                (("HEAD", "/file"), &[], 200, &size, 0),
                (("GET", "/file"), &part, 206, "10", 10),
                (("HEAD", "/file"), &part, 206, "10", 0),
                (("GET", "/file"), &past, 416, "0", 0),
                (("GET", "/empty"), &[], 200, "0", 0),
                (("GET", "/whole"), &[], 200, "3", 3),
                (("HEAD", "/whole"), &[], 200, "3", 0),
            ] {
                let mut got = ask(at, Over::Http1, asked, headers).await;
                assert_eq!(got.status, status, "{asked:?}");
                assert_eq!(got.header("content-length"), Some(length), "{asked:?}");
                assert_eq!(got.header("transfer-encoding"), None, "{asked:?}");
                assert_eq!(got.body().await.unwrap().len(), sent, "{asked:?}");
                // The same over HTTP/2, but for the size.
                let mut got = ask(at, Over::Http2, asked, headers).await;
                assert_eq!(got.status, status, "{asked:?}");
                assert_eq!(got.body().await.unwrap().len(), sent, "{asked:?}");
            }
            // One the caller has already.
            let got = ask(at, Over::Http1, ("GET", "/file"), &[]).await;
            let since = got.header("last-modified").unwrap().to_owned();
            let since = [("if-modified-since", since.as_str())];
            let mut got = ask(at, Over::Http1, ("GET", "/file"), &since).await;
            assert_eq!((got.status, got.body().await.unwrap().len()), (304, 0));
            // The size of what is made on the way shows only at its end.
            let got = ask(at, Over::Http1, ("GET", "/made"), &[]).await;
            assert_eq!(got.header("content-length"), None);
        });
    }

    #[test]
    fn numbers_and_names_read() {
        for v in ["0", "-1", "1.50", "-0.0", "123456789012345"] {
            assert!(plain_number(v), "{v}");
        }
        for v in [
            "",
            "-",
            "007",
            "1.",
            ".5",
            "1e3",
            "+1",
            "1,000",
            "1234567890123456",
            " 1",
            "--1",
        ] {
            assert!(!plain_number(v), "{v}");
        }
        assert_eq!(json_value("007"), "\"007\"");
        assert_eq!(json_value("7.0"), "7.0");
        assert_eq!(file_name("Q1. Prices & co/é_x"), "Q1--Prices--co_x");
        assert_eq!(file_name("«»"), "scoring");
    }

    #[test]
    fn ranges() {
        assert_eq!(part_of(None, 10), Part::All);
        assert_eq!(part_of(Some("bytes=0-3"), 10), Part::Some(0, 4));
        assert_eq!(part_of(Some("bytes=4-"), 10), Part::Some(4, 6));
        assert_eq!(part_of(Some("bytes=4-99"), 10), Part::Some(4, 6));
        assert_eq!(part_of(Some("bytes=-3"), 10), Part::Some(7, 3));
        assert_eq!(part_of(Some("bytes=-30"), 10), Part::Some(0, 10));
        assert_eq!(part_of(Some("bytes=-0"), 10), Part::None);
        assert_eq!(part_of(Some("bytes=10-"), 10), Part::None);
        assert_eq!(part_of(Some("bytes=0-"), 0), Part::None);
        assert_eq!(part_of(Some("bytes=5-2"), 10), Part::All);
        assert_eq!(part_of(Some("bytes=0-1,4-5"), 10), Part::All);
        assert_eq!(part_of(Some("rows=0-1"), 10), Part::All);
    }

    #[test]
    fn dates_are_http_s() {
        let t = http_date("Thu, 01 Jan 2026 00:00:05 GMT").unwrap();
        assert_eq!(t.timestamp(), 1_767_225_605);
        assert_eq!(
            t.format(HTTP_DATE).to_string(),
            "Thu, 01 Jan 2026 00:00:05 GMT"
        );
        assert!(http_date("yesterday").is_none());
    }
}
