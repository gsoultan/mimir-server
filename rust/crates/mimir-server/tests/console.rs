// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! A console that serves on its own, from the outside: HTTPS with the
//! certificate it made, its cookies and headers, and the backup download.
//! internal/server/tls_test.go and webhook_test.go's `TestBackupDownload`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod process;

use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::Arc;
use std::time::Duration;

use process::{base, port, Folder, Fresh, Program};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, ServerName};

/// One answer as it came over the wire.
struct Answer {
    status: u16,
    head: String,
    body: Vec<u8>,
}

impl Answer {
    fn header(&self, name: &str) -> &str {
        self.head
            .lines()
            .filter_map(|l| l.split_once(':'))
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map_or("", |(_, v)| v.trim())
    }

    fn text(&self) -> String {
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
struct Client {
    port: u16,
    tls: Option<Arc<rustls::ClientConfig>>,
}

impl Client {
    fn secure(port: u16, cert: &str) -> Client {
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

    fn plain(port: u16) -> Client {
        Client { port, tls: None }
    }

    /// Sends one request on a connection of its own.
    fn send(&self, method: &str, path: &str, headers: &str, body: &str) -> Answer {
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

    fn get(&self, path: &str, headers: &str) -> Answer {
        self.send("GET", path, headers, "")
    }

    fn call(&self, method: &str, body: &str) -> Answer {
        let path = format!("/mimir.v1.{method}");
        self.send("POST", &path, "content-type: application/json\r\n", body)
    }

    /// Signs the owner in; the cookie the server gave.
    fn sign_in(&self) -> String {
        let body = r#"{"email":"owner@example.com","password":"a long enough password"}"#;
        let answer = self.call("AuthService/SignIn", body);
        assert_eq!(answer.status, 200, "{}", answer.text());
        answer.header("set-cookie").to_owned()
    }
}

/// A console set up with an owner, running with `more` arguments.
fn console(db: &Fresh, data: &Folder, port: u16, more: &[&str]) -> Program {
    let made = process::command(&[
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
    let addr = format!("127.0.0.1:{port}");
    let mut server = Program::start(
        &[&["-data", &data.0, "-addr", &addr][..], more].concat(),
        &[],
    );
    server.wait_for(r#""msg":"listening""#);
    process::wait_until_up(port);
    server
}

#[test]
fn https_with_its_own_certificate() {
    let Some(base) = base() else { return };
    let (db, data) = (Fresh::new(&base, "tls"), Folder::new("tls"));
    let at = port();
    let server = console(&db, &data, at, &["-tls-auto"]);
    let client = Client::secure(at, &format!("{}/tls/console.crt", data.0));
    let ok = client.get("/healthz", "");
    assert_eq!((ok.status, ok.text().as_str()), (200, "ok\n"));
    assert_eq!(
        ok.header("strict-transport-security"),
        "max-age=31536000; includeSubDomains"
    );
    let cookie = client.sign_in();
    assert!(cookie.starts_with("__Host-mimir_session="), "{cookie}");
    assert!(cookie.contains("; Secure"), "{cookie}");
    // Nothing answers without TLS on that address.
    assert_ne!(Client::plain(at).get("/healthz", "").status, 200);
    let log = server.log.join("\n");
    assert!(log.contains(r#""tls":true"#), "{log}");
    server.terminate();
    assert!(server.end().0.success());
}

#[test]
fn backup_download() {
    let Some(base) = base() else { return };
    let (db, data) = (Fresh::new(&base, "download"), Folder::new("download"));
    let at = port();
    let server = console(&db, &data, at, &[]);
    let client = Client::plain(at);
    let cookie = client.sign_in();
    assert!(
        cookie.starts_with("mimir_session=") && !cookie.contains("Secure"),
        "{cookie}"
    );
    let cookie = format!("cookie: {}\r\n", cookie.split(';').next().unwrap());
    let out = client.get("/api/backup", "");
    assert_eq!(out.status, 403);
    assert_eq!(out.text(), "Sign in as an admin to download a backup.\n");
    let key = client.get("/api/backup", "authorization: Bearer mimir_nope\r\n");
    assert_eq!(key.status, 403);
    let elsewhere = format!("{cookie}origin: https://evil.example\r\n");
    let site = client.get("/api/backup", &elsewhere);
    assert_eq!(site.status, 403, "{}", site.text());
    assert_eq!(client.send("POST", "/api/backup", &cookie, "").status, 405);

    let dump = client.get("/api/backup", &cookie);
    assert_eq!(dump.status, 200, "{}", dump.text());
    assert!(
        dump.body.starts_with(b"PGDMP"),
        "{} {:?}",
        dump.head,
        &dump.body[..20]
    );
    assert_eq!(dump.header("cache-control"), "no-store");
    assert_eq!(dump.header("x-content-type-options"), "nosniff");
    let name = dump.header("content-disposition");
    assert!(
        name.starts_with("attachment; filename=\"mimir-20") && name.ends_with(".dump\""),
        "{name}"
    );
    drop(server);
}
