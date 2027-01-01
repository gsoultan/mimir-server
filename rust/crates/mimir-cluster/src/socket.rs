// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! A link over a WebSocket, for when the way to the console doesn't pass
//! HTTP/2: a proxy such as Cloudflare's speaks HTTP/1.1 to the console,
//! and the console answers the gRPC stream 505. A WebSocket passes.
//!
//! The link is the same conversation either way. Each binary message is
//! one protobuf message, without gRPC's five-byte prefix, and the server
//! closes the socket with 4000 plus the gRPC code it ended the link with,
//! and the status's message as the reason.

use std::rc::Rc;
use std::time::{Duration, Instant};

use kinetio::time::timeout;
use kinetio_http::grpc::{Code, Status};
use kinetio_http::protobuf::Message as _;
use kinetio_http::ws::{Message, SharedWebSocket};
use mimir_api::mimir::v1 as pb;

use crate::link::{Incoming, Outgoing};
use crate::parcel::Parcel;

/// Where a worker asks for the link, as a WebSocket or over gRPC.
pub const PATH: &str = "/mimir.v1.WorkerService/Link";

/// The WebSocket subprotocol of the link.
pub const PROTOCOL: &str = "mimir-link.v1";

/// Close codes from this up carry a gRPC code.
const STATUS_CLOSE: u16 = 4000;

/// The longest a close frame's reason may be.
const MAX_REASON: usize = 123;

/// The close code and reason that say how a link ended.
#[must_use]
pub fn close_for(ended: &Result<(), Status>) -> (u16, String) {
    match ended {
        Ok(()) => (1000, String::new()),
        Err(status) => {
            let mut reason = status.message().to_owned();
            let mut end = reason.len().min(MAX_REASON);
            while !reason.is_char_boundary(end) {
                end -= 1;
            }
            reason.truncate(end);
            (STATUS_CLOSE + status.code() as u16, reason)
        }
    }
}

/// The status a close frame says the link ended with.
#[must_use]
pub fn status_of_close(said: Option<(Option<u16>, String)>) -> Status {
    let gone = || Status::unavailable("worker: the server closed the link");
    let Some((Some(code), reason)) = said else {
        return gone();
    };
    let grpc = code
        .checked_sub(STATUS_CLOSE)
        .and_then(|c| u8::try_from(c).ok())
        .and_then(Code::from_u8);
    match grpc {
        Some(Code::Ok) | None => gone(),
        Some(code) => Status::new(code, reason),
    }
}

/// The server's end of a link's messages from a worker.
pub struct SocketIn {
    socket: Rc<SharedWebSocket>,
    silence: Option<Duration>,
}

impl SocketIn {
    #[must_use]
    pub fn new(socket: Rc<SharedWebSocket>) -> SocketIn {
        SocketIn {
            socket,
            silence: None,
        }
    }
}

impl Incoming for SocketIn {
    async fn next(&mut self) -> Result<Option<pb::LinkRequest>, Status> {
        let got = loop {
            let Some(limit) = self.silence else {
                break self.socket.recv().await;
            };
            let quiet_until = self.socket.last_heard() + limit;
            let wait = quiet_until.saturating_duration_since(Instant::now());
            // A receive cut short loses nothing, so it can be waited for
            // again when part of a large message came meanwhile.
            match timeout(wait, self.socket.recv()).await {
                Ok(got) => break got,
                Err(_) if self.socket.last_heard().elapsed() >= limit => {
                    return Err(Status::deadline_exceeded("Nothing came from the worker."));
                }
                Err(_) => {}
            }
        };
        match got {
            Ok(Some(Message::Binary(data))) => pb::LinkRequest::decode(&data)
                .map(Some)
                .map_err(|e| Status::invalid_argument(format!("A damaged message came: {e}"))),
            Ok(Some(Message::Text(_))) => {
                Err(Status::invalid_argument("A link's messages are binary."))
            }
            Ok(None) => Ok(None),
            Err(e) => Err(Status::cancelled(format!("The worker hung up: {e}"))),
        }
    }

    fn limit_silence(&mut self, limit: Duration) {
        self.silence = Some(limit);
    }
}

/// The server's end of a link's messages to a worker.
pub struct SocketOut {
    socket: Rc<SharedWebSocket>,
}

impl SocketOut {
    #[must_use]
    pub fn new(socket: Rc<SharedWebSocket>) -> SocketOut {
        SocketOut { socket }
    }
}

impl Outgoing for SocketOut {
    async fn send(&mut self, parcel: Parcel) -> Result<(), Status> {
        // A packed parcel keeps gRPC's five bytes in front, which a
        // WebSocket's message leaves out: written to an empty buffer it
        // leaves them out too.
        let mut data = Vec::new();
        parcel.encode(&mut data);
        parcel.let_go();
        let sent = self.socket.send_binary(&data).await;
        sent.map_err(|e| Status::cancelled(format!("The worker hung up: {e}")))
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn a_status_survives_the_close() {
        let ended = Err(Status::unauthenticated("This worker was deleted."));
        let (code, reason) = close_for(&ended);
        assert_eq!(code, 4016);
        let back = status_of_close(Some((Some(code), reason)));
        assert_eq!(back.code(), Code::Unauthenticated);
        assert_eq!(back.message(), "This worker was deleted.");

        assert_eq!(close_for(&Ok(())).0, 1000);
        let long = Err(Status::internal("é".repeat(100)));
        let (_, reason) = close_for(&long);
        assert!(reason.len() <= MAX_REASON && reason.chars().all(|c| c == 'é'));

        for said in [
            None,
            Some((None, String::new())),
            Some((Some(1000), String::new())),
            Some((Some(4000), String::new())),
        ] {
            assert_eq!(status_of_close(said).code(), Code::Unavailable);
        }
    }
}
