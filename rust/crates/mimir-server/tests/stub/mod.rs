// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! A small web server on threads, standing in for what the server calls
//! outside itself: it hands each request to a function and sends back what
//! that gives.

#![allow(dead_code, clippy::unwrap_used)]

pub mod s3;

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::Arc;

/// A request as it came in.
#[derive(Clone, Debug, Default)]
pub struct Got {
    pub method: String,
    /// The path and query.
    pub path: String,
    /// By name in lower case.
    pub headers: HashMap<String, String>,
    pub body: Vec<u8>,
}

/// What to answer.
#[derive(Clone, Debug)]
pub struct Say {
    pub status: &'static str,
    pub headers: Vec<(&'static str, String)>,
    pub body: Vec<u8>,
}

impl Say {
    pub fn ok(body: impl Into<Vec<u8>>) -> Say {
        Say::status("200 OK", body)
    }

    pub fn status(status: &'static str, body: impl Into<Vec<u8>>) -> Say {
        Say {
            status,
            headers: Vec::new(),
            body: body.into(),
        }
    }

    pub fn header(mut self, name: &'static str, value: impl Into<String>) -> Say {
        self.headers.push((name, value.into()));
        self
    }
}

/// Serves until the test ends, each connection on a thread of its own.
pub fn serve(answer: impl Fn(Got) -> Say + Send + Sync + 'static) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let answer = Arc::new(answer);
    std::thread::spawn(move || {
        for conn in listener.incoming().flatten() {
            let answer = answer.clone();
            std::thread::spawn(move || while exchange(&conn, &*answer).is_some() {});
        }
    });
    addr
}

fn exchange(conn: &TcpStream, answer: &dyn Fn(Got) -> Say) -> Option<()> {
    let mut from = BufReader::new(conn);
    let mut line = String::new();
    from.read_line(&mut line).ok().filter(|n| *n > 0)?;
    let mut words = line.split_whitespace();
    let mut got = Got {
        method: words.next()?.to_owned(),
        path: words.next()?.to_owned(),
        ..Got::default()
    };
    loop {
        let mut line = String::new();
        from.read_line(&mut line).ok()?;
        let line = line.trim_end();
        if line.is_empty() {
            break;
        }
        let (name, value) = line.split_once(':')?;
        got.headers
            .insert(name.to_ascii_lowercase(), value.trim().to_owned());
    }
    let length = got
        .headers
        .get("content-length")
        .and_then(|n| n.parse().ok())
        .unwrap_or(0);
    got.body = vec![0; length];
    from.read_exact(&mut got.body).ok()?;
    let said = answer(got);
    let mut out = format!(
        "HTTP/1.1 {}\r\ncontent-length: {}\r\n",
        said.status,
        said.body.len()
    );
    for (name, value) in &said.headers {
        out.push_str(&format!("{name}: {value}\r\n"));
    }
    out.push_str("\r\n");
    let mut to = conn;
    to.write_all(out.as_bytes()).ok()?;
    to.write_all(&said.body).ok()?;
    Some(())
}
