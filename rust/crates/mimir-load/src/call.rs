// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Calls to the server, as the web app and the SDKs make them: Connect,
//! over HTTP/1.1 connections kept open.

use std::fmt;
use std::path::Path;
use std::time::Duration;

use kinetio_http::client::{Client, Http2Client};
use kinetio_http::protobuf::Message;

/// The longest any one call may take.
const LIMIT: Duration = Duration::from_secs(900);

/// The largest answer read.
const LARGEST: usize = 256 << 20;

/// Connections kept, one for each caller of a thread.
const KEPT: usize = 4096;

/// How much of a file is sent at a time.
const PIECE: usize = 256 << 10;

/// Why a call failed: Connect's code, or none when nothing answered.
#[derive(Clone, Debug, PartialEq)]
pub struct Failed {
    pub code: String,
    pub message: String,
}

impl fmt::Display for Failed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.code.is_empty() {
            return f.write_str(&self.message);
        }
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl From<Failed> for String {
    fn from(e: Failed) -> String {
        e.to_string()
    }
}

fn unreached(e: impl fmt::Display) -> Failed {
    Failed {
        code: String::new(),
        message: e.to_string(),
    }
}

/// The connections of one thread.
pub fn connections() -> Client {
    Client::builder()
        .timeout(LIMIT)
        .connect_timeout(Duration::from_secs(10))
        .max_idle_per_host(KEPT)
        .max_response_size(LARGEST)
        .build()
}

/// Who calls: signed in with a cookie, with an API key, or neither yet.
#[derive(Clone, Debug)]
pub struct Caller {
    server: String,
    proof: Option<(&'static str, String)>,
}

impl Caller {
    pub fn new(server: &str) -> Caller {
        Caller {
            server: server.to_owned(),
            proof: None,
        }
    }

    /// The same server, called with an API key.
    pub fn with_key(&self, key: &str) -> Caller {
        Caller {
            server: self.server.clone(),
            proof: Some(("authorization", format!("Bearer {key}"))),
        }
    }

    pub fn server(&self) -> &str {
        &self.server
    }

    /// What says who calls, as a header.
    pub fn proof(&self) -> Option<(&'static str, &str)> {
        self.proof.as_ref().map(|(n, v)| (*n, v.as_str()))
    }

    /// Calls a method, such as `ModelService/ListModels`.
    pub async fn call<Q: Message, A: Message>(
        &self,
        http: &Client,
        method: &str,
        q: &Q,
    ) -> Result<A, Failed> {
        self.send(http, method, q.encode_to_vec())
            .await
            .map(|r| r.0)
    }

    /// Calls a method with a question written already, and gives the
    /// cookies set as well.
    pub async fn send<A: Message>(
        &self,
        http: &Client,
        method: &str,
        q: Vec<u8>,
    ) -> Result<(A, Vec<String>), Failed> {
        let mut req = http
            .post(&format!("{}/mimir.v1.{method}", self.server))
            .header("content-type", "application/proto")
            .header("connect-protocol-version", "1")
            .body(q);
        if let Some((name, value)) = &self.proof {
            req = req.header(name, value);
        }
        let res = req.send().await.map_err(unreached)?;
        if res.status().as_u16() != 200 {
            return Err(refused(res.status().as_u16(), res.body()));
        }
        let a = A::decode(res.body()).map_err(unreached)?;
        let cookies = res
            .headers()
            .iter()
            .filter(|(n, _)| n.eq_ignore_ascii_case("set-cookie"))
            .filter_map(|(_, v)| v.split(';').next())
            .map(str::to_owned)
            .collect();
        Ok((a, cookies))
    }

    /// Calls a method that signs someone in, and calls as them from then
    /// on.
    pub async fn sign_in<Q: Message, A: Message>(
        &mut self,
        http: &Client,
        method: &str,
        q: &Q,
    ) -> Result<A, Failed> {
        let (a, cookies) = self.send(http, method, q.encode_to_vec()).await?;
        self.proof = Some(("cookie", cookies.join("; ")));
        Ok(a)
    }

    /// Sends the file at path to POST /api/uploads a piece at a time, and
    /// gives the id CreateModel takes for it.
    pub async fn upload(&self, path: &Path) -> Result<String, Failed> {
        let mut file = std::fs::File::open(path).map_err(unreached)?;
        let http = Http2Client::connect(&self.server, None)
            .await
            .map_err(unreached)?;
        let mut headers = kinetio_http::HeaderList::new();
        let proof = self.proof.as_ref().map(|(n, v)| (*n, v.as_str()));
        let kind = ("content-type", "application/octet-stream");
        for (name, value) in proof.into_iter().chain([kind]) {
            let _ = headers.insert(name.to_owned(), value.to_owned());
        }
        let sent = http
            .request("POST", "/api/uploads", &headers, false)
            .await
            .map_err(unreached)?;
        let mut piece = vec![0; PIECE];
        loop {
            let n = std::io::Read::read(&mut file, &mut piece).map_err(unreached)?;
            if n == 0 {
                break;
            }
            let part = piece.get(..n).unwrap_or_default();
            sent.write(part).await.map_err(unreached)?;
        }
        sent.finish();
        let (status, _) = sent.response().await.map_err(unreached)?;
        let mut body = Vec::new();
        while sent.read(&mut body).await.map_err(unreached)? > 0 {}
        let said = serde_json::from_slice::<serde_json::Value>(&body).unwrap_or_default();
        match said.get("upload").and_then(serde_json::Value::as_str) {
            Some(id) if status.as_u16() == 200 => Ok(id.to_owned()),
            _ => Err(refused(status.as_u16(), &body)),
        }
    }
}

/// What an answer other than 200 says went wrong.
fn refused(status: u16, body: &[u8]) -> Failed {
    let said = serde_json::from_slice::<serde_json::Value>(body).unwrap_or_default();
    let text = |name| said.get(name).and_then(serde_json::Value::as_str);
    Failed {
        code: text("code").unwrap_or_default().to_owned(),
        message: text("message").map_or_else(|| format!("HTTP {status}"), str::to_owned),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_a_server_refuses_says_why() {
        let e = refused(404, br#"{"code":"not_found","message":"no model m1"}"#);
        assert_eq!(e.to_string(), "not_found: no model m1");
        assert_eq!(refused(502, b"<html>").to_string(), "HTTP 502");
        let c = Caller::new("http://a").with_key("k");
        assert_eq!(c.proof(), Some(("authorization", "Bearer k")));
    }
}
