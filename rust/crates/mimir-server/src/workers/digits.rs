// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The built-in handwritten digits, fetched to the data folder the first
//! time a run wants them: Go's `datasets.DownloadMNIST`.

use std::io;
use std::path::Path;
use std::pin::pin;
use std::time::Duration;

use kinetio::future::{select, Either};
use kinetio_http::client::Proxies;
use mimir_cluster::Stop;
use mimir_training::digits::{missing, FILES, MIRRORS};
use sha2::{Digest, Sha256};

use crate::outbound::http::{Client, Request, Settings};
use crate::outbound::Reach;

/// The most of a file that is read; the largest is 10 MB.
const MOST: usize = 64 << 20;

/// How long one file may take from one mirror.
const TIMEOUT: Duration = Duration::from_secs(300);

/// Fetches the files `folder` lacks from the first mirror that has them
/// whole, until `stop`. It waits on this thread, which must not be a
/// core's.
pub fn fetch(folder: &Path, stop: &Stop) -> Result<(), String> {
    if missing(folder).is_empty() {
        return Ok(());
    }
    fetch_from(&MIRRORS, &FILES, folder, stop)
        .map_err(|e| format!("couldn't download the handwritten digits: {e}"))
}

/// Fetches those of `files`, each a name and its SHA-256, that `folder`
/// lacks.
fn fetch_from(
    mirrors: &[&str],
    files: &[(&str, &str)],
    folder: &Path,
    stop: &Stop,
) -> Result<(), String> {
    std::fs::create_dir_all(folder).map_err(|e| e.to_string())?;
    let mut settings = Settings::new(Reach::Anywhere, TIMEOUT);
    settings.redirects = 5;
    settings.proxies = Proxies::from_env().map_err(|e| format!("the proxy settings: {e}"))?;
    let has = |name: &str| folder.join(name).exists();
    for (name, sum) in files {
        if has(name) || has(name.trim_end_matches(".gz")) {
            continue;
        }
        let mut wrong = Vec::new();
        let kept = mirrors.iter().any(|mirror| {
            if stop.asked().is_some() {
                return false;
            }
            let file = download(settings.clone(), &format!("{mirror}{name}"), sum, stop);
            let kept = file.and_then(|b| keep(folder, name, &b).map_err(|e| e.to_string()));
            kept.map_err(|e| wrong.push(e)).is_ok()
        });
        if !kept {
            return Err(format!("datasets: download {name}: {}", wrong.join("\n")));
        }
    }
    Ok(())
}

/// A file, if its SHA-256 is `sum`.
fn download(settings: Settings, url: &str, sum: &str, stop: &Stop) -> Result<Vec<u8>, String> {
    let answer = kinetio::block_on(async {
        let request = Request {
            method: "GET",
            url,
            headers: &[],
            body: &[],
        };
        let client = Client::new(settings);
        let file = pin!(client.send(request, MOST));
        match select(file, pin!(stop.wait())).await {
            Either::Left(answer) => answer.map_err(|e| e.to_string()),
            Either::Right(_) => Err("context canceled".to_owned()),
        }
    })?;
    if answer.status != 200 {
        return Err(format!("{url}: {}", answer.status_line));
    }
    let got = hex(&Sha256::digest(&answer.body));
    if got != sum {
        return Err(format!(
            "{url}: SHA-256 {got}, want {sum}: datasets: invalid file"
        ));
    }
    Ok(answer.body)
}

/// Puts a file in its place at once, so that no other run reads a part of
/// it.
fn keep(folder: &Path, name: &str, file: &[u8]) -> io::Result<()> {
    let new = folder.join(format!(".download-{}", uuid::Uuid::now_v7()));
    let kept = std::fs::write(&new, file).and_then(|()| std::fs::rename(&new, folder.join(name)));
    if kept.is_err() {
        let _ = std::fs::remove_file(&new);
    }
    kept
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    bytes.iter().fold(String::new(), |mut out, b| {
        let _ = write!(out, "{b:02x}");
        out
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;

    /// Answers one request after another with these, and gives the paths
    /// asked for.
    fn mirror(
        answers: Vec<(&'static str, &'static [u8])>,
    ) -> (String, std::thread::JoinHandle<Vec<String>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        let asked = std::thread::spawn(move || {
            let paths = answers.into_iter().map(|(status, body)| {
                let (mut link, _) = listener.accept().unwrap();
                let mut head = Vec::new();
                while !head.ends_with(b"\r\n\r\n") {
                    let mut byte = [0];
                    link.read_exact(&mut byte).unwrap();
                    head.push(byte[0]);
                }
                let length = body.len();
                write!(
                    link,
                    "HTTP/1.1 {status}\r\ncontent-length: {length}\r\nconnection: close\r\n\r\n"
                )
                .unwrap();
                link.write_all(body).unwrap();
                let head = String::from_utf8(head).unwrap();
                head.split(' ').nth(1).unwrap().to_owned()
            });
            paths.collect()
        });
        (url, asked)
    }

    #[test]
    fn files_come_from_the_first_mirror_that_has_them_whole() {
        let folder = std::env::temp_dir().join(format!("mimir-digits-{}", uuid::Uuid::now_v7()));
        let one = hex(&Sha256::digest(b"one"));
        let two = hex(&Sha256::digest(b"two"));
        let files = [("one.gz", one.as_str()), ("two.gz", two.as_str())];
        let (bad, asked_bad) = mirror(vec![("404 Not Found", b""), ("200 OK", b"twX")]);
        let (good, asked_good) = mirror(vec![("200 OK", b"one"), ("200 OK", b"two")]);
        let stop = Stop::new();
        fetch_from(&[&bad, &good], &files, &folder, &stop).unwrap();
        assert_eq!(std::fs::read(folder.join("one.gz")).unwrap(), b"one");
        assert_eq!(std::fs::read(folder.join("two.gz")).unwrap(), b"two");
        assert_eq!(asked_bad.join().unwrap(), ["/one.gz", "/two.gz"]);
        assert_eq!(asked_good.join().unwrap(), ["/one.gz", "/two.gz"]);
        // Nothing is left over, and what is there isn't fetched again.
        assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 2);
        fetch_from(&[&bad], &files, &folder, &stop).unwrap();

        std::fs::remove_file(folder.join("two.gz")).unwrap();
        let (gone, asked) = mirror(vec![("404 Not Found", b"")]);
        let why = fetch_from(&[&gone], &files, &folder, &stop).unwrap_err();
        assert_eq!(
            why,
            format!("datasets: download two.gz: {gone}two.gz: 404 Not Found")
        );
        asked.join().unwrap();
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn a_mirror_that_says_nothing_is_left_when_told_to_stop() {
        let silent = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/", silent.local_addr().unwrap());
        let folder = std::env::temp_dir().join(format!("mimir-digits-{}", uuid::Uuid::now_v7()));
        let stop = Stop::new();
        let why = std::thread::scope(|threads| {
            let fetch = threads.spawn(|| fetch_from(&[&url], &[("one.gz", "")], &folder, &stop));
            let link = silent.accept().unwrap();
            stop.stop(mimir_cluster::Why::Asked);
            let why = fetch.join().unwrap().unwrap_err();
            drop(link);
            why
        });
        assert_eq!(why, "datasets: download one.gz: context canceled");
        std::fs::remove_dir_all(folder).unwrap();
    }
}
