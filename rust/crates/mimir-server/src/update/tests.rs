// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! internal/update's `TestCheck` and `TestInstall…`, against a stand-in for
//! GitHub that keeps its files on another host, as GitHub does.

use std::collections::HashMap;
use std::io::{Read as _, Write as _};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

use flate2::write::GzEncoder;
use flate2::Compression;
use serde_json::json;
use sha2::{Digest, Sha256};

use super::*;
use crate::config_file::join;
use crate::tar::Writer;

/// What a stand-in answers: a status, more header lines and a body.
type Answer = (u16, String, Vec<u8>);

/// A folder of its own, gone with the test, holding a server's
/// certificate.
struct Folder {
    path: String,
    tls: crate::tls::Tls,
}

impl Folder {
    fn new() -> Folder {
        let path = std::env::temp_dir().join(format!("mimir-update-{}", uuid::Uuid::new_v4()));
        let path = path.to_str().unwrap().to_owned();
        std::fs::create_dir_all(&path).unwrap();
        let tls = crate::tls::load("", "", true, &path).unwrap().unwrap();
        Folder { path, tls }
    }

    fn trust(&self) -> ClientConfig {
        let cert = join(&join(&self.path, "tls"), "console.crt");
        ClientConfig::with_roots_pem(&std::fs::read_to_string(cert).unwrap()).unwrap()
    }

    /// Serves `answer`, which gets the path and the Range header, over TLS
    /// until the test program ends; the address.
    fn serve(&self, answer: impl Fn(&str, &str) -> Answer + Send + 'static) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("https://{}", listener.local_addr().unwrap());
        let config = self.tls.config.rustls().clone();
        std::thread::spawn(move || {
            for mut tcp in listener.incoming().flatten() {
                let mut tls = rustls::ServerConnection::new(config.clone()).unwrap();
                let mut stream = rustls::Stream::new(&mut tls, &mut tcp);
                let (mut head, mut byte) = (Vec::new(), [0]);
                while !head.ends_with(b"\r\n\r\n") && stream.read(&mut byte).unwrap_or(0) == 1 {
                    head.push(byte[0]);
                }
                let head = String::from_utf8(head).unwrap();
                let path = head.split(' ').nth(1).unwrap_or_default();
                let range = head.lines().find_map(|l| l.strip_prefix("range: "));
                let (status, more, body) = answer(path, range.unwrap_or_default());
                let _ = write!(
                    stream,
                    "HTTP/1.1 {status} OK\r\n{more}content-length: {}\r\nconnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(&body);
                tls.send_close_notify();
                let _ = tls.complete_io(&mut tcp);
            }
        });
        url
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

fn not_found() -> Answer {
    (404, String::new(), Vec::new())
}

const ASSET: &str = "mimir-server_v0.4.0_linux_amd64.tar.gz";

/// A release's archive holding `program`, and its SHA256SUMS.
fn release(program: &[u8]) -> (Vec<u8>, String) {
    let mut tar = Writer::new(GzEncoder::new(Vec::new(), Compression::none()));
    let folder = "mimir-server_v0.4.0_linux_amd64";
    tar.folder(folder, 0o755, 0).unwrap();
    for (name, mode, content) in [
        ("README.md", 0o644, &b"hi"[..]),
        ("mimir-server", 0o755, program),
    ] {
        let name = format!("{folder}/{name}");
        let size = content.len() as u64;
        tar.file(&name, mode, 0, size, content).unwrap();
    }
    let archive = tar.finish().unwrap().finish().unwrap();
    let sum = launch::hex(&Sha256::digest(&archive));
    (
        archive,
        format!("{}  other.tar.gz\n{sum}  {ASSET}\n", "0".repeat(64)),
    )
}

/// GitHub with one release, version 0.4.0. Its files are at `files` when
/// said, else beside it and sent whole.
fn github(at: &Folder, (archive, sums): (Vec<u8>, String), files: Option<String>) -> String {
    let own = Arc::new(Mutex::new(String::new()));
    let me = own.clone();
    let url = at.serve(move |path, _| match path {
        "/repos/gsoultan/mimir-server/releases/latest" => {
            let own = me.lock().unwrap().clone();
            let asset = |name: &str| json!({"name": name, "browser_download_url": format!("{own}/dl/{name}")});
            let body = json!({
                "tag_name": "v0.4.0",
                "html_url": "https://github.com/gsoultan/mimir-server/releases/tag/v0.4.0",
                "published_at": "2026-11-20T00:00:00Z",
                "assets": [asset(ASSET), asset("SHA256SUMS")],
            });
            (200, String::new(), body.to_string().into_bytes())
        }
        "/dl/SHA256SUMS" => (200, String::new(), sums.clone().into_bytes()),
        path if path == format!("/dl/{ASSET}") => match &files {
            Some(files) => (302, format!("location: {files}/signed?for={ASSET}\r\n"), Vec::new()),
            None => (200, String::new(), archive.clone()),
        },
        _ => not_found(),
    });
    own.lock().unwrap().clone_from(&url);
    url
}

/// An updater at `current`, and how often it asked for a restart.
fn updater(at: &Folder, api: &str, current: &str) -> (Arc<Updater>, Arc<AtomicUsize>) {
    let restarts = Arc::new(AtomicUsize::new(0));
    let counted = restarts.clone();
    let updater = Updater {
        api: api.to_owned(),
        machine: Machine {
            os: "linux",
            arch: "amd64",
            fixed: false,
        },
        trust: Some(at.trust()),
        ..Updater::new(current, &at.path, move || {
            counted.fetch_add(1, Ordering::Relaxed);
        })
    };
    (Arc::new(updater), restarts)
}

/// Go's `TestCheck`.
#[test]
fn finds_a_newer_version() {
    let at = Folder::new();
    let url = github(&at, release(b"x"), None);
    let status = |current: &str, fixed: bool| {
        let (updater, _) = updater(&at, &url, current);
        let mut updater = Arc::into_inner(updater).unwrap();
        updater.machine.fixed = fixed;
        kinetio::block_on(updater.check()).unwrap();
        updater.status()
    };
    let found = status("0.3.0", false);
    let latest = found.latest.clone().unwrap();
    assert!(found.available && found.checked.is_some());
    assert_eq!((latest.version.as_str(), found.blocked), ("0.4.0", None));
    assert_eq!((found.state, found.check_error.as_str()), (State::Idle, ""));
    assert!(!status("0.4.0", false).available);
    assert_eq!(status("dev", false).blocked, Some(Block::DevBuild));
    // A static build looks for the static archive, which this release
    // lacks.
    assert_eq!(status("0.3.0", true).blocked, Some(Block::NoDownload));
}

/// Go's `TestInstall`, from files on another host sent in pieces.
#[test]
fn installs_a_newer_version() {
    let at = Folder::new();
    // More than one piece.
    let mut program =
        b"#!/bin/sh\n[ \"$1\" = -help ] && [ -n \"$MIMIR_UPDATE_TEST\" ]\nexit\n".to_vec();
    program.resize(9 << 20, b'#');
    let made = release(&program);
    let archive = made.0.clone();
    let pieces = Arc::new(AtomicUsize::new(0));
    let sent = pieces.clone();
    let files = at.serve(move |path, range| {
        assert_eq!(path, format!("/signed?for={ASSET}"));
        let (from, to) = range
            .strip_prefix("bytes=")
            .unwrap()
            .split_once('-')
            .unwrap();
        let from: usize = from.parse().unwrap();
        let end = archive.len().min(to.parse::<usize>().unwrap() + 1);
        sent.fetch_add(1, Ordering::Relaxed);
        let range = format!(
            "content-range: bytes {from}-{}/{}\r\n",
            end - 1,
            archive.len()
        );
        (206, range, archive[from..end].to_vec())
    });
    let url = github(&at, made, Some(files));
    let (updater, restarts) = updater(&at, &url, "0.3.0");
    kinetio::block_on(updater.install_now()).unwrap();
    assert_eq!(restarts.load(Ordering::Relaxed), 1);
    assert_eq!(pieces.load(Ordering::Relaxed), 2);
    assert_eq!(updater.status().state, State::Restarting);
    assert_eq!(kinetio::block_on(updater.check()), Err(Error::Busy));

    let dir = launch::folder(&at.path);
    let want = dir.join("mimir-server-0.4.0");
    let found = launch::launch(&at.path, "0.3.0", &mut std::io::sink());
    assert_eq!(found, Some(want.clone()));
    assert!(std::fs::read(want).unwrap() == program);
    // Nothing is left over from the download.
    let mut left: Vec<PathBuf> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into())
        .collect();
    left.sort();
    assert_eq!(
        left,
        ["current.json", "mimir-server-0.4.0"].map(PathBuf::from)
    );
}

/// Fails to install `made`, and says why.
fn refused(made: (Vec<u8>, String), current: &str) -> String {
    let at = Folder::new();
    let url = github(&at, made, None);
    let (updater, restarts) = updater(&at, &url, current);
    let why = kinetio::block_on(updater.install_now()).unwrap_err();
    let status = updater.status();
    assert_eq!(status.state, State::Idle);
    assert_eq!(restarts.load(Ordering::Relaxed), 0);
    let kept = launch::launch(&at.path, "0.3.0", &mut std::io::sink());
    assert_eq!(kept, None);
    if status.available && current != "dev" {
        assert_eq!(status.install_error, why.to_string());
    }
    why.to_string()
}

/// Go's `TestInstallRefusesAMismatchedDownload`,
/// `TestInstallRefusesAProgramThatDoesNotRun` and
/// `TestInstallWhenUpToDate`.
#[test]
fn refuses_what_it_should() {
    let good = b"#!/bin/sh\nexit 0\n";
    let (mut archive, sums) = release(good);
    *archive.last_mut().unwrap() ^= 1;
    assert_eq!(
        refused((archive, sums), "0.3.0"),
        format!("the download of {ASSET} doesn't match its SHA256SUMS, so it wasn't used")
    );
    let why = refused(
        release(b"#!/bin/sh\necho no such luck >&2\nexit 3\n"),
        "0.3.0",
    );
    assert_eq!(
        why,
        "the new version doesn't run on this machine (exit status 3) no such luck"
    );
    let (archive, _) = release(good);
    assert_eq!(
        refused((archive, "none".to_owned()), "0.3.0"),
        format!("SHA256SUMS doesn't list {ASSET}")
    );
    assert_eq!(
        refused(release(good), "0.4.0"),
        "this is already the newest version"
    );
    assert_eq!(
        refused(release(good), "dev"),
        "a development build can't update itself"
    );
}

/// What GitHub says in place of a release.
#[test]
fn a_check_that_fails_says_why() {
    let at = Folder::new();
    let answers = HashMap::from([
        (404, "no version has been released yet"),
        (
            403,
            "GitHub asked to wait before looking again; try again in an hour",
        ),
        (
            500,
            "GitHub answered 500 OK when asked for the newest version",
        ),
    ]);
    for (status, why) in answers {
        let url = at.serve(move |_, _| (status, String::new(), Vec::new()));
        let (updater, _) = updater(&at, &url, "0.3.0");
        let failed = kinetio::block_on(updater.check());
        assert_eq!(failed, Err(Error::Failed(why.to_owned())));
        assert_eq!(updater.status().check_error, why);
    }
    let (updater, _) = updater(&at, "https://127.0.0.1:1", "0.3.0");
    assert!(kinetio::block_on(updater.check()).is_err());
    assert_eq!(
        updater.status().check_error,
        "couldn't reach GitHub to look for a new version"
    );
}
