// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Reading files kept in S3-compatible storage: AWS S3, Cloudflare R2, MinIO
//! and the like. It only lists and downloads; nothing is ever written to the
//! bucket.
//!
//! Whoever connects a bucket chooses its address, so a client never
//! reaches a cloud's metadata service, which would hand out this machine's
//! credentials as a "file", goes through no proxy, which would dial past
//! that check, and follows no redirect, which could lead anywhere. Storage
//! on this machine or a private network, such as MinIO, is fine.
//!
//! What is held at once is bounded: a list by [`MAX_FILES`] names, a table
//! or an archive by the most its caller takes, counted as it arrives
//! rather than believed from the list.

mod reply;
pub mod sign;

use std::ops::Range;
use std::rc::Rc;
use std::time::Duration;

use chrono::Utc;
use kinetio::JoinSet;
use mimir_os::cpus;
use serde_json::Value;

use crate::connections::conns::{resolve_storage, Storage};
use crate::gourl;
use crate::outbound::http::{authority, Client as Http, Request, Settings};
use crate::outbound::{Error, Reach};
use crate::templates::zip;
use sign::{canonical_query, escape};

/// The dataset driver name for rows that come from storage.
pub const DRIVER: &str = "s3";

/// The most files one folder may hold.
pub const MAX_FILES: usize = 100_000;

/// How long one request may take, its answer read.
const TIMEOUT: Duration = Duration::from_secs(10 * 60);

/// How long reading one path may take in all: a folder of many files is
/// many requests.
const WHOLE: Duration = Duration::from_secs(60 * 60);

/// Downloads at once, for folders of many small photos.
const PARALLEL: usize = 8;

/// The largest page of a list read.
const MAX_PAGE: usize = 16 << 20;

/// How much of an error's words is read.
const MAX_ERROR: usize = 64 << 10;

/// What is wrong with a connection or path, in words for people: Go's
/// `ErrBad` without its prefix.
pub type Bad = String;

/// `s3source.Parse`: a connection as it is kept.
pub fn parse(s: &str) -> Result<Storage, Bad> {
    let damaged = || "the storage connection is damaged; connect it again".to_owned();
    let v: Value = serde_json::from_str(s).map_err(|_| damaged())?;
    if !v.is_object() && !v.is_null() {
        return Err(damaged());
    }
    let text = |name: &str| match v.get(name) {
        None | Some(Value::Null) => Ok(String::new()),
        Some(Value::String(s)) => Ok(s.clone()),
        Some(_) => Err(damaged()),
    };
    Ok(Storage {
        provider: text("provider")?,
        endpoint: text("endpoint")?,
        region: text("region")?,
        account_id: text("account_id")?,
        bucket: text("bucket")?,
        access_key_id: text("access_key_id")?,
        secret_access_key: text("secret_access_key")?,
    })
}

/// One file in a bucket.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Object {
    pub key: String,
    pub size: u64,
}

/// What a path names: one file, or every file in a folder.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Files {
    /// The folder, ending in a slash, or empty for one file or the whole
    /// bucket.
    pub prefix: String,
    pub objects: Vec<Object>,
    pub single: bool,
}

impl Files {
    /// The files' total size.
    pub fn size(&self) -> u64 {
        self.objects
            .iter()
            .fold(0, |sum: u64, o| sum.saturating_add(o.size))
    }

    /// A file's name relative to the folder.
    pub fn name<'a>(&self, o: &'a Object) -> &'a str {
        if self.single {
            base(&o.key)
        } else {
            o.key.strip_prefix(&self.prefix).unwrap_or(&o.key)
        }
    }
}

/// The last part of a key.
fn base(key: &str) -> &str {
    let key = key.trim_end_matches('/');
    key.rsplit_once('/').map_or(key, |(_, name)| name)
}

/// Whether a key's extension is `ext`, in either case.
fn has_ext(key: &str, ext: &str) -> bool {
    base(key)
        .rsplit_once('.')
        .is_some_and(|(_, e)| e.eq_ignore_ascii_case(ext))
}

/// How many seconds to wait before each further try of a read that may well go
/// through then: two minutes in all, as long as a router takes to start.
const AGAIN: [u64; 7] = [1, 2, 4, 8, 15, 30, 60];

/// Why a read gave nothing.
struct Missed {
    why: Bad,
    how: How,
}

/// For how long it does.
enum How {
    /// Another try may go well.
    ForNow,
    /// There is no such file.
    Gone,
    Ever,
}

/// Lists and downloads from one bucket. Clones share their connections.
#[derive(Clone)]
pub struct Client {
    inner: Rc<Inner>,
}

struct Inner {
    conn: Storage,
    /// What every address starts with, up to the slash of a key.
    root: String,
    /// The path that is part of `root`, which a signature covers.
    folder: String,
    /// The Host header requests carry.
    host: String,
    http: Http,
}

impl Client {
    /// Checks `conn` and gives a client for its bucket.
    pub fn new(conn: &Storage) -> Result<Client, Bad> {
        Client::with(conn, http_settings())
    }

    /// [`Client::new`] with other bounds or trust, for tests.
    pub fn with(conn: &Storage, settings: Settings) -> Result<Client, Bad> {
        let conn = resolve_storage(conn)?;
        let address = gourl::parse(&conn.endpoint)?;
        let name = address.hostname();
        // AWS serves new buckets only by name in the host; a name with dots
        // would break its certificate, so those stay in the path.
        let aws = name == "s3.amazonaws.com"
            || (name.ends_with(".amazonaws.com") && name.starts_with("s3."));
        let (root, folder) = if aws && !conn.bucket.contains('.') {
            let root = format!("{}://{}.{}", address.scheme, conn.bucket, address.host);
            (root, String::new())
        } else {
            let folder = format!("/{}", escape(&conn.bucket, false));
            let root = format!("{}://{}{folder}", address.scheme, address.host);
            (root, folder)
        };
        let host = authority(&root).ok_or_else(|| {
            "the storage address should look like https://storage.example.com, with nothing after the name"
                .to_owned()
        })?;
        Ok(Client {
            inner: Rc::new(Inner {
                conn,
                root,
                folder,
                host,
                http: Http::new(settings),
            }),
        })
    }

    /// The connection, with what its provider implies filled in.
    pub fn conn(&self) -> &Storage {
        &self.inner.conn
    }

    /// Sends a signed read of `key`, empty for the bucket itself, and gives
    /// up to `limit` bytes of what it holds.
    async fn read(&self, key: &str, query: &str, limit: usize) -> Result<Vec<u8>, Bad> {
        let read = self.ask(key, query, None, limit).await;
        read.map_err(|missed| missed.why)
    }

    /// The same, of `part` of the file alone when that is given.
    async fn ask(
        &self,
        key: &str,
        query: &str,
        part: Option<&Range<u64>>,
        limit: usize,
    ) -> Result<Vec<u8>, Missed> {
        let at = &*self.inner;
        let key = escape(key, true);
        let headers = sign::sign(
            &at.conn,
            &at.host,
            &format!("{}/{key}", at.folder),
            query,
            &[],
            Utc::now(),
        );
        let part = part.map(|r| format!("bytes={}-{}", r.start, r.end.saturating_sub(1)));
        let headers: Vec<(&str, &str)> = headers
            .iter()
            .map(|(name, value)| (*name, value.as_str()))
            .chain(part.iter().map(|part| ("range", part.as_str())))
            .collect();
        let mark = if query.is_empty() { "" } else { "?" };
        let url = format!("{}/{key}{mark}{query}", at.root);
        let request = Request {
            method: "GET",
            url: &url,
            headers: &headers,
            body: &[],
        };
        let answer = at.http.send(request, limit.max(MAX_ERROR)).await;
        let answer = answer.map_err(|e| Missed {
            why: match e.began() {
                true => format!("the download stopped: {e}"),
                false => format!("couldn't reach {}: {e}", at.host),
            },
            how: match e {
                Error::Url | Error::Refused { .. } | Error::Tls(_) | Error::Redirects => How::Ever,
                _ => How::ForNow,
            },
        })?;
        if answer.status / 100 != 2 {
            return Err(Missed {
                why: reply::refusal(answer.status, &answer.body, &at.conn.bucket),
                how: match answer.status {
                    404 => How::Gone,
                    // It is busy, or broken for a moment.
                    408 | 429 | 500.. => How::ForNow,
                    _ => How::Ever,
                },
            });
        }
        let never = |why: String| Missed {
            why,
            how: How::Ever,
        };
        if part.is_some() && answer.status != 206 {
            return Err(never(
                "the storage can't send a part of a file, so a large ZIP can't be read there; put the files in a folder instead".to_owned(),
            ));
        }
        if answer.more || answer.body.len() > limit {
            return Err(never(format!(
                "a file is bigger than the {} MB that work here",
                limit >> 20
            )));
        }
        Ok(answer.body)
    }

    /// The file `key`, or `part` of it, asked for again while the storage is
    /// away or busy; None when it isn't there any more.
    pub async fn patiently(
        &self,
        key: &str,
        part: Option<Range<u64>>,
        limit: usize,
    ) -> Result<Option<Vec<u8>>, Bad> {
        let mut pauses = AGAIN.iter();
        loop {
            let missed = match self.ask(key, "", part.as_ref(), limit).await {
                Ok(body) => return Ok(Some(body)),
                Err(missed) => missed,
            };
            match (missed.how, pauses.next()) {
                (How::Gone, _) => return Ok(None),
                (How::ForNow, Some(&secs)) => kinetio::time::sleep(Duration::from_secs(secs)).await,
                _ => return Err(format!("{} (reading {key})", missed.why)),
            }
        }
    }

    /// Up to `max` files whose names start with `prefix`, in order.
    pub async fn list(&self, prefix: &str, max: usize) -> Result<Vec<Object>, Bad> {
        bounded(self.pages(prefix, max)).await
    }

    async fn pages(&self, prefix: &str, max: usize) -> Result<Vec<Object>, Bad> {
        let mut out: Vec<Object> = Vec::new();
        let mut next = String::new();
        loop {
            let mut query = vec![("list-type", "2".to_owned()), ("prefix", prefix.to_owned())];
            let left = max.saturating_sub(out.len());
            if left < 1000 {
                query.push(("max-keys", left.to_string()));
            }
            if !next.is_empty() {
                query.push(("continuation-token", next.clone()));
            }
            let page = self
                .read("", &canonical_query(&mut query), MAX_PAGE)
                .await?;
            let page = if page.len() > 64 << 10 {
                cpus::aside(move || reply::page(&page)).await
            } else {
                reply::page(&page)
            }?;
            out.extend(page.objects);
            // One that points at itself would go on for ever.
            let last = !page.truncated || page.next.is_empty() || page.next == next;
            if last || out.len() >= max {
                out.truncate(max);
                return Ok(out);
            }
            next = page.next;
        }
    }

    /// The file `path` names, or the files in the folder it names. Empty
    /// means the whole bucket. Hidden files are left out.
    pub async fn find(&self, path: &str) -> Result<Files, Bad> {
        self.find_up_to(path, MAX_FILES).await
    }

    /// The same for a folder of up to `most` files.
    pub async fn find_up_to(&self, path: &str, most: usize) -> Result<Files, Bad> {
        bounded(self.look(path, most)).await
    }

    async fn look(&self, path: &str, most: usize) -> Result<Files, Bad> {
        let mut folder = path.trim().trim_start_matches('/').to_owned();
        if !folder.is_empty() && !folder.ends_with('/') {
            // The file itself lists first, if there is one by that name.
            let first = self.pages(&folder, 1).await?;
            if first.first().is_some_and(|o| o.key == folder) {
                return Ok(Files {
                    objects: first,
                    single: true,
                    ..Files::default()
                });
            }
            folder.push('/');
        }
        let mut objects = self.pages(&folder, most.saturating_add(1)).await?;
        if objects.len() > most {
            return Err(format!(
                "more than {most} files are there; pick a smaller folder"
            ));
        }
        objects.retain(|o| {
            !o.key.ends_with('/') && !hidden(o.key.strip_prefix(&folder).unwrap_or(&o.key))
        });
        if objects.is_empty() {
            return Err(if folder.is_empty() {
                "nothing is in the bucket".to_owned()
            } else {
                format!("nothing is in {folder} in the bucket")
            });
        }
        Ok(Files {
            prefix: folder,
            objects,
            single: false,
        })
    }

    /// Downloads a CSV, or every CSV in a folder joined into one. The files
    /// in a folder must share their header row.
    pub async fn table(&self, path: &str, limit: usize) -> Result<Vec<u8>, Bad> {
        bounded(async {
            let mut files = self.look(path, MAX_FILES).await?;
            if !files.single {
                files.objects.retain(|o| has_ext(&o.key, "csv"));
                if files.objects.is_empty() {
                    return Err(format!("there are no .csv files in {}", files.prefix));
                }
            }
            let bodies = self.download(&files, "tables", limit).await?;
            cpus::aside(move || join_tables(&files, bodies)).await
        })
        .await
    }

    /// Downloads a ZIP, or packs a folder into one the way an upload would
    /// be: names relative to the folder.
    pub async fn archive(&self, path: &str, limit: usize) -> Result<Vec<u8>, Bad> {
        bounded(async {
            let files = self.look(path, MAX_FILES).await?;
            if files.single && !files.objects.iter().all(|o| has_ext(&o.key, "zip")) {
                return Err("pick a .zip file or a folder".to_owned());
            }
            let mut bodies = self.download(&files, "files", limit).await?;
            if files.single {
                return Ok(bodies.pop().unwrap_or_default());
            }
            Ok(cpus::aside(move || pack(&files, bodies)).await)
        })
        .await
    }

    /// Fetches the files a few at a time, in order: `limit` bytes of them
    /// all together, whatever the list said they come to.
    async fn download(&self, files: &Files, what: &str, limit: usize) -> Result<Vec<Vec<u8>>, Bad> {
        let too_big = |size: u64| {
            format!(
                "the {what} come to {} MB; up to {} MB work here",
                size >> 20,
                limit >> 20
            )
        };
        if files.size() > limit as u64 {
            return Err(too_big(files.size()));
        }
        let mut out = vec![Vec::new(); files.objects.len()];
        let mut left = files.objects.iter().enumerate();
        let mut tasks = JoinSet::new();
        let mut arrived = 0_u64;
        loop {
            while tasks.len() < PARALLEL {
                let Some((i, o)) = left.next() else { break };
                let (client, key) = (self.clone(), o.key.clone());
                tasks.spawn(async move {
                    let body = client.read(&key, "", limit).await;
                    (i, body.map_err(|why| format!("{why} (reading {key})")))
                });
            }
            // Whatever still runs stops when the set goes.
            let Some(done) = tasks.join_next().await else {
                return Ok(out);
            };
            let (i, body) = done.map_err(|e| format!("the download stopped: {e}"))?;
            let body = body?;
            arrived = arrived.saturating_add(body.len() as u64);
            if arrived > limit as u64 {
                return Err(too_big(arrived));
            }
            if let Some(slot) = out.get_mut(i) {
                *slot = body;
            }
        }
    }
}

/// How storage is reached.
pub fn http_settings() -> Settings {
    Settings {
        keep: PARALLEL,
        ..Settings::new(Reach::NotMetadata, TIMEOUT)
    }
}

/// `reading`, for no longer than [`WHOLE`].
async fn bounded<T>(reading: impl std::future::Future<Output = Result<T, Bad>>) -> Result<T, Bad> {
    kinetio::time::timeout(WHOLE, reading)
        .await
        .unwrap_or_else(|_| Err("the download stopped: context deadline exceeded".to_owned()))
}

/// Whether a name, or a folder it is in, is one a computer keeps for
/// itself.
pub fn hidden(name: &str) -> bool {
    name.split('/')
        .any(|part| part.starts_with('.') || part == "__MACOSX")
}

/// Joins tables that share their header row, named as `files` lists them.
fn join_tables(files: &Files, bodies: Vec<Vec<u8>>) -> Result<Vec<u8>, Bad> {
    let mut header: Option<Vec<u8>> = None;
    let mut out: Vec<u8> = Vec::new();
    for (body, o) in bodies.into_iter().zip(&files.objects) {
        let body = body.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&body);
        let end = body.iter().position(|&b| b == b'\n');
        let (line, rest) = match end.and_then(|i| body.split_at_checked(i)) {
            Some((line, rest)) => (line, rest.get(1..).unwrap_or(&[])),
            None => (body, &[][..]),
        };
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        match &header {
            None => {
                header = Some(line.to_vec());
                out.extend_from_slice(body);
            }
            Some(first) if first == line => out.extend_from_slice(rest),
            Some(_) => {
                let first = files.objects.first().map_or("", |o| files.name(o));
                return Err(format!(
                    "{} has different columns from {first}; every table in the folder needs the same header row",
                    files.name(o)
                ));
            }
        }
        if out.last().is_some_and(|&b| b != b'\n') {
            out.push(b'\n');
        }
    }
    Ok(out)
}

/// Packs a folder's files as they are: photos are compressed already.
fn pack(files: &Files, bodies: Vec<Vec<u8>>) -> Vec<u8> {
    let mut out = zip::Writer::new();
    for (body, o) in bodies.into_iter().zip(&files.objects) {
        out.add(files.name(o), zip::STORE, &body, &body);
    }
    out.finish()
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn conn(provider: &str) -> Storage {
        Storage {
            provider: provider.into(),
            bucket: "data".into(),
            access_key_id: "k".into(),
            secret_access_key: "s".into(),
            ..Storage::default()
        }
    }

    #[test]
    fn a_bucket_of_aws_is_in_the_host_and_others_in_the_path() {
        let mut c = conn("s3");
        c.region = "eu-west-1".into();
        let at = Client::new(&c).unwrap();
        assert_eq!(at.inner.root, "https://data.s3.eu-west-1.amazonaws.com");
        assert_eq!(at.inner.host, "data.s3.eu-west-1.amazonaws.com");
        c.bucket = "my.data".into();
        let at = Client::new(&c).unwrap();
        assert_eq!(at.inner.root, "https://s3.eu-west-1.amazonaws.com/my.data");
        let mut c = conn("other");
        c.endpoint = "http://minio.local:9000/".into();
        let at = Client::new(&c).unwrap();
        assert_eq!(at.inner.root, "http://minio.local:9000/data");
        assert_eq!(at.inner.host, "minio.local:9000");
        // The port a scheme implies is left out of the Host header, so it is
        // left out of what is signed.
        c.endpoint = "https://minio.local:443".into();
        assert_eq!(Client::new(&c).unwrap().inner.host, "minio.local");
        assert!(Client::new(&conn("other")).is_err());
    }

    #[test]
    fn a_kept_connection_reads_back() {
        let mut c = conn("r2");
        c.account_id = "ABC".into();
        assert_eq!(parse(&c.json()).unwrap(), c);
        for broken in ["", "[]", "{\"bucket\":1}"] {
            assert_eq!(
                parse(broken).unwrap_err(),
                "the storage connection is damaged; connect it again"
            );
        }
    }

    #[test]
    fn packs_more_files_than_a_plain_zip_counts() {
        let files = Files {
            prefix: "p/".into(),
            objects: (0..70_000)
                .map(|i| Object {
                    key: format!("p/{i}"),
                    size: 0,
                })
                .collect(),
            single: false,
        };
        let packed = pack(&files, vec![Vec::new(); 70_000]);
        let end = packed.len() - 22;
        assert_eq!(&packed[end..end + 4], b"PK\x05\x06");
        assert_eq!(&packed[end + 10..end + 12], &[0xff, 0xff]);
        let locator = end - 20;
        assert_eq!(&packed[locator..locator + 4], b"PK\x06\x07");
        let at = u64::from_le_bytes(packed[locator + 8..locator + 16].try_into().unwrap());
        let record = &packed[usize::try_from(at).unwrap()..];
        assert_eq!(&record[..4], b"PK\x06\x06");
        assert_eq!(
            u64::from_le_bytes(record[32..40].try_into().unwrap()),
            70_000
        );
    }
}
