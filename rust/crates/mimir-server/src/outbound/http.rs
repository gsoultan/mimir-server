// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! HTTP/1.1 requests out, over plain TCP or TLS.
//!
//! kinetio-http's own client looks names up and dials in one step, with no
//! place to refuse an address in between, so this one does those itself and
//! uses kinetio-http's codec for the rest. A client belongs to the core
//! that made it; it keeps a few idle connections, so many small downloads
//! from one place share them.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::io;
use std::rc::Rc;
use std::time::{Duration, Instant};

use kinetio_http::client::{Proxies, Proxy};
use kinetio_http::codec::h1::{parse_response_head, ChunkDecoder, ResponseFraming, ResponseHead};
use kinetio_http::compress::InflateError;
use kinetio_http_tls::ClientConfig;
use mimir_os::cpus;

use super::stream::Stream;
use super::{dial, trusted, Error, Reach};

/// The longest head of an answer that is read.
const MAX_HEAD: usize = 64 * 1024;

/// How long an idle connection is kept.
const IDLE: Duration = Duration::from_secs(90);

/// How a client reaches out.
#[derive(Clone)]
pub struct Settings {
    /// Which addresses it may dial.
    pub reach: Reach,
    /// How long looking a name up and connecting may take.
    pub connect: Duration,
    /// How long agreeing on TLS may take.
    pub handshake: Duration,
    /// How long a request may take from start to end, its answer read.
    pub total: Duration,
    /// How many redirects are followed, on the same host only. With none,
    /// a redirect is the answer.
    pub redirects: usize,
    /// Whether they are followed to other hosts too, for a file anyone may
    /// have: only with no headers sent, and never from https to http.
    pub elsewhere: bool,
    /// How many idle connections are kept.
    pub keep: usize,
    /// The proxies requests go through. The address check is then on the
    /// proxy, which dials for us.
    pub proxies: Proxies,
    /// The certificates trusted, the machine's own when not said.
    pub trust: Option<ClientConfig>,
}

impl Settings {
    /// Dials `reach` directly, with no redirects, within `total`.
    pub fn new(reach: Reach, total: Duration) -> Settings {
        Settings {
            reach,
            connect: Duration::from_secs(30),
            handshake: Duration::from_secs(10),
            total,
            redirects: 0,
            elsewhere: false,
            keep: 2,
            proxies: Proxies::none(),
            trust: None,
        }
    }
}

/// A request to send.
#[derive(Clone, Copy, Debug)]
pub struct Request<'a> {
    pub method: &'a str,
    pub url: &'a str,
    pub headers: &'a [(&'a str, &'a str)],
    pub body: &'a [u8],
}

/// An answer, read whole or up to the most the caller wanted.
#[derive(Debug)]
pub struct Response {
    pub status: u16,
    /// The status as the server put it, Go's `Response.Status`:
    /// "404 Not Found".
    pub status_line: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    /// Whether there was more than the caller wanted.
    pub more: bool,
}

impl Response {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

/// `http.StatusText`: "" for one it has no words for.
pub fn status_text(status: u16) -> &'static str {
    match status {
        400 => "Bad Request",
        401 => "Unauthorized",
        402 => "Payment Required",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        406 => "Not Acceptable",
        407 => "Proxy Authentication Required",
        408 => "Request Timeout",
        409 => "Conflict",
        410 => "Gone",
        411 => "Length Required",
        412 => "Precondition Failed",
        413 => "Request Entity Too Large",
        414 => "Request URI Too Long",
        415 => "Unsupported Media Type",
        416 => "Requested Range Not Satisfiable",
        417 => "Expectation Failed",
        418 => "I'm a teapot",
        421 => "Misdirected Request",
        422 => "Unprocessable Entity",
        423 => "Locked",
        424 => "Failed Dependency",
        425 => "Too Early",
        426 => "Upgrade Required",
        428 => "Precondition Required",
        429 => "Too Many Requests",
        431 => "Request Header Fields Too Large",
        451 => "Unavailable For Legal Reasons",
        500 => "Internal Server Error",
        501 => "Not Implemented",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        504 => "Gateway Timeout",
        505 => "HTTP Version Not Supported",
        506 => "Variant Also Negotiates",
        507 => "Insufficient Storage",
        508 => "Loop Detected",
        510 => "Not Extended",
        511 => "Network Authentication Required",
        300 => "Multiple Choices",
        301 => "Moved Permanently",
        302 => "Found",
        303 => "See Other",
        304 => "Not Modified",
        305 => "Use Proxy",
        307 => "Temporary Redirect",
        308 => "Permanent Redirect",
        _ => "",
    }
}

/// The Host header a request for `url` is sent with, for what signs it.
pub fn authority(url: &str) -> Option<String> {
    Target::parse(url).ok().map(|to| to.authority)
}

/// Where a request goes: the parts of its address.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Target {
    secure: bool,
    host: String,
    port: u16,
    /// The path and query, with what a request line can't carry escaped.
    path: String,
    /// The Host header.
    authority: String,
}

impl Target {
    fn parse(url: &str) -> Result<Target, Error> {
        let clean = escaped(url.split('#').next().unwrap_or(url));
        let u = kinetio_http::codec::h1::Url::parse(&clean).ok_or(Error::Url)?;
        Ok(Target {
            secure: u.secure,
            host: u.host.to_owned(),
            port: u.port,
            path: u.target.to_owned(),
            authority: u.authority(),
        })
    }

    /// Where an answer here points next.
    fn join(&self, location: &str) -> Result<Target, Error> {
        if location.contains("://") {
            return Target::parse(location);
        }
        let scheme = if self.secure { "https" } else { "http" };
        if let Some(rest) = location.strip_prefix("//") {
            return Target::parse(&format!("{scheme}://{rest}"));
        }
        let path = if location.starts_with('/') {
            location.to_owned()
        } else {
            let bare = self.path.split('?').next().unwrap_or("/");
            let folder = bare.rsplit_once('/').map_or("", |(folder, _)| folder);
            format!("{folder}/{location}")
        };
        Target::parse(&format!("{scheme}://{}{path}", self.authority))
    }

    fn origin(&self) -> Origin {
        (self.secure, self.host.to_ascii_lowercase(), self.port)
    }
}

/// A connection is kept for the same scheme, host and port.
type Origin = (bool, String, u16);

/// `url` with a path for its query to hang on, and every byte a request
/// line can't carry escaped.
fn escaped(url: &str) -> String {
    let mut out = String::with_capacity(url.len() + 1);
    let mut pathless = url.find("://").map(|i| i + 3);
    for (i, b) in url.bytes().enumerate() {
        if pathless.is_some_and(|start| i >= start) && matches!(b, b'/' | b'?') {
            if b == b'?' {
                out.push('/');
            }
            pathless = None;
        }
        if (0x21..=0x7e).contains(&b) {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

struct Idle {
    stream: Stream,
    since: Instant,
}

struct Inner {
    settings: Settings,
    idle: RefCell<HashMap<Origin, Vec<Idle>>>,
}

/// Sends requests out. Clones share their idle connections.
#[derive(Clone)]
pub struct Client {
    inner: Rc<Inner>,
}

/// What one try at an exchange came to.
enum Tried {
    Answered(Response),
    /// A kept connection turned out to be closed before anything of the
    /// answer came, so the request can be sent again on a new one.
    Stale,
}

impl Client {
    pub fn new(settings: Settings) -> Client {
        Client {
            inner: Rc::new(Inner {
                settings,
                idle: RefCell::default(),
            }),
        }
    }

    pub fn settings(&self) -> &Settings {
        &self.inner.settings
    }

    /// Sends `req` and reads up to `max` bytes of the answer's body.
    pub async fn send(&self, req: Request<'_>, max: usize) -> Result<Response, Error> {
        let reading = Cell::new(false);
        kinetio::time::timeout(self.inner.settings.total, self.follow(req, max, &reading))
            .await
            .unwrap_or_else(|_| {
                Err(Error::TimedOut {
                    reading: reading.get(),
                })
            })
    }

    /// Sends `req`, and on to where the answer points when it may be.
    async fn follow(
        &self,
        req: Request<'_>,
        max: usize,
        reading: &Cell<bool>,
    ) -> Result<Response, Error> {
        let mut to = Target::parse(req.url)?;
        let mut followed = 0;
        loop {
            let answer = self.exchange(&req, &to, max, reading).await?;
            let redirect = matches!(answer.status, 301 | 302 | 303 | 307 | 308);
            let settings = &self.inner.settings;
            if settings.redirects == 0 || !redirect || req.method != "GET" {
                return Ok(answer);
            }
            let Some(location) = answer.header("location") else {
                return Ok(answer);
            };
            let next = to.join(location)?;
            if followed >= settings.redirects {
                return Err(Error::Redirects);
            }
            // Keys and tokens go only to the server they were given for.
            let same = next.authority.eq_ignore_ascii_case(&to.authority);
            let open = settings.elsewhere && req.headers.is_empty() && (next.secure || !to.secure);
            if !same && !open {
                return Ok(answer);
            }
            to = next;
            followed += 1;
        }
    }

    async fn exchange(
        &self,
        req: &Request<'_>,
        to: &Target,
        max: usize,
        reading: &Cell<bool>,
    ) -> Result<Response, Error> {
        let settings = &self.inner.settings;
        let proxy = settings
            .proxies
            .proxy_for(to.secure, &to.host, to.port)
            .cloned();
        let head = head(req, to, proxy.as_ref())?;
        let origin = to.origin();
        while let Some(mut stream) = self.take(&origin) {
            match self
                .talk(&mut stream, &head, req, max, true, reading)
                .await?
            {
                (Tried::Answered(answer), keep) => {
                    self.put_back(origin, stream, keep).await;
                    return Ok(answer);
                }
                // Sending again is safe for what only reads.
                (Tried::Stale, _) if req.method == "GET" => {}
                (Tried::Stale, _) => return Err(Error::Io(io::ErrorKind::UnexpectedEof.into())),
            }
        }
        let mut stream = self.connect(to, proxy.as_ref()).await?;
        match self
            .talk(&mut stream, &head, req, max, false, reading)
            .await?
        {
            (Tried::Answered(answer), keep) => {
                self.put_back(origin, stream, keep).await;
                Ok(answer)
            }
            (Tried::Stale, _) => Err(Error::Io(io::Error::other("EOF"))),
        }
    }

    /// The newest idle connection still fit for use. One that the other side
    /// closed meanwhile isn't: only what reads could be sent again after it.
    fn take(&self, origin: &Origin) -> Option<Stream> {
        let mut idle = self.inner.idle.borrow_mut();
        let kept = idle.get_mut(origin)?;
        kept.retain(|i| i.since.elapsed() < IDLE);
        while let Some(i) = kept.pop() {
            if i.stream.is_quiet() {
                return Some(i.stream);
            }
        }
        None
    }

    async fn put_back(&self, origin: Origin, stream: Stream, keep: bool) {
        let settings = &self.inner.settings;
        {
            let mut idle = self.inner.idle.borrow_mut();
            for kept in idle.values_mut() {
                kept.retain(|i| i.since.elapsed() < IDLE);
            }
            idle.retain(|_, kept| !kept.is_empty());
            let kept: usize = idle.values().map(Vec::len).sum();
            if keep && kept < settings.keep {
                idle.entry(origin).or_default().push(Idle {
                    stream,
                    since: Instant::now(),
                });
                return;
            }
        }
        stream.close().await;
    }

    async fn connect(&self, to: &Target, proxy: Option<&Proxy>) -> Result<Stream, Error> {
        let settings = &self.inner.settings;
        let (host, port) = proxy.map_or((to.host.as_str(), to.port), |p| (p.host(), p.port()));
        let tcp = dial(host, port, settings.reach, settings.connect).await?;
        let mut stream = Stream::plain(tcp);
        if !to.secure {
            return Ok(stream);
        }
        let trust = match &settings.trust {
            Some(trust) => trust.clone(),
            None => trusted()?,
        };
        let agree = async {
            if let Some(proxy) = proxy {
                tunnel(&mut stream, proxy, to).await?;
            }
            stream.secure(&trust, &to.host).await?;
            Ok(stream)
        };
        kinetio::time::timeout(settings.handshake, agree)
            .await
            .unwrap_or_else(|_| Err(Error::Tls("net/http: TLS handshake timeout".into())))
    }

    /// Sends the request on `stream` and reads the answer. Also says
    /// whether the connection can carry another.
    async fn talk(
        &self,
        stream: &mut Stream,
        head: &[u8],
        req: &Request<'_>,
        max: usize,
        reused: bool,
        reading: &Cell<bool>,
    ) -> Result<(Tried, bool), Error> {
        let mut whole = Vec::with_capacity(head.len() + req.body.len());
        whole.extend_from_slice(head);
        whole.extend_from_slice(req.body);
        if let Err(why) = stream.write_all(whole).await {
            if reused {
                return Ok((Tried::Stale, false));
            }
            return Err(Error::Io(why));
        }
        let mut buf = Vec::new();
        let mut headers = Vec::new();
        let Some(head) = read_head(stream, &mut buf, req.method == "HEAD", &mut headers).await?
        else {
            return Ok((Tried::Stale, false));
        };
        reading.set(true);
        let status_line = status_line(&buf);
        buf.drain(..head.head_len.min(buf.len()));
        let cut = |why| Error::Cut(Box::new(why));
        let body = read_body(stream, buf, head.framing, max)
            .await
            .map_err(cut)?;
        let mut answer = Response {
            status: head.status.as_u16(),
            status_line,
            headers,
            body: body.bytes,
            more: body.more,
        };
        unzip(&mut answer, max).await.map_err(cut)?;
        Ok((Tried::Answered(answer), head.keep_alive && body.clean))
    }
}

/// "404 Not Found", from the "HTTP/1.1 404 Not Found" an answer starts with.
fn status_line(answer: &[u8]) -> String {
    let line = answer.split(|&b| b == b'\r').next().unwrap_or(&[]);
    String::from_utf8_lossy(line.get(9..).unwrap_or(&[]))
        .trim()
        .to_owned()
}

/// The request's first lines, up to its body.
fn head(req: &Request<'_>, to: &Target, proxy: Option<&Proxy>) -> Result<Vec<u8>, Error> {
    let mut out = String::with_capacity(256);
    out.push_str(req.method);
    out.push(' ');
    // A proxy is told the whole address of a plain request.
    let through = proxy.filter(|_| !to.secure);
    if through.is_some() {
        out.push_str("http://");
        out.push_str(&to.authority);
    }
    out.push_str(&to.path);
    out.push_str(" HTTP/1.1\r\nHost: ");
    out.push_str(&to.authority);
    out.push_str("\r\n");
    let mut asked = false;
    for (name, value) in req.headers {
        let sane = !name.is_empty()
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b))
            && value
                .bytes()
                .all(|b| b == b'\t' || (b >= 0x20 && b != 0x7f));
        if !sane {
            return Err(Error::Url);
        }
        asked |= name.eq_ignore_ascii_case("accept-encoding");
        push_header(&mut out, name, value);
    }
    if !asked {
        push_header(&mut out, "Accept-Encoding", "gzip");
    }
    if let Some(value) = through.and_then(Proxy::authorization) {
        push_header(&mut out, "Proxy-Authorization", value);
    }
    if !req.body.is_empty() || matches!(req.method, "POST" | "PUT" | "PATCH") {
        push_header(&mut out, "Content-Length", &req.body.len().to_string());
    }
    out.push_str("\r\n");
    Ok(out.into_bytes())
}

fn push_header(out: &mut String, name: &str, value: &str) {
    out.push_str(name);
    out.push_str(": ");
    out.push_str(value);
    out.push_str("\r\n");
}

/// Asks the proxy for a way through to `to`.
async fn tunnel(stream: &mut Stream, proxy: &Proxy, to: &Target) -> Result<(), Error> {
    let name = if to.host.contains(':') {
        format!("[{}]:{}", to.host, to.port)
    } else {
        format!("{}:{}", to.host, to.port)
    };
    let mut ask = format!("CONNECT {name} HTTP/1.1\r\nHost: {name}\r\n");
    if let Some(value) = proxy.authorization() {
        push_header(&mut ask, "Proxy-Authorization", value);
    }
    ask.push_str("\r\n");
    stream
        .write_all(ask.into_bytes())
        .await
        .map_err(Error::Io)?;
    let mut buf = Vec::new();
    // Its answer has no body, like one to HEAD.
    let head = read_head(stream, &mut buf, true, &mut Vec::new())
        .await?
        .ok_or_else(|| Error::Io(io::ErrorKind::UnexpectedEof.into()))?;
    if !(200..300).contains(&head.status.as_u16()) {
        return Err(Error::Proxy(head.status.as_u16()));
    }
    // The server speaks only when spoken to; bytes here are not its.
    if head.head_len != buf.len() {
        return Err(Error::Protocol);
    }
    Ok(())
}

/// Reads until the head of the final answer is in `buf`, or gives `None`
/// when the connection ends before a byte of it.
async fn read_head(
    stream: &mut Stream,
    buf: &mut Vec<u8>,
    bodyless: bool,
    headers: &mut Vec<(String, String)>,
) -> Result<Option<ResponseHead>, Error> {
    loop {
        headers.clear();
        let parsed = parse_response_head(buf, MAX_HEAD, bodyless, |name, value| {
            headers.push((name.to_owned(), value.to_owned()));
        });
        match parsed {
            Ok(Some(head)) if head.status.as_u16() < 200 && head.status.as_u16() != 101 => {
                buf.drain(..head.head_len.min(buf.len()));
            }
            Ok(Some(head)) => return Ok(Some(head)),
            Ok(None) => match stream.read(buf).await {
                Ok(0) if buf.is_empty() => return Ok(None),
                Ok(0) => return Err(Error::Io(io::ErrorKind::UnexpectedEof.into())),
                Ok(_) => {}
                Err(_) if buf.is_empty() => return Ok(None),
                Err(why) => return Err(Error::Io(why)),
            },
            Err(_) => return Err(Error::Protocol),
        }
    }
}

struct Body {
    bytes: Vec<u8>,
    more: bool,
    /// Whether exactly the answer was read, so the connection is ready for
    /// another.
    clean: bool,
}

/// Reads a body of which `buf` is the start, no further than `max`.
async fn read_body(
    stream: &mut Stream,
    mut buf: Vec<u8>,
    framing: ResponseFraming,
    max: usize,
) -> Result<Body, Error> {
    let eof = || Error::Io(io::ErrorKind::UnexpectedEof.into());
    match framing {
        ResponseFraming::None => Ok(Body {
            clean: buf.is_empty(),
            bytes: Vec::new(),
            more: false,
        }),
        ResponseFraming::Length(n) => {
            let want = n.min(max);
            while buf.len() < want {
                if stream.read(&mut buf).await.map_err(Error::Io)? == 0 {
                    return Err(eof());
                }
            }
            let clean = buf.len() == n;
            buf.truncate(want);
            Ok(Body {
                bytes: buf,
                more: n > max,
                clean,
            })
        }
        ResponseFraming::Chunked => {
            let mut decoder = ChunkDecoder::new();
            let mut bytes = Vec::new();
            loop {
                let room = max.saturating_add(1).saturating_sub(bytes.len());
                let used = decoder
                    .decode(&buf, &mut bytes, room)
                    .map_err(|_| Error::Protocol)?;
                buf.drain(..used.min(buf.len()));
                if bytes.len() > max {
                    bytes.truncate(max);
                    return Ok(Body {
                        bytes,
                        more: true,
                        clean: false,
                    });
                }
                if decoder.is_done() {
                    return Ok(Body {
                        bytes,
                        more: false,
                        clean: buf.is_empty(),
                    });
                }
                if stream.read(&mut buf).await.map_err(Error::Io)? == 0 {
                    return Err(eof());
                }
            }
        }
        ResponseFraming::UntilClose => {
            while buf.len() <= max {
                if stream.read(&mut buf).await.map_err(Error::Io)? == 0 {
                    break;
                }
            }
            let more = buf.len() > max;
            buf.truncate(max);
            Ok(Body {
                bytes: buf,
                more,
                clean: false,
            })
        }
    }
}

/// A zipped body larger than this is opened off the core.
const OPEN_HERE: usize = 256 * 1024;

/// Opens a body that came gzipped, as Go's transport does for the asker.
async fn unzip(answer: &mut Response, max: usize) -> Result<(), Error> {
    let zipped = answer
        .header("content-encoding")
        .is_some_and(|coding| coding.trim().eq_ignore_ascii_case("gzip"));
    if !zipped || answer.body.is_empty() {
        return Ok(());
    }
    let body = std::mem::take(&mut answer.body);
    let (open, opened) = if body.len() > OPEN_HERE {
        cpus::aside(move || gunzip(&body, max)).await
    } else {
        gunzip(&body, max)
    };
    match opened {
        Ok(()) => {}
        // One cut short, or that opens past the limit, has more than was
        // wanted.
        Err(_) if answer.more => {}
        Err(InflateError::TooLarge) => answer.more = true,
        Err(_) => return Err(Error::Protocol),
    }
    answer.body = open;
    answer.headers.retain(|(name, _)| {
        !name.eq_ignore_ascii_case("content-encoding")
            && !name.eq_ignore_ascii_case("content-length")
    });
    Ok(())
}

fn gunzip(body: &[u8], max: usize) -> (Vec<u8>, Result<(), InflateError>) {
    let mut open = Vec::new();
    let opened = kinetio_http::compress::gunzip(body, &mut open, max);
    (open, opened)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::io::{Read as _, Write as _};

    use super::*;

    /// A server may close a connection at any time while nothing is asked
    /// on it, and what isn't only a question can't be sent again to find
    /// out: a webhook, a sign-in's code.
    #[test]
    fn a_connection_closed_meanwhile_is_not_used() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/hook", listener.local_addr().unwrap());
        // It answers once on each connection, and hangs up without a word.
        let server = std::thread::spawn(move || {
            for _ in 0..3 {
                let (mut s, _) = listener.accept().unwrap();
                let (mut asked, mut b) = (Vec::new(), [0; 1024]);
                while !asked.ends_with(b"{}") {
                    let n = s.read(&mut b).unwrap();
                    asked.extend(&b[..n]);
                }
                s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok")
                    .unwrap();
            }
        });
        kinetio::Runtime::new().unwrap().block_on(async {
            let client = Client::new(Settings::new(Reach::NotMetadata, Duration::from_secs(10)));
            let hook = Request {
                method: "POST",
                url: &url,
                headers: &[],
                body: b"{}",
            };
            for _ in 0..3 {
                let answer = client.send(hook, 64).await.unwrap();
                assert_eq!((answer.status, answer.body.as_slice()), (200, &b"ok"[..]));
                let until = Instant::now() + Duration::from_secs(10);
                let kept = || {
                    client
                        .inner
                        .idle
                        .borrow()
                        .values()
                        .map(Vec::len)
                        .sum::<usize>()
                };
                assert_eq!(kept(), 1);
                let quiet = || {
                    let idle = client.inner.idle.borrow();
                    idle.values().flatten().any(|i| i.stream.is_quiet())
                };
                while quiet() {
                    assert!(Instant::now() < until, "the end never arrived");
                    kinetio::time::sleep(Duration::from_millis(1)).await;
                }
            }
        });
        server.join().unwrap();
    }
}
