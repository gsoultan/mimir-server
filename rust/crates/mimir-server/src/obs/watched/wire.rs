// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! For the tests: a service behind a socket, and callers that read its
//! answers when the test likes, over HTTP/1.1 and over HTTP/2.

#![allow(clippy::unwrap_used)]

use std::net::SocketAddr;
use std::time::Duration;

use kinetio_http::client::{ClientConn, ClientError, Http2Client, Http2Stream};
use kinetio_http::{serve_on, Config, HeaderList, Service};

/// Longer than anything here takes. Only a test that fails waits this long.
pub(crate) const LONG: Duration = Duration::from_secs(20);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Over {
    Http1,
    Http2,
}

pub(crate) const BOTH: [Over; 2] = [Over::Http1, Over::Http2];

enum Caller {
    Http1(Box<ClientConn>),
    Http2(Http2Stream),
}

/// An answer whose head is here and whose body is still to be read. Whoever
/// drops it hangs up.
pub(crate) struct Coming {
    pub(crate) status: u16,
    headers: Vec<(String, String)>,
    from: Caller,
}

/// Serves `service` on this core, until the test ends, and says where.
pub(crate) fn serve<S: Service + 'static>(service: S) -> SocketAddr {
    let listener = kinetio::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let at = listener.local_addr().unwrap();
    kinetio::spawn(async move { serve_on(listener, service, Config::default(), None).await });
    at
}

/// Asks for `path` and waits for the head of the answer.
pub(crate) async fn ask(
    at: SocketAddr,
    over: Over,
    (method, path): (&str, &str),
    headers: &[(&'static str, &str)],
) -> Coming {
    let mut got = Vec::new();
    match over {
        Over::Http1 => {
            let connecting = ClientConn::connect("127.0.0.1", at.port(), None, LONG);
            let mut conn = connecting.await.unwrap();
            let lines = headers.iter().map(|(n, v)| format!("{n}: {v}\r\n"));
            let lines: String = lines.collect();
            let request = format!("{method} {path} HTTP/1.1\r\nHost: a\r\n{lines}\r\n");
            let mut request = request.into_bytes();
            let head = conn.start(&mut request, method == "HEAD", |n, v| {
                got.push((n.to_owned(), v.to_owned()));
            });
            let status = head.await.unwrap().status.as_u16();
            Coming {
                status,
                headers: got,
                from: Caller::Http1(Box::new(conn)),
            }
        }
        Over::Http2 => {
            let client = Http2Client::connect(&format!("http://{at}"), None).await;
            let mut asked = HeaderList::new();
            for (name, value) in headers {
                asked.insert(*name, (*value).to_owned()).unwrap();
            }
            let stream = client.unwrap().request(method, path, &asked, true).await;
            let stream = stream.unwrap();
            let (status, head) = stream.response().await.unwrap();
            got.extend(head.iter().map(|(n, v)| (n.to_owned(), v.to_owned())));
            Coming {
                status: status.as_u16(),
                headers: got,
                from: Caller::Http2(stream),
            }
        }
    }
}

impl Coming {
    pub(crate) fn header(&self, name: &str) -> Option<&str> {
        let mut all = self.headers.iter();
        let found = all.find(|(n, _)| n.eq_ignore_ascii_case(name));
        found.map(|(_, v)| v.as_str())
    }

    /// The whole body, or how it broke off.
    pub(crate) async fn body(&mut self) -> Result<Vec<u8>, ClientError> {
        let mut all = Vec::new();
        loop {
            let read = match &mut self.from {
                Caller::Http1(conn) => conn.read_body(&mut all).await?,
                Caller::Http2(stream) => stream.read(&mut all).await?,
            };
            if read == 0 {
                return Ok(all);
            }
        }
    }
}
