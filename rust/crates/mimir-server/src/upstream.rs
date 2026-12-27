// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The Go server behind this one. Every call the Rust server does not serve
//! yet goes to it whole: method, path, headers and body as they arrive, and
//! the answer back the same way, trailers included, so gRPC, Connect
//! streams, uploads and downloads all pass through.
//!
//! The Go server is reached over HTTP/2 without TLS (it speaks it: see
//! `Protocols` in internal/server/server.go), one multiplexed connection
//! per core, made again when it closes. The Go server sees the host the
//! client asked for, and the client's address in X-Forwarded-For, so give
//! it `-trusted-proxies` with this server's address (127.0.0.1 when both
//! run on one machine).

use std::cell::RefCell;
use std::net::SocketAddr;
use std::rc::Rc;
use std::time::Duration;

use kinetio_http::client::{ClientError, Http2Client, Http2Stream};
use kinetio_http::stream::{BodyReader, ResponseWriter};
use kinetio_http::{HeaderList, Request, StatusCode};

use crate::proxies::Proxies;

/// How long to wait for the Go server to take a connection.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

/// Headers that belong to one hop and are not passed on (RFC 9110 7.6.1),
/// with the ones HTTP/2 forbids.
const HOP_BY_HOP: [&str; 9] = [
    "connection",
    "keep-alive",
    "proxy-connection",
    "proxy-authenticate",
    "proxy-authorization",
    "te",
    "trailer",
    "transfer-encoding",
    "upgrade",
];

/// One core's way to the Go server.
#[derive(Clone)]
pub struct Upstream {
    url: Rc<str>,
    client: Rc<RefCell<Option<Http2Client>>>,
    proxies: Rc<Proxies>,
}

impl Upstream {
    pub fn new(url: &str, proxies: Rc<Proxies>) -> Upstream {
        Upstream {
            url: Rc::from(url.trim_end_matches('/')),
            client: Rc::default(),
            proxies,
        }
    }

    /// The open connection, or a new one.
    async fn client(&self) -> Result<Http2Client, ClientError> {
        let open = self.client.borrow().clone().filter(Http2Client::is_open);
        if let Some(client) = open {
            return Ok(client);
        }
        let client = Http2Client::connect_with(&self.url, None, CONNECT_TIMEOUT).await?;
        *self.client.borrow_mut() = Some(client.clone());
        Ok(client)
    }

    /// Whether the Go server takes a connection.
    pub async fn ping(&self) -> Result<(), String> {
        self.client().await.map(drop).map_err(|e| e.to_string())
    }

    /// Pass `req` to the Go server and its answer back.
    pub async fn forward(&self, req: Request<'_>, mut body: BodyReader, out: ResponseWriter) {
        let headers = self.request_headers(&req);
        let path = req.target();
        let method = req.method().as_str();
        // A request with nothing to send says so up front; one with a body
        // streams it.
        let empty = req.header("content-length") == Some("0")
            || (req.header("content-length").is_none()
                && req.header("transfer-encoding").is_none()
                && matches!(method, "GET" | "HEAD" | "DELETE" | "OPTIONS"));
        let stream = match self
            .open(method, req.header("host"), path, &headers, empty)
            .await
        {
            Ok(stream) => stream,
            Err(err) => {
                eprintln!("upstream: {method} {path}: {err}");
                return bad_gateway(out).await;
            }
        };
        let stream = &stream;
        // The body goes up while the answer comes down: a bidirectional
        // stream (the worker link) needs both at once, and a server that
        // answers before reading everything is not held up.
        let send = async {
            if empty {
                return std::future::pending::<()>().await;
            }
            let mut piece = Vec::with_capacity(64 * 1024);
            loop {
                piece.clear();
                match body.read(&mut piece).await {
                    Ok(0) => {
                        stream.finish();
                        // Done sending; the answer decides when this ends.
                        return std::future::pending::<()>().await;
                    }
                    Ok(_) => {
                        if stream.write(&piece).await.is_err() {
                            // The Go server stopped reading: its answer,
                            // if any, still comes down.
                            return std::future::pending::<()>().await;
                        }
                    }
                    // The client went away part way: stop, and dropping
                    // the stream resets it for the Go server.
                    Err(_) => return,
                }
            }
        };
        let relay = relay(stream, out, method, path);
        kinetio::future::select(relay, send).await;
    }

    async fn open(
        &self,
        method: &str,
        host: Option<&str>,
        path: &str,
        headers: &HeaderList,
        end_stream: bool,
    ) -> Result<Http2Stream, ClientError> {
        let mut retried = false;
        loop {
            let client = self.client().await?;
            let opened = match host {
                Some(host) => {
                    client
                        .request_to(method, host, path, headers, end_stream)
                        .await
                }
                None => client.request(method, path, headers, end_stream).await,
            };
            match opened {
                // Refused before anything was sent (the connection was
                // closing): safe to try once more on a new one.
                Err(ClientError::Reset(7)) if !retried => {
                    retried = true;
                    *self.client.borrow_mut() = None;
                }
                other => return other,
            }
        }
    }

    /// The request's headers for the Go server: without the ones for this
    /// hop, names in lower case as HTTP/2 wants, and with
    /// X-Forwarded-For and X-Forwarded-Proto set the way a trusted proxy
    /// sets them.
    fn request_headers(&self, req: &Request<'_>) -> HeaderList {
        let peer = req.peer().map(|p: SocketAddr| p.ip());
        let trusted = peer.is_some_and(|ip| self.proxies.trusts(ip));
        let named = connection_named(req.header("connection"));
        let mut headers = HeaderList::new();
        let mut forwarded_for = String::new();
        let mut forwarded_proto = None;
        for header in req.headers() {
            let name = header.name.to_ascii_lowercase();
            let Ok(value) = std::str::from_utf8(header.value) else {
                continue;
            };
            match name.as_str() {
                "host" => continue,
                // Only what a trusted proxy before us said is kept.
                "x-forwarded-for" => {
                    if trusted {
                        if !forwarded_for.is_empty() {
                            forwarded_for.push_str(", ");
                        }
                        forwarded_for.push_str(value.trim());
                    }
                    continue;
                }
                "x-forwarded-proto" => {
                    if trusted && forwarded_proto.is_none() {
                        forwarded_proto = Some(value.trim().to_owned());
                    }
                    continue;
                }
                // gRPC asks for trailers this way; HTTP/2 allows only it.
                "te" if value.trim().eq_ignore_ascii_case("trailers") => {
                    let _ = headers.insert("te", "trailers");
                    continue;
                }
                _ => {}
            }
            if is_hop_by_hop(&name, &named) {
                continue;
            }
            let _ = headers.insert(name, value.to_owned());
        }
        // The Go server trusts this one, so it should see what it would
        // have seen had the client come straight to it. A client on this
        // machine that no one forwarded for is just that, and naming it in
        // X-Forwarded-For would make the Go server take it for one a proxy
        // heard from anywhere (it refuses a plain worker link from such a
        // one, and lets a local one in).
        if !trusted && peer.is_some_and(|ip| ip.is_loopback()) {
            return headers;
        }
        if let Some(ip) = peer {
            if !forwarded_for.is_empty() {
                forwarded_for.push_str(", ");
            }
            forwarded_for.push_str(&ip.to_string());
        }
        if !forwarded_for.is_empty() {
            let _ = headers.insert("x-forwarded-for", forwarded_for);
        }
        // This server takes plain HTTP only; HTTPS is a trusted proxy's word.
        let _ = headers.insert(
            "x-forwarded-proto",
            forwarded_proto.unwrap_or_else(|| "http".to_owned()),
        );
        headers
    }
}

/// Copy the Go server's answer on `stream` to `out`.
async fn relay(stream: &Http2Stream, mut out: ResponseWriter, method: &str, path: &str) {
    let (status, upstream_headers) = match stream.response().await {
        Ok(head) => head,
        Err(err) => {
            eprintln!("upstream: {method} {path}: {err}");
            return bad_gateway(out).await;
        }
    };
    let mut headers = HeaderList::new();
    let named = connection_named(upstream_headers.get("connection"));
    for (name, value) in upstream_headers.iter() {
        if is_hop_by_hop(name, &named) {
            continue;
        }
        // A header the Go server sent is valid; one that is not is dropped
        // rather than failing the whole answer.
        let _ = headers.insert(name.to_owned(), value.to_owned());
    }
    out.send_head(status, headers);
    let mut piece = Vec::with_capacity(64 * 1024);
    loop {
        piece.clear();
        match stream.read(&mut piece).await {
            Ok(0) => break,
            Ok(_) => {
                if out.write_vec(&mut piece).await.is_err() {
                    // The client is gone; dropping the stream tells Go.
                    return;
                }
            }
            Err(err) => {
                eprintln!("upstream: {method} {path}: answer cut short: {err}");
                return;
            }
        }
    }
    out.finish(stream.trailers());
}

/// The header names a Connection header lists, which are for this hop only.
fn connection_named(value: Option<&str>) -> Vec<String> {
    value
        .unwrap_or("")
        .split(',')
        .map(|n| n.trim().to_ascii_lowercase())
        .filter(|n| !n.is_empty())
        .collect()
}

fn is_hop_by_hop(name: &str, named: &[String]) -> bool {
    HOP_BY_HOP.iter().any(|h| name.eq_ignore_ascii_case(h))
        || name.eq_ignore_ascii_case("host")
        || name.starts_with(':')
        || named.iter().any(|n| name.eq_ignore_ascii_case(n))
}

/// The answer when the Go server cannot be reached: Connect's error shape,
/// as the Go server's own "not ready" answer has it, so the web app shows
/// the message. gRPC clients read a 502 as unavailable.
async fn bad_gateway(mut out: ResponseWriter) {
    let mut headers = HeaderList::new();
    let _ = headers.insert("content-type", "application/json");
    let _ = headers.insert("cache-control", "no-store");
    out.send_head(StatusCode::BAD_GATEWAY, headers);
    // Best effort: the client may be gone already.
    let _ = out
        .write(br#"{"code":"unavailable","message":"The server isn't answering. Try again in a moment."}"#)
        .await;
    out.finish(None);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hop_by_hop_headers() {
        let named = connection_named(Some("Keep-Alive, X-Private"));
        for name in [
            "connection",
            "Transfer-Encoding",
            "te",
            "upgrade",
            "host",
            "x-private",
            ":path",
        ] {
            assert!(is_hop_by_hop(name, &named), "{name}");
        }
        for name in [
            "content-type",
            "cookie",
            "authorization",
            "grpc-timeout",
            "x-request-id",
        ] {
            assert!(!is_hop_by_hop(name, &named), "{name}");
        }
    }
}
