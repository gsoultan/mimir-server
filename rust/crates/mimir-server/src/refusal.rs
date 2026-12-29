// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Answers given before or in place of a handler's: to an upload there is
//! no room for, or when a handler broke. connect-go's `ErrorWriter`: the
//! caller gets it in the shape it speaks, Connect's, gRPC's or gRPC-Web's,
//! and as text otherwise.

use kinetio_http::stream::ResponseWriter;
use kinetio_http::{Request, Response, StatusCode};

/// What a caller speaks, going by its request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Speaks {
    Connect,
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

/// What a caller reads whose request broke its handler: internal/safe.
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
            Speaks::Connect => {
                let body = format!(r#"{{"code":"{}","message":"{}"}}"#, self.code, self.words);
                Response::new(self.status)
                    .header("content-type", "application/json")
                    .body(body)
            }
            Speaks::Http => Response::text(format!("{}\n", self.words)).status(self.status),
        };
        match self.retry {
            Some(seconds) => answer.header("retry-after", seconds),
            None => answer,
        }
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
}
