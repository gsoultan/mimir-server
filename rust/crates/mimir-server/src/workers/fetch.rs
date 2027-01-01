// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Files that aren't part of mimir, fetched to the data folder the first time
//! a run wants them, and kept there.

use std::io;
use std::path::Path;
use std::pin::pin;
use std::time::Duration;

use kinetio::future::{select, Either};
use kinetio_http::client::Proxies;
use mimir_cluster::Stop;
use sha2::{Digest, Sha256};

use crate::outbound::http::{Client, Request, Settings};
use crate::outbound::Reach;

/// The most of a file that is read.
const MOST: usize = 64 << 20;

/// A file to fetch.
pub struct Wanted<'a> {
    pub name: &'a str,
    /// Its SHA-256.
    pub sum: &'a str,
    /// Where it can be had, in the order to try, and how long it may take
    /// from each.
    pub from: Vec<String>,
    pub within: Duration,
}

/// Fetches `file` into `folder` from the first place that has it whole,
/// until `stop`. It waits on this thread, which must not be a core's.
pub fn fetch(file: &Wanted<'_>, folder: &Path, stop: &Stop) -> Result<(), String> {
    std::fs::create_dir_all(folder).map_err(|e| e.to_string())?;
    let mut settings = Settings::new(Reach::Anywhere, file.within);
    settings.redirects = 5;
    // Hubs keep big files on hosts of their own. What comes is checked.
    settings.elsewhere = true;
    settings.proxies = Proxies::from_env().map_err(|e| format!("the proxy settings: {e}"))?;
    let mut wrong = Vec::new();
    for url in &file.from {
        if stop.asked().is_some() {
            break;
        }
        let got = download(settings.clone(), url, file.sum, stop);
        match got.and_then(|b| keep(folder, file.name, &b).map_err(|e| e.to_string())) {
            Ok(()) => return Ok(()),
            Err(e) => wrong.push(e),
        }
    }
    Err(format!("download {}: {}", file.name, wrong.join("\n")))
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
    let got = self::sum(&answer.body);
    if got != sum {
        return Err(format!(
            "{url}: SHA-256 {got}, want {sum}: not the file it should be"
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

/// The SHA-256 of a file, as it is written down.
pub fn sum(file: &[u8]) -> String {
    hex(&Sha256::digest(file))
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

    fn wanted<'a>(name: &'a str, sum: &'a str, mirrors: &[&str]) -> Wanted<'a> {
        Wanted {
            name,
            sum,
            from: mirrors.iter().map(|m| format!("{m}{name}")).collect(),
            within: Duration::from_secs(60),
        }
    }

    fn folder() -> std::path::PathBuf {
        std::env::temp_dir().join(format!("mimir-fetch-{}", uuid::Uuid::now_v7()))
    }

    #[test]
    fn a_file_comes_from_the_first_mirror_that_has_it_whole() {
        let folder = folder();
        let (one, two) = (sum(b"one"), sum(b"two"));
        let (bad, asked_bad) = mirror(vec![("404 Not Found", b""), ("200 OK", b"twX")]);
        let (good, asked_good) = mirror(vec![("200 OK", b"one"), ("200 OK", b"two")]);
        let stop = Stop::new();
        for (name, sum) in [("one.gz", &one), ("two.gz", &two)] {
            fetch(&wanted(name, sum, &[&bad, &good]), &folder, &stop).unwrap();
        }
        assert_eq!(std::fs::read(folder.join("one.gz")).unwrap(), b"one");
        assert_eq!(std::fs::read(folder.join("two.gz")).unwrap(), b"two");
        assert_eq!(asked_bad.join().unwrap(), ["/one.gz", "/two.gz"]);
        assert_eq!(asked_good.join().unwrap(), ["/one.gz", "/two.gz"]);
        // Nothing is left over.
        assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 2);

        let (gone, asked) = mirror(vec![("404 Not Found", b"")]);
        let why = fetch(&wanted("two.gz", &two, &[&gone]), &folder, &stop).unwrap_err();
        assert_eq!(why, format!("download two.gz: {gone}two.gz: 404 Not Found"));
        asked.join().unwrap();
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn a_mirror_may_keep_its_files_on_another_host() {
        let (store, asked) = mirror(vec![("200 OK", b"one")]);
        let moved = format!("302 Found\r\nlocation: {store}kept/one.gz");
        let (hub, _) = mirror(vec![(Box::leak(moved.into_boxed_str()), b"")]);
        let folder = folder();
        let one = sum(b"one");
        fetch(&wanted("one.gz", &one, &[&hub]), &folder, &Stop::new()).unwrap();
        assert_eq!(std::fs::read(folder.join("one.gz")).unwrap(), b"one");
        assert_eq!(asked.join().unwrap(), ["/kept/one.gz"]);
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn a_mirror_that_says_nothing_is_left_when_told_to_stop() {
        let silent = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/", silent.local_addr().unwrap());
        let folder = folder();
        let stop = Stop::new();
        let why = std::thread::scope(|threads| {
            let fetching = threads.spawn(|| fetch(&wanted("one.gz", "", &[&url]), &folder, &stop));
            let link = silent.accept().unwrap();
            stop.stop(mimir_cluster::Why::Asked);
            let why = fetching.join().unwrap().unwrap_err();
            drop(link);
            why
        });
        assert_eq!(why, "download one.gz: context canceled");
        std::fs::remove_dir_all(folder).unwrap();
    }
}
