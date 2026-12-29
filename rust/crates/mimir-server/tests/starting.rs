// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Starting the server where it can't go on: it can be stopped, and says
//! what is in its way.

#![cfg(unix)]
#![allow(clippy::unwrap_used)]

mod process;

use std::net::TcpListener;
use std::time::{Duration, Instant};

use process::{base, port, wait_until_up, Folder, Fresh, Program};

/// A database that takes a connection and never says a word holds the
/// start. Being asked to stop ends it all the same, at once.
#[test]
fn a_start_that_waits_for_its_database_can_be_stopped() {
    let silent = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("postgres://u:p@{}/x", silent.local_addr().unwrap());
    let data = Folder::new("start_silent");
    let addr = format!("127.0.0.1:{}", port());
    let args = ["-data", &data.0, "-addr", &addr, "-database-url", &url];
    let server = Program::start(&args, &[]);
    let waits = silent.accept().unwrap();
    let asked = Instant::now();
    server.terminate();
    let (status, log) = server.end();
    assert!(asked.elapsed() < Duration::from_secs(5), "{log:?}");
    assert_eq!(status.code(), Some(1), "{log:?}");
    drop(waits);
}

/// The system would let both listen there, each taking some of the calls.
#[test]
fn a_second_server_at_the_same_address_is_refused() {
    let Some(base) = base() else { return };
    let (first, second) = (Fresh::new(&base, "one"), Fresh::new(&base, "two"));
    let port = port();
    let addr = format!("127.0.0.1:{port}");
    let start = |url: &str, data: &Folder| {
        let args = ["-data", &data.0, "-addr", &addr, "-database-url", url];
        Program::start(&args, &[])
    };
    let (here, there) = (Folder::new("start_one"), Folder::new("start_two"));
    let mut server = start(&first.url, &here);
    server.wait_for("listening");
    wait_until_up(port);
    let (status, log) = start(&second.url, &there).end();
    assert_eq!(status.code(), Some(1), "{log:?}");
    let last = log.last().unwrap();
    assert!(last.contains(&format!("listen tcp {addr}: ")), "{last}");
    assert!(last.to_lowercase().contains("in use"), "{last}");
    server.terminate();
    assert!(server.end().0.success());
}
