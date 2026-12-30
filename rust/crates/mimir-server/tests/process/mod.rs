// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The server's own program, started as a person starts it, with databases
//! of its own. Needs MIMIR_TEST_DATABASE_URL, on a server where its user
//! may make databases.

#![allow(dead_code, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

pub mod http;

use std::io::{BufRead, BufReader};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use stormbreaker::driver::postgres::PgDb;
use stormbreaker::Executor;

/// How long a test waits for the program to do something.
const PATIENCE: Duration = Duration::from_secs(60);

static NEXT: AtomicU32 = AtomicU32::new(1);

fn unique(what: &str) -> String {
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    format!("mimir_infra_{what}_{}_{n}", std::process::id())
}

/// The database server the tests run against, or `None` to skip them.
pub fn base() -> Option<String> {
    let url = std::env::var("MIMIR_TEST_DATABASE_URL").ok();
    if url.is_none() {
        eprintln!("MIMIR_TEST_DATABASE_URL is not set; skipping");
    }
    url
}

/// An empty database, dropped at the end.
pub struct Fresh {
    admin: PgDb,
    name: String,
    pub url: String,
}

impl Fresh {
    pub fn new(base: &str, what: &str) -> Fresh {
        let admin = PgDb::connect(base).unwrap();
        let name = unique(what);
        let (server, _) = base.rsplit_once('/').unwrap();
        admin
            .execute(&format!("CREATE DATABASE {name}"), &[])
            .unwrap();
        let url = format!("{server}/{name}");
        Fresh { admin, name, url }
    }
}

impl Drop for Fresh {
    fn drop(&mut self) {
        let drop = format!("DROP DATABASE IF EXISTS {} WITH (FORCE)", self.name);
        if let Err(e) = self.admin.execute(&drop, &[]) {
            eprintln!("left {} behind: {e}", self.name);
        }
    }
}

/// A folder of its own, removed at the end.
pub struct Folder(pub String);

impl Folder {
    pub fn new(what: &str) -> Folder {
        let dir = std::env::temp_dir().join(unique(what));
        std::fs::create_dir_all(&dir).unwrap();
        Folder(dir.to_str().unwrap().to_owned())
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A port nothing listens on.
pub fn port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

/// Waits until something listens on `port`: the program says so a moment
/// before.
pub fn wait_until_up(port: u16) {
    let until = Instant::now() + PATIENCE;
    while std::net::TcpStream::connect(("127.0.0.1", port)).is_err() {
        assert!(Instant::now() < until, "nothing listens on {port}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// The program that is tried: the one built with the tests, or the one that
/// MIMIR_TEST_PROGRAM names, such as a release build.
fn program() -> std::ffi::OsString {
    std::env::var_os("MIMIR_TEST_PROGRAM")
        .unwrap_or_else(|| env!("CARGO_BIN_EXE_mimir-server").into())
}

/// The program with none of the test's own settings in its environment.
pub fn command(args: &[&str]) -> Command {
    let mut c = Command::new(program());
    for (name, _) in std::env::vars() {
        if name.starts_with("MIMIR_") {
            c.env_remove(name);
        }
    }
    c.args(args);
    c
}

/// The program, running.
pub struct Program {
    child: Child,
    lines: Receiver<String>,
    /// What it has logged so far.
    pub log: Vec<String>,
}

impl Program {
    pub fn start(args: &[&str], env: &[(&str, &str)]) -> Program {
        let mut child = command(args)
            .envs(env.iter().copied())
            .stderr(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let err = child.stderr.take().unwrap();
        let (tx, lines) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(err).lines().map_while(Result::ok) {
                if tx.send(line).is_err() {
                    return;
                }
            }
        });
        Program {
            child,
            lines,
            log: Vec::new(),
        }
    }

    /// The next line it logs that contains `what`.
    pub fn wait_for(&mut self, what: &str) -> String {
        let until = Instant::now() + PATIENCE;
        loop {
            let left = until.saturating_duration_since(Instant::now());
            match self.lines.recv_timeout(left) {
                Ok(line) => {
                    self.log.push(line.clone());
                    if line.contains(what) {
                        return line;
                    }
                }
                Err(e) => {
                    let ended = e == RecvTimeoutError::Disconnected;
                    panic!("no {what:?} (ended: {ended}) in {:#?}", self.log);
                }
            }
        }
    }

    /// The name of each of its threads, and the CPUs it may run on.
    #[cfg(target_os = "linux")]
    pub fn threads(&self) -> Vec<(String, String)> {
        let tasks = format!("/proc/{}/task", self.child.id());
        std::fs::read_dir(tasks)
            .unwrap()
            .filter_map(|task| {
                // One may end meanwhile.
                let status = std::fs::read_to_string(task.unwrap().path().join("status")).ok()?;
                let of = |what: &str| {
                    let line = status.lines().find_map(|l| l.strip_prefix(what));
                    line.unwrap_or_default().trim().to_owned()
                };
                Some((of("Name:"), of("Cpus_allowed_list:")))
            })
            .collect()
    }

    pub fn terminate(&self) {
        let pid = self.child.id().to_string();
        assert!(Command::new("kill")
            .args(["-TERM", &pid])
            .status()
            .unwrap()
            .success());
    }

    /// Waits for it to end by itself, and gives all it logged.
    pub fn end(mut self) -> (ExitStatus, Vec<String>) {
        let until = Instant::now() + PATIENCE;
        let status = loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                break status;
            }
            assert!(Instant::now() < until, "still running: {:#?}", self.log);
            std::thread::sleep(Duration::from_millis(20));
        };
        let mut log = std::mem::take(&mut self.log);
        while let Ok(line) = self.lines.recv_timeout(Duration::from_secs(1)) {
            log.push(line);
        }
        (status, log)
    }
}

impl Drop for Program {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
