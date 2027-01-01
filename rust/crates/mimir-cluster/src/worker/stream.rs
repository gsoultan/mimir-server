// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The worker's end of the gRPC stream. kinetio-http's own `ClientCall`
//! either sends or receives, and a link does both at once for hours, so
//! this frames the messages itself over an HTTP/2 stream.

use std::pin::pin;
use std::time::Duration;

use kinetio::future::{select, Either};
use kinetio::time::sleep;

use kinetio_http::client::{
    ClientError, Http2Client, Http2Stream, WebSocketClient, WsConnectError, WsMessage,
};
use kinetio_http::grpc::{Code, Status};
use kinetio_http::protobuf::Message;
use kinetio_http::tls::ClientConfig;
use kinetio_http::HeaderList;
use mimir_api::mimir::v1 as pb;
use pb::link_request::Body as Say;

use crate::socket::{status_of_close, PATH as LINK, PROTOCOL};

/// How a 505 from the server starts: the link went over a proxy that
/// speaks HTTP/1.1 to the console.
const NO_HTTP2: &str = "the server answered HTTP 505";

/// The most one message from the server may hold: a weights file or a table.
const MAX_MESSAGE: usize = 1 << 30;

/// The most one message to the server may hold: what a console reads of its
/// workers. It would end the link over a larger one.
pub const MAX_REPLY_BYTES: usize = 256 << 20;

/// How much is written before the network gets a say.
const PIECE: usize = 64 << 10;

/// What a buffer keeps of itself between messages.
const KEEP: usize = 1 << 20;

const CONNECT: Duration = Duration::from_secs(15);

/// How often a message still coming over a WebSocket is noticed.
const NOTICE_EVERY: Duration = Duration::from_secs(1);

/// What came down the link: messages one after another, in pieces.
#[derive(Default)]
pub(super) struct Inbox {
    buffer: Vec<u8>,
    headed: bool,
}

/// A link's stream. Sending and receiving take `&self`, so that the two
/// can wait side by side.
pub(super) enum Stream {
    /// A gRPC call over HTTP/2.
    Grpc {
        http: Http2Stream,
        /// Kept with the stream: the connection ends with it.
        _client: Http2Client,
    },
    /// A WebSocket, for a way to the console that doesn't pass HTTP/2.
    Socket(WebSocketClient),
}

/// Whether the server turned the link down because it came over HTTP/1.1,
/// so that a WebSocket is worth a try.
pub(super) fn wants_socket(status: &Status) -> bool {
    status.message().starts_with(NO_HTTP2)
}

fn lost(error: ClientError) -> Status {
    Status::unavailable(error.to_string())
}

/// Why a message wasn't sent.
pub(super) enum Unsent {
    /// It is over [`MAX_REPLY_BYTES`].
    TooLarge,
    /// The link ended.
    Lost(Status),
}

impl From<Unsent> for Status {
    fn from(why: Unsent) -> Status {
        match why {
            Unsent::TooLarge => Status::resource_exhausted("the message is over 256 MiB"),
            Unsent::Lost(status) => status,
        }
    }
}

/// How large a message is at least, by the parts of it that can be large.
fn at_least(message: &pb::LinkRequest) -> usize {
    match &message.body {
        Some(Say::TrainResult(r)) => r.weights.len(),
        Some(Say::GroupShare(r)) => r.values.len().saturating_mul(size_of::<f32>()),
        Some(Say::ReadReply(r)) => r.result.len(),
        _ => 0,
    }
}

impl Stream {
    /// Connects to `server` and starts the call.
    pub async fn open(
        server: &str,
        tls: Option<ClientConfig>,
        secret: &str,
    ) -> Result<Stream, Status> {
        let client = Http2Client::connect_with(server, tls, CONNECT)
            .await
            .map_err(lost)?;
        let mut headers = HeaderList::new();
        let bearer = format!("Bearer {secret}");
        for (name, value) in [
            ("content-type", "application/grpc+proto"),
            ("te", "trailers"),
            ("authorization", bearer.as_str()),
        ] {
            headers
                .insert(name, value.to_owned())
                .map_err(|_| Status::unauthenticated("the token can't be sent"))?;
        }
        let http = client
            .request("POST", LINK, &headers, false)
            .await
            .map_err(lost)?;
        Ok(Stream::Grpc {
            http,
            _client: client,
        })
    }

    /// Connects to `server` with a WebSocket.
    pub async fn open_socket(
        server: &str,
        tls: Option<ClientConfig>,
        secret: &str,
    ) -> Result<Stream, Status> {
        let mut headers = HeaderList::new();
        let bearer = format!("Bearer {secret}");
        for (name, value) in [
            ("sec-websocket-protocol", PROTOCOL),
            ("authorization", bearer.as_str()),
        ] {
            headers
                .insert(name, value.to_owned())
                .map_err(|_| Status::unauthenticated("the token can't be sent"))?;
        }
        let url = format!("{server}{LINK}");
        let socket = WebSocketClient::connect(&url, tls, &headers, CONNECT)
            .await
            .map_err(|why| match why {
                WsConnectError::Refused(status, headers, _) => Status::from_headers(&headers)
                    .filter(|s| s.code() != Code::Ok)
                    .unwrap_or_else(|| refused(status.as_u16())),
                other => Status::unavailable(other.to_string()),
            })?;
        socket.set_max_message(MAX_MESSAGE);
        Ok(Stream::Socket(socket))
    }

    /// Sends a message, waiting while the server is behind. One larger than
    /// the server reads isn't sent, nor copied to find that out: a model far
    /// too large may take most of the memory there is.
    pub async fn send(&self, message: &pb::LinkRequest) -> Result<(), Unsent> {
        if at_least(message) > MAX_REPLY_BYTES {
            return Err(Unsent::TooLarge);
        }
        let http = match self {
            Stream::Grpc { http, .. } => http,
            Stream::Socket(socket) => {
                let mut data = Vec::new();
                message.encode(&mut data);
                if data.len() > MAX_REPLY_BYTES {
                    return Err(Unsent::TooLarge);
                }
                let sent = socket.send_binary(&data).await;
                return sent.map_err(|e| Unsent::Lost(Status::unavailable(e.to_string())));
            }
        };
        let mut frame = vec![0; 5];
        message.encode(&mut frame);
        let length = u32::try_from(frame.len() - 5)
            .ok()
            .filter(|n| *n as usize <= MAX_REPLY_BYTES)
            .ok_or(Unsent::TooLarge)?;
        if let Some(head) = frame.get_mut(1..5) {
            head.copy_from_slice(&length.to_be_bytes());
        }
        for piece in frame.chunks(PIECE) {
            let written = http.write(piece).await;
            written.map_err(|e| Unsent::Lost(lost(e)))?;
        }
        Ok(())
    }

    /// The next message, or how the server ended the link. What arrived of
    /// a message stays in `inbox` when this is dropped before its end, and
    /// `arrived` is called for each piece of it.
    pub async fn next(
        &self,
        inbox: &mut Inbox,
        arrived: impl Fn(),
    ) -> Result<pb::LinkResponse, Status> {
        let http = match self {
            Stream::Grpc { http, .. } => http,
            Stream::Socket(socket) => return next_message(socket, arrived).await,
        };
        if !inbox.headed {
            let (status, headers) = http.response().await.map_err(lost)?;
            inbox.headed = true;
            // A call refused at once has its status in the head.
            if let Some(end) = Status::from_headers(&headers) {
                return Err(end);
            }
            if status.as_u16() != 200 {
                return Err(refused(status.as_u16()));
            }
        }
        loop {
            if let Some(message) = take(&mut inbox.buffer)? {
                return Ok(message);
            }
            if http.read(&mut inbox.buffer).await.map_err(lost)? == 0 {
                let end = http.trailers();
                return Err(end
                    .and_then(|t| Status::from_headers(&t))
                    .filter(|s| s.code() != Code::Ok)
                    .unwrap_or_else(|| Status::unavailable("worker: the server closed the link")));
            }
            arrived();
        }
    }

    /// Says that nothing more comes.
    pub fn finish(&self) {
        // A WebSocket ends when it is dropped.
        if let Stream::Grpc { http, .. } = self {
            http.finish();
        }
    }
}

/// The next message over a WebSocket. What came of a message is noticed
/// about once a second while it comes, as [`Stream::next`] notices each
/// piece over HTTP/2.
async fn next_message(
    socket: &WebSocketClient,
    arrived: impl Fn(),
) -> Result<pb::LinkResponse, Status> {
    let mut heard = socket.last_heard();
    let mut receiving = pin!(socket.recv());
    let got = loop {
        match select(receiving.as_mut(), sleep(NOTICE_EVERY)).await {
            Either::Left(got) => break got,
            Either::Right(()) => {
                let now = socket.last_heard();
                if now != heard {
                    heard = now;
                    arrived();
                }
            }
        }
    };
    match got {
        Ok(Some(WsMessage::Binary(data))) => {
            arrived();
            pb::LinkResponse::decode(&data)
                .map_err(|e| Status::internal(format!("the server sent a damaged message: {e}")))
        }
        Ok(Some(WsMessage::Text(_))) => Err(Status::internal("the server sent text on the link")),
        Ok(None) => Err(status_of_close(socket.close_reason())),
        Err(e) => Err(Status::unavailable(e.to_string())),
    }
}

/// Why the server turned the link down, from the HTTP status it answered.
fn refused(status: u16) -> Status {
    let code = match status {
        401 => Code::Unauthenticated,
        403 => Code::PermissionDenied,
        _ => Code::Unavailable,
    };
    if status == 505 {
        // The console got the link over HTTP/1.1: a proxy in front of it
        // (Cloudflare, nginx's proxy_pass) didn't pass HTTP/2 on.
        return Status::new(
            code,
            "the server answered HTTP 505: a proxy in front of the console passes the link \
             on over HTTP/1.1, not HTTP/2 (see docs/deploy.md)",
        );
    }
    Status::new(code, format!("the server answered HTTP {status}"))
}

/// Takes the first message out of `buffer`, once it is all there.
fn take(buffer: &mut Vec<u8>) -> Result<Option<pb::LinkResponse>, Status> {
    let Some((head, rest)) = buffer.split_at_checked(5) else {
        return Ok(None);
    };
    let [flags, length @ ..] = head else {
        return Ok(None);
    };
    if *flags != 0 {
        return Err(Status::internal(
            "the server sent a compressed message nobody asked for",
        ));
    }
    let length = length
        .iter()
        .fold(0usize, |n, b| (n << 8) | usize::from(*b));
    if length > MAX_MESSAGE {
        return Err(Status::resource_exhausted(
            "the server sent a message over 1 GiB",
        ));
    }
    let Some(body) = rest.get(..length) else {
        return Ok(None);
    };
    let message = pb::LinkResponse::decode(body)
        .map_err(|e| Status::internal(format!("the server sent a damaged message: {e}")))?;
    buffer.drain(..5 + length);
    if buffer.capacity() > KEEP && buffer.len() < KEEP {
        buffer.shrink_to(KEEP); // a model came through
    }
    Ok(Some(message))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn a_proxy_without_http2_is_named() {
        let why = refused(505);
        assert_eq!(why.code(), Code::Unavailable);
        assert!(wants_socket(&why), "{}", why.message());
        assert!(!wants_socket(&refused(502)));
        assert_eq!(refused(401).code(), Code::Unauthenticated);
        assert_eq!(refused(502).message(), "the server answered HTTP 502");
    }

    #[test]
    fn messages_are_taken_whole() {
        let message = pb::LinkResponse {
            body: Some(pb::link_response::Body::Cancel(pb::CancelTask {
                task_id: "1-2".to_owned(),
                ..pb::CancelTask::default()
            })),
        };
        let mut wire = vec![0, 0, 0, 0, 7];
        message.encode(&mut wire);
        assert_eq!(wire.len(), 12);
        let mut buffer = Vec::new();
        for byte in wire.iter().take(11) {
            buffer.push(*byte);
            assert_eq!(take(&mut buffer).unwrap(), None);
        }
        buffer.extend(wire.iter().skip(11).chain(&wire));
        assert_eq!(take(&mut buffer).unwrap(), Some(message.clone()));
        assert_eq!(take(&mut buffer).unwrap(), Some(message));
        assert!(buffer.is_empty());
        assert!(take(&mut vec![1, 0, 0, 0, 0]).is_err());
        assert!(take(&mut vec![0, 255, 255, 255, 255]).is_err());
        assert!(take(&mut vec![0, 0, 0, 0, 1, 0xff]).is_err());
    }
}
