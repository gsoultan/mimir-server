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

use process::http::{console, Client};
use process::{base, port, Folder, Fresh};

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
