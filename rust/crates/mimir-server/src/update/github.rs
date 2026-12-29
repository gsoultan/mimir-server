// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What the updater asks of GitHub: the newest release, and its files. The
//! asking half of internal/update/updater.go.

use std::collections::HashMap;
use std::io::{Seek as _, SeekFrom, Write as _};
use std::time::Duration;

use chrono::{DateTime, Utc};
use kinetio_http::client::Proxies;
use kinetio_http_tls::ClientConfig;
use serde_json::Value;
use sha2::{Digest, Sha256};

use super::launch::hex;
use super::version::{bare, is_release};
use crate::config::plain;
use crate::outbound::http::{Client, Request, Response, Settings};
use crate::outbound::{Error, Reach};
use crate::text::go_quote;

/// Where mimir-server's releases are published.
const REPO: &str = "gsoultan/mimir-server";

/// The most a download may be, so a wrong file can't fill the disk.
const MAX_ARCHIVE: u64 = 2 << 30;
const MAX_SUMS: usize = 1 << 20;
const MAX_RELEASE: usize = 8 << 20;

/// A download is read in pieces of this size, each written to disk before
/// the next is asked for, so that it never sits in memory whole.
const PIECE: u64 = 8 << 20;

/// The most a download from a server that can't send pieces may be, since
/// it is held in memory. GitHub sends pieces.
const MAX_WHOLE: usize = 256 << 20;

/// How many redirects are followed, as Go follows them.
const REDIRECTS: usize = 10;

/// One published version.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Release {
    pub version: String,
    pub tag: String,
    pub url: String,
    pub published: Option<DateTime<Utc>>,
    /// The files' names and addresses.
    pub(super) assets: HashMap<String, String>,
}

/// Asks GitHub, on the core that made it.
pub(super) struct GitHub {
    client: Client,
    /// GitHub's API address, without a slash at the end.
    api: String,
    agent: String,
}

/// The last part of an address, as messages name a file.
fn base(url: &str) -> &str {
    url.rsplit('/').next().unwrap_or(url)
}

impl GitHub {
    /// `current` is the running version, which GitHub is told, and `trust`
    /// the certificates to trust in place of the machine's own.
    pub fn new(api: &str, current: &str, trust: Option<ClientConfig>) -> GitHub {
        let settings = Settings {
            redirects: REDIRECTS,
            proxies: Proxies::from_env().unwrap_or_else(|_| Proxies::none()),
            trust,
            ..Settings::new(Reach::Anywhere, Duration::from_secs(10 * 60))
        };
        GitHub {
            client: Client::new(settings),
            api: api.trim_end_matches('/').to_owned(),
            agent: format!(
                "mimir-server/{}",
                if current.is_empty() { "dev" } else { current }
            ),
        }
    }

    /// Reads `url`, following it to another host as well: a release's files
    /// are kept on one of their own. Never from https to http.
    async fn get(&self, url: &str, extra: &[(&str, &str)], max: usize) -> Result<Response, Error> {
        let mut headers = vec![("user-agent", self.agent.as_str())];
        headers.extend_from_slice(extra);
        let mut url = url.to_owned();
        for _ in 0..=REDIRECTS {
            let request = Request {
                method: "GET",
                url: &url,
                headers: &headers,
                body: &[],
            };
            let answer = self.client.send(request, max).await?;
            let next = match answer.header("location") {
                Some(to)
                    if matches!(answer.status, 301 | 302 | 303 | 307 | 308)
                        && to.starts_with("https://") =>
                {
                    to.to_owned()
                }
                _ => return Ok(answer),
            };
            url = next;
        }
        Err(Error::Redirects)
    }

    /// The newest release.
    pub async fn latest(&self) -> Result<Release, String> {
        let url = format!("{}/repos/{REPO}/releases/latest", self.api);
        let accept = [("accept", "application/vnd.github+json")];
        let answer = kinetio::time::timeout(
            Duration::from_secs(30),
            self.get(&url, &accept, MAX_RELEASE),
        )
        .await;
        let Ok(Ok(answer)) = answer else {
            return Err("couldn't reach GitHub to look for a new version".to_owned());
        };
        match answer.status {
            200 => read_release(&answer.body),
            404 => Err("no version has been released yet".to_owned()),
            403 | 429 => {
                Err("GitHub asked to wait before looking again; try again in an hour".to_owned())
            }
            _ => Err(format!(
                "GitHub answered {} when asked for the newest version",
                answer.status_line
            )),
        }
    }

    /// Reads one of a release's files, refusing any answer but `ok`.
    async fn file(
        &self,
        url: &str,
        extra: &[(&str, &str)],
        max: usize,
        ok: &[u16],
    ) -> Result<Response, String> {
        let answer = self
            .get(url, extra, max)
            .await
            .map_err(|_| format!("couldn't download {}", base(url)))?;
        if ok.contains(&answer.status) {
            return Ok(answer);
        }
        Err(format!(
            "downloading {}: GitHub answered {}",
            base(url),
            answer.status_line
        ))
    }

    /// Reads the SHA256SUMS file at `url` for `name`'s checksum.
    pub async fn expected_sum(&self, url: &str, name: &str) -> Result<String, String> {
        let answer = self.file(url, &[], MAX_SUMS, &[200]).await?;
        String::from_utf8_lossy(&answer.body)
            .lines()
            .find_map(|line| {
                let mut words = line.split_whitespace();
                let (sum, file) = (words.next()?, words.next()?);
                let own = file.strip_prefix('*').unwrap_or(file) == name;
                (own && sum.len() == 64 && words.next().is_none()).then(|| sum.to_ascii_lowercase())
            })
            .ok_or_else(|| format!("SHA256SUMS doesn't list {name}"))
    }

    /// Writes what is at `url` to `to`, and gives its SHA-256 in hex. The
    /// file ends up at its start.
    pub async fn download(&self, url: &str, to: std::fs::File) -> Result<String, String> {
        const TOO_LARGE: &str = "the download is larger than any release should be";
        let mut saved = Saved {
            file: to,
            hash: Sha256::new(),
            len: 0,
        };
        let most = usize::try_from(PIECE).unwrap_or(usize::MAX);
        loop {
            let range = format!("bytes={}-{}", saved.len, saved.len + PIECE - 1);
            let mut answer = self
                .file(url, &[("range", &range)], most, &[200, 206])
                .await?;
            let total = if answer.status == 206 {
                answer.header("content-range").and_then(total_of)
            } else {
                None
            };
            let Some(total) = total else {
                // It sends the file whole, whatever is asked for.
                if answer.more {
                    answer = self.file(url, &[], MAX_WHOLE, &[200]).await?;
                }
                if answer.more {
                    return Err(TOO_LARGE.to_owned());
                }
                return saved.over()?.add(answer.body).await?.done();
            };
            if total > MAX_ARCHIVE {
                return Err(TOO_LARGE.to_owned());
            }
            if answer.body.is_empty() && saved.len < total {
                return Err("the download stopped: unexpected EOF".to_owned());
            }
            saved = saved.add(answer.body).await?;
            if saved.len >= total {
                return saved.done();
            }
        }
    }
}

/// The whole size a Content-Range tells: "bytes 0-9/200".
fn total_of(range: &str) -> Option<u64> {
    range.rsplit_once('/')?.1.trim().parse().ok()
}

fn read_release(body: &[u8]) -> Result<Release, String> {
    let v: Value = serde_json::from_slice(body)
        .map_err(|e| format!("GitHub's answer couldn't be read: {e}"))?;
    let text = |v: &Value, key: &str| {
        let text = v.get(key).and_then(Value::as_str);
        text.unwrap_or_default().to_owned()
    };
    let tag = text(&v, "tag_name");
    if !is_release(&tag) {
        return Err(format!(
            "the newest release, {}, isn't a version number",
            go_quote(&tag)
        ));
    }
    let assets = v.get("assets").and_then(Value::as_array);
    Ok(Release {
        version: bare(&tag).to_owned(),
        url: text(&v, "html_url"),
        published: DateTime::parse_from_rfc3339(&text(&v, "published_at"))
            .ok()
            .map(|t| t.to_utc()),
        assets: assets
            .into_iter()
            .flatten()
            .map(|a| (text(a, "name"), text(a, "browser_download_url")))
            .filter(|(_, url)| url.starts_with("https://"))
            .collect(),
        tag,
    })
}

/// A download as far as it is on disk.
struct Saved {
    file: std::fs::File,
    hash: Sha256,
    len: u64,
}

fn unsaved(e: std::io::Error) -> String {
    format!("the download stopped: {}", plain(&e))
}

impl Saved {
    /// Writes one more piece, off the core.
    async fn add(self, piece: Vec<u8>) -> Result<Saved, String> {
        let Saved {
            mut file,
            mut hash,
            len,
        } = self;
        kinetio::spawn_blocking(move || {
            file.write_all(&piece).map_err(unsaved)?;
            hash.update(&piece);
            Ok(Saved {
                file,
                hash,
                len: len.saturating_add(piece.len() as u64),
            })
        })
        .await
    }

    /// The same file with nothing in it yet.
    fn over(mut self) -> Result<Saved, String> {
        if self.len > 0 {
            self.file.set_len(0).map_err(unsaved)?;
            self.file.seek(SeekFrom::Start(0)).map_err(unsaved)?;
            (self.hash, self.len) = (Sha256::new(), 0);
        }
        Ok(self)
    }

    /// Goes back to the file's start, and gives its checksum.
    fn done(mut self) -> Result<String, String> {
        self.file.seek(SeekFrom::Start(0)).map_err(unsaved)?;
        Ok(hex(&self.hash.finalize()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_release_as_github_tells_it() {
        let body = br#"{"tag_name":"v0.4.0","html_url":"https://github.com/x","published_at":"2026-11-20T00:00:00Z",
            "assets":[{"name":"a","browser_download_url":"https://h/a"},{"name":"b","browser_download_url":"http://h/b"}]}"#;
        let release = read_release(body).unwrap_or_default();
        assert_eq!(
            (release.version.as_str(), release.tag.as_str()),
            ("0.4.0", "v0.4.0")
        );
        assert_eq!(
            release.published.map(|t| t.timestamp()),
            Some(1_795_132_800)
        );
        // Only files over https are taken.
        assert_eq!(
            release.assets,
            HashMap::from([("a".to_owned(), "https://h/a".to_owned())])
        );
        assert_eq!(
            read_release(br#"{"tag_name":"nightly"}"#),
            Err("the newest release, \"nightly\", isn't a version number".to_owned())
        );
        assert!(read_release(b"<html>").is_err());
    }

    #[test]
    fn the_size_of_a_file_sent_in_pieces() {
        assert_eq!(total_of("bytes 0-9/200"), Some(200));
        assert_eq!(total_of("bytes 0-9/*"), None);
        assert_eq!(total_of(""), None);
    }
}
