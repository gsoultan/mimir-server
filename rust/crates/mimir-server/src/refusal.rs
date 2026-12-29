// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Answers given before or in place of a handler's: to an upload there is
//! no room for, to a request that never arrives whole, or when a handler
//! broke. connect-go's `ErrorWriter`: the caller gets it in the shape it
//! speaks, Connect's, gRPC's or gRPC-Web's, and as text otherwise.

use kinetio_http::stream::ResponseWriter;
use kinetio_http::{Request, Response, StatusCode};

/// What a caller speaks, going by its request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Speaks {
    Connect,
    /// Connect for a call answered with a stream, and the type of that.
    ConnectStream(&'static str),
    Grpc,
    GrpcWeb,
    Http,
}

impl Speaks {
    pub fn of(req: &Request<'_>) -> Speaks {
        let kind = req.header("content-type").unwrap_or_default();
        let kind = kind.split(';').next().unwrap_or_default().trim();
        if kind.starts_with("application/grpc-web") {
            return Speaks::GrpcWeb;
        }
        if kind.starts_with("application/grpc") {
            return Speaks::Grpc;
        }
        for stream in ["application/connect+proto", "application/connect+json"] {
            if kind == stream {
                return Speaks::ConnectStream(stream);
            }
        }
        let connect = matches!(kind, "application/json" | "application/proto")
            || req.header("connect-protocol-version").is_some();
        if connect {
            Speaks::Connect
        } else {
            Speaks::Http
        }
    }
}

/// A refusal, in every shape. The words are plain ASCII without quotes, so
/// they go into a header and JSON as they are.
#[derive(Clone, Copy, Debug)]
pub struct Refusal {
    /// The code as Connect names it.
    pub code: &'static str,
    /// The same as gRPC numbers it.
    pub grpc: &'static str,
    pub status: StatusCode,
    pub words: &'static str,
    /// How many seconds to wait before trying again.
    pub retry: Option<&'static str>,
}

/// What a caller reads whose request broke its handler.
pub const BROKE: Refusal = Refusal {
    code: "internal",
    grpc: "13",
    status: StatusCode::INTERNAL_SERVER_ERROR,
    words: "Something went wrong on the server. It's been logged; try again.",
    retry: None,
};

impl Refusal {
    pub fn answer(&self, to: Speaks) -> Response {
        let answer = match to {
            // Trailers only: the status is in the head.
            Speaks::Grpc => self.in_head("application/grpc"),
            Speaks::GrpcWeb => self.in_head("application/grpc-web+proto"),
            Speaks::Connect => Response::new(self.status)
                .header("content-type", "application/json")
                .body(self.in_json()),
            Speaks::ConnectStream(kind) => Response::new(StatusCode::OK)
                .header("content-type", kind)
                .body(self.at_the_end()),
            Speaks::Http => Response::text(format!("{}\n", self.words)).status(self.status),
        };
        match self.retry {
            Some(seconds) => answer.header("retry-after", seconds),
            None => answer,
        }
    }

    fn in_json(&self) -> String {
        format!(r#"{{"code":"{}","message":"{}"}}"#, self.code, self.words)
    }

    /// A stream that ends before it has begun. Connect says why in the
    /// message that ends one: a byte that marks it as the last and its
    /// length come first.
    fn at_the_end(&self) -> Vec<u8> {
        let end = format!(r#"{{"error":{}}}"#, self.in_json());
        let len = u32::try_from(end.len()).unwrap_or(u32::MAX);
        let mut message = vec![2];
        message.extend_from_slice(&len.to_be_bytes());
        message.extend_from_slice(end.as_bytes());
        message
    }

    fn in_head(&self, kind: &'static str) -> Response {
        Response::new(StatusCode::OK)
            .header("content-type", kind)
            .header("grpc-status", self.grpc)
            .header("grpc-message", self.words)
    }
}

/// Sends a whole answer.
pub async fn send(answer: Response, mut response: ResponseWriter) {
    let (status, headers, body) = answer.into_parts();
    if body.as_bytes().is_empty() {
        return response.respond(status, headers);
    }
    response.send_head(status, headers);
    let _ = response.write(body.as_bytes()).await;
    response.finish(None);
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn each_caller_reads_its_own_shape() {
        let refusal = Refusal {
            retry: Some("30"),
            ..BROKE
        };
        let head = |r: &Response, name: &str| r.headers().get(name).map(str::to_owned);
        let connect = refusal.answer(Speaks::Connect);
        assert_eq!(connect.status_code().as_u16(), 500);
        assert_eq!(
            connect.body_ref().as_bytes(),
            br#"{"code":"internal","message":"Something went wrong on the server. It's been logged; try again."}"#
        );
        assert_eq!(head(&connect, "retry-after").as_deref(), Some("30"));
        for (to, kind) in [
            (Speaks::Grpc, "application/grpc"),
            (Speaks::GrpcWeb, "application/grpc-web+proto"),
        ] {
            let grpc = refusal.answer(to);
            assert_eq!(grpc.status_code().as_u16(), 200);
            assert_eq!(head(&grpc, "content-type").as_deref(), Some(kind));
            assert_eq!(head(&grpc, "grpc-status").as_deref(), Some("13"));
            assert_eq!(head(&grpc, "grpc-message").as_deref(), Some(BROKE.words));
        }
        let text = BROKE.answer(Speaks::Http);
        assert_eq!(text.status_code().as_u16(), 500);
        assert!(text.body_ref().as_bytes().ends_with(b"try again.\n"));
        assert_eq!(head(&text, "retry-after"), None);
    }

    #[test]
    fn a_stream_ends_with_the_reason() {
        let kind = "application/connect+proto";
        let stream = BROKE.answer(Speaks::ConnectStream(kind));
        // The stream itself went well: Connect's clients look no further
        // at one with another status.
        assert_eq!(stream.status_code().as_u16(), 200);
        assert_eq!(stream.headers().get("content-type"), Some(kind));
        let body = stream.body_ref().as_bytes();
        let (head, end) = body.split_at(5);
        let len = u32::try_from(end.len()).unwrap().to_be_bytes();
        assert_eq!(head, [2, len[0], len[1], len[2], len[3]]);
        assert_eq!(
            std::str::from_utf8(end).unwrap(),
            r#"{"error":{"code":"internal","message":"Something went wrong on the server. It's been logged; try again."}}"#
        );
    }
}
