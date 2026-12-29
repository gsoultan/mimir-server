// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The worker's end of the gRPC stream. kinetio-http's own `ClientCall`
//! either sends or receives, and a link does both at once for hours, so
//! this frames the messages itself over an HTTP/2 stream.

use std::time::Duration;

use kinetio_http::client::{ClientError, Http2Client, Http2Stream};
use kinetio_http::grpc::{Code, Status};
use kinetio_http::protobuf::Message;
use kinetio_http::tls::ClientConfig;
use kinetio_http::HeaderList;
use mimir_api::mimir::v1 as pb;

/// The call that is a link.
const LINK: &str = "/mimir.v1.WorkerService/Link";

/// The most one message may hold: a weights file or a table.
const MAX_MESSAGE: usize = 1 << 30;

/// How much is written before the network gets a say.
const PIECE: usize = 64 << 10;

/// What a buffer keeps of itself between messages.
const KEEP: usize = 1 << 20;

const CONNECT: Duration = Duration::from_secs(15);

/// What came down the link: messages one after another, in pieces.
#[derive(Default)]
pub(super) struct Inbox {
    buffer: Vec<u8>,
    headed: bool,
}

/// A link's stream. Sending and receiving take `&self`, so that the two
/// can wait side by side.
pub(super) struct Stream {
    http: Http2Stream,
    /// Kept with the stream: the connection ends with it.
    _client: Http2Client,
}

fn lost(error: ClientError) -> Status {
    Status::unavailable(error.to_string())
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
        Ok(Stream {
            http,
            _client: client,
        })
    }

    /// Sends a message, waiting while the server is behind.
    pub async fn send(&self, message: &pb::LinkRequest) -> Result<(), Status> {
        let mut frame = vec![0; 5];
        message.encode(&mut frame);
        let length = u32::try_from(frame.len() - 5)
            .ok()
            .filter(|n| *n as usize <= MAX_MESSAGE)
            .ok_or_else(|| Status::resource_exhausted("the message is over 1 GiB"))?;
        if let Some(head) = frame.get_mut(1..5) {
            head.copy_from_slice(&length.to_be_bytes());
        }
        for piece in frame.chunks(PIECE) {
            self.http.write(piece).await.map_err(lost)?;
        }
        Ok(())
    }

    /// The next message, or how the server ended the link. What arrived of
    /// a message stays in `inbox` when this is dropped before its end.
    pub async fn next(&self, inbox: &mut Inbox) -> Result<pb::LinkResponse, Status> {
        if !inbox.headed {
            let (status, headers) = self.http.response().await.map_err(lost)?;
            inbox.headed = true;
            // A call refused at once has its status in the head.
            if let Some(end) = Status::from_headers(&headers) {
                return Err(end);
            }
            if status.as_u16() != 200 {
                let code = match status.as_u16() {
                    401 => Code::Unauthenticated,
                    403 => Code::PermissionDenied,
                    _ => Code::Unavailable,
                };
                return Err(Status::new(
                    code,
                    format!("the server answered HTTP {}", status.as_u16()),
                ));
            }
        }
        loop {
            if let Some(message) = take(&mut inbox.buffer)? {
                return Ok(message);
            }
            if self.http.read(&mut inbox.buffer).await.map_err(lost)? == 0 {
                let end = self.http.trailers();
                return Err(end
                    .and_then(|t| Status::from_headers(&t))
                    .filter(|s| s.code() != Code::Ok)
                    .unwrap_or_else(|| Status::unavailable("worker: the server closed the link")));
            }
        }
    }

    /// Says that nothing more comes.
    pub fn finish(&self) {
        self.http.finish();
    }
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
    fn messages_are_taken_whole() {
        let message = pb::LinkResponse {
            body: Some(pb::link_response::Body::Cancel(pb::CancelTask {
                task_id: "1-2".to_owned(),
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
