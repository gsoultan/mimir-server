// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! A console set up and running, and HTTP to it as it goes over the wire.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::Arc;
use std::time::Duration;

use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, ServerName};

use super::{wait_until_up, Folder, Fresh, Program};

/// One answer as it came over the wire.
pub struct Answer {
    pub status: u16,
    pub head: String,
    pub body: Vec<u8>,
}

impl Answer {
    pub fn header(&self, name: &str) -> &str {
        self.head
            .lines()
            .filter_map(|l| l.split_once(':'))
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map_or("", |(_, v)| v.trim())
    }

    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
}

/// A chunked body put together.
fn unchunked(mut body: &[u8]) -> Vec<u8> {
    let mut whole = Vec::new();
    while let Some(line) = body.windows(2).position(|w| w == b"\r\n") {
        let size = std::str::from_utf8(&body[..line]).unwrap();
        let size = usize::from_str_radix(size, 16).unwrap();
        if size == 0 {
            break;
        }
        whole.extend_from_slice(&body[line + 2..line + 2 + size]);
        body = &body[line + 2 + size + 2..];
    }
    whole
}

/// How a test reaches the console: over TLS when it has the certificate.
pub struct Client {
    pub port: u16,
    tls: Option<Arc<rustls::ClientConfig>>,
}

impl Client {
    pub fn secure(port: u16, cert: &str) -> Client {
        let mut roots = rustls::RootCertStore::empty();
        roots
            .add(CertificateDer::from_pem_file(cert).unwrap())
            .unwrap();
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let config = rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_root_certificates(roots)
            .with_no_client_auth();
        Client {
            port,
            tls: Some(Arc::new(config)),
        }
    }

    pub fn plain(port: u16) -> Client {
        Client { port, tls: None }
    }

    /// Sends one request on a connection of its own.
    pub fn send(&self, method: &str, path: &str, headers: &str, body: &str) -> Answer {
        let request = format!(
            "{method} {path} HTTP/1.1\r\nhost: localhost:{}\r\nconnection: close\r\ncontent-length: {}\r\n{headers}\r\n{body}",
            self.port,
            body.len()
        );
        let mut tcp = TcpStream::connect(("127.0.0.1", self.port)).unwrap();
        tcp.set_read_timeout(Some(Duration::from_secs(30))).unwrap();
        let mut got = Vec::new();
        match &self.tls {
            Some(config) => {
                let name = ServerName::try_from("localhost").unwrap();
                let conn = rustls::ClientConnection::new(config.clone(), name).unwrap();
                let mut stream = rustls::StreamOwned::new(conn, tcp);
                stream.write_all(request.as_bytes()).unwrap();
                // A server that closes without a goodbye is fine here.
                let _ = stream.read_to_end(&mut got);
            }
            None => {
                tcp.write_all(request.as_bytes()).unwrap();
                let _ = tcp.read_to_end(&mut got);
            }
        }
        let end = got
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .unwrap_or(got.len());
        let head = String::from_utf8_lossy(&got[..end]).into_owned();
        let status = head
            .split(' ')
            .nth(1)
            .and_then(|s| s.parse().ok())
            .unwrap_or(0);
        let body = got.get(end + 4..).unwrap_or_default().to_vec();
        let mut answer = Answer { status, head, body };
        if answer.header("transfer-encoding") == "chunked" {
            answer.body = unchunked(&answer.body);
        }
        answer
    }

    pub fn get(&self, path: &str, headers: &str) -> Answer {
        self.send("GET", path, headers, "")
    }

    pub fn call(&self, method: &str, body: &str) -> Answer {
        let path = format!("/mimir.v1.{method}");
        self.send("POST", &path, "content-type: application/json\r\n", body)
    }

    /// Signs the owner in; the cookie the server gave.
    pub fn sign_in(&self) -> String {
        let body = r#"{"email":"owner@example.com","password":"a long enough password"}"#;
        let answer = self.call("AuthService/SignIn", body);
        assert_eq!(answer.status, 200, "{}", answer.text());
        answer.header("set-cookie").to_owned()
    }
}

/// A console set up with an owner, running with `more` arguments.
pub fn console(db: &Fresh, data: &Folder, port: u16, more: &[&str]) -> Program {
    set_up(db, data);
    serve(data, port, more, &[])
}

/// Sets a console up with an owner.
pub fn set_up(db: &Fresh, data: &Folder) {
    let made = super::command(&[
        "setup",
        "-data",
        &data.0,
        "-database-url",
        &db.url,
        "-owner-email",
        "owner@example.com",
        "-owner-name",
        "Owner",
    ])
    .env("MIMIR_OWNER_PASSWORD", "a long enough password")
    .output()
    .unwrap();
    assert!(made.status.success(), "{made:?}");
}

/// Starts a console that is set up, with `more` arguments and environment.
pub fn serve(data: &Folder, port: u16, more: &[&str], env: &[(&str, &str)]) -> Program {
    let addr = format!("127.0.0.1:{port}");
    let mut server = Program::start(
        &[&["-data", &data.0, "-addr", &addr][..], more].concat(),
        env,
    );
    server.wait_for(r#""msg":"listening""#);
    wait_until_up(port);
    server
}
