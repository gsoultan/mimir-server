// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! A large model in two steps, as internal/api/uploads.go has it: POST
//! /api/uploads writes the file to disk as it arrives and answers with an
//! id, and `CreateModel` then names that id in place of the file's bytes.
//! Neither step holds the file in memory. Every core shares the list of
//! uploads waiting to be used.

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime};

use kakarot::{Code, Error, Result};
use kinetio_http::stream::BodyReader;
use kinetio_http::{Request, StatusCode};

use super::reply::Reply;
use crate::auth::{internal, rate_limited, Principal};
use crate::background::Stop;
use crate::settings::gojson::Obj;
use crate::uploads::patience;

/// How long an upload waits to be used before it is removed. Go's
/// `uploadTTL`.
pub const KEPT_FOR: Duration = Duration::from_secs(60 * 60);

/// How often uploads that waited too long are removed.
const SWEEP_EVERY: Duration = Duration::from_secs(60);

/// How many unused uploads one caller may have at once, so uploads nobody
/// uses can't fill the disk. Go's `maxWaiting`.
const MAX_WAITING: usize = 4;

/// How much of an upload is held before it is written. Go's `uploadBuffer`.
const PIECE: usize = 1 << 20;

/// How the names of files being written start. Go's `tempPrefix`.
const PREFIX: &str = ".upload-";

/// How old a file being written must be to be one a stopped server left.
/// Go's `staleTemp`.
pub const STALE: Duration = Duration::from_secs(6 * 60 * 60);

/// A file waiting to be used, or taken to be. It is removed when dropped,
/// unless it was moved away.
#[derive(Debug)]
pub struct Upload {
    pub path: PathBuf,
    pub size: u64,
}

impl Drop for Upload {
    fn drop(&mut self) {
        // Gone already when it was moved into place.
        let _ = std::fs::remove_file(&self.path);
    }
}

struct Waiting {
    upload: Upload,
    owner: String,
    since: Instant,
}

/// The uploads waiting to be used.
pub struct Uploads {
    /// The folder the models are in: uploads are written beside them, so
    /// that one is moved into place rather than copied.
    dir: PathBuf,
    /// The largest file taken.
    most: u64,
    waiting: Mutex<HashMap<String, Waiting>>,
}

/// Who sent an upload: an API key, or a person signed in. Go's `uploader`.
pub fn uploader(p: &Principal) -> String {
    match &p.key {
        Some(key) => format!("key {}", key.id),
        None => format!("user {}", p.user.id),
    }
}

/// Go's `megabytes`: a size for people: 256 MB, 2 GB.
pub(super) fn megabytes(n: u64) -> String {
    if n >= 1 << 30 && n.is_multiple_of(1 << 30) {
        return format!("{} GB", n >> 30);
    }
    format!("{} MB", n >> 20)
}

impl Uploads {
    /// The uploads of up to `most` bytes for the server whose data folder
    /// is `data`.
    pub fn new(data: &str, most: u64) -> Arc<Uploads> {
        Arc::new(Uploads {
            dir: Path::new(data).join("models"),
            most,
            waiting: Mutex::default(),
        })
    }

    fn waiting(&self) -> std::sync::MutexGuard<'_, HashMap<String, Waiting>> {
        self.waiting.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Keeps `upload` for `owner` and returns its id; `None` when they have
    /// too many waiting.
    fn add(&self, upload: Upload, owner: String) -> Result<Option<String>> {
        let mut b = [0u8; 16];
        getrandom::fill(&mut b).map_err(|e| internal("upload id", e))?;
        let id: String = b.iter().map(|b| format!("{b:02x}")).collect();
        let mut waiting = self.waiting();
        let theirs = waiting
            .values()
            .filter(|w| w.owner == owner && w.since.elapsed() < KEPT_FOR);
        if theirs.count() >= MAX_WAITING {
            return Ok(None);
        }
        let since = Instant::now();
        waiting.insert(
            id.clone(),
            Waiting {
                upload,
                owner,
                since,
            },
        );
        Ok(Some(id))
    }

    /// Hands the upload `id` to its owner, once; nobody else can take it.
    pub fn take(&self, id: &str, owner: &str) -> Option<Upload> {
        let mut waiting = self.waiting();
        waiting
            .get(id)
            .filter(|w| w.owner == owner && w.since.elapsed() < KEPT_FOR)?;
        waiting.remove(id).map(|w| w.upload)
    }

    /// The largest file taken.
    pub fn most(&self) -> u64 {
        self.most
    }

    /// Removes the uploads that have waited for `age`.
    pub fn sweep(&self, age: Duration) {
        let mut old = Vec::new();
        self.waiting().retain(|_, w| {
            if w.since.elapsed() < age {
                return true;
            }
            let path = std::mem::take(&mut w.upload.path);
            old.push(Upload {
                path,
                size: w.upload.size,
            });
            false
        });
        // The files are removed here, with the list free again.
        drop(old);
    }

    /// Removes the uploads nobody used, until `stop`.
    pub async fn run(self: Arc<Self>, stop: Stop) {
        let mut every = crate::background::Every::new(SWEEP_EVERY);
        while every.beat(&stop).await {
            self.sweep(KEPT_FOR);
        }
    }

    /// Go's `UploadHandler`: the body of `req` written to disk.
    pub async fn receive(
        &self,
        req: &Request<'_>,
        body: BodyReader,
        p: &Principal,
    ) -> Result<Reply> {
        let over = || {
            Error::new(
                rate_limited(),
                format!(
                    "This file is larger than the {} this server takes. An owner can raise the limit with -max-model-mb.",
                    megabytes(self.most)
                ),
            )
        };
        let said = req
            .header("content-length")
            .and_then(|v| v.trim().parse::<u64>().ok());
        if said.is_some_and(|n| n > self.most) {
            return Err(over());
        }
        let limit = patience(said.unwrap_or(self.most));
        let stopped = || {
            Error::new(
                Code::INVALID,
                "The upload stopped before the whole file arrived. Try again.",
            )
        };
        let (file, mut upload) = self.create().await.map_err(|e| internal("upload", e))?;
        upload.size = match kinetio::time::timeout(limit, self.write(&file, body)).await {
            Ok(Ok(Some(n))) => n,
            Ok(Ok(None)) => return Err(over()),
            Ok(Err(Broken::Disk(e))) => return Err(internal("write upload", e)),
            Ok(Err(Broken::Caller)) | Err(_) => return Err(stopped()),
        };
        if upload.size == 0 {
            return Err(Error::new(Code::INVALID, "The model file is empty."));
        }
        drop(file);
        let size = upload.size;
        let Some(id) = self.add(upload, uploader(p))? else {
            return Err(Error::new(
                rate_limited(),
                format!("You have {MAX_WAITING} uploads waiting to be added as models. Add them, or wait an hour for them to expire."),
            ));
        };
        let size = i64::try_from(size).unwrap_or(i64::MAX);
        Ok(Reply::json(
            StatusCode::OK,
            Obj::new().str("upload", &id).int("size", size).end(),
        ))
    }

    /// A new file beside the models, that only this server reads.
    async fn create(&self) -> io::Result<(kinetio::fs::File, Upload)> {
        let name = format!("{PREFIX}{}", uuid::Uuid::new_v4().simple());
        let path = self.dir.join(name);
        let file = kinetio::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)
            .await?;
        Ok((file, Upload { path, size: 0 }))
    }

    /// Writes a body as it arrives and returns its size; `None` once it is
    /// too large.
    async fn write(
        &self,
        file: &kinetio::fs::File,
        mut body: BodyReader,
    ) -> std::result::Result<Option<u64>, Broken> {
        let mut piece: Vec<u8> = Vec::with_capacity(PIECE);
        let mut size = 0u64;
        loop {
            let n = body.read(&mut piece).await.map_err(|_| Broken::Caller)?;
            if size + piece.len() as u64 > self.most {
                return Ok(None);
            }
            if piece.len() >= PIECE || (n == 0 && !piece.is_empty()) {
                let len = piece.len() as u64;
                let (wrote, back) = file.write_all_at(piece, size).await;
                wrote.map_err(Broken::Disk)?;
                size += len;
                piece = back;
                piece.clear();
            }
            if n == 0 {
                return Ok(Some(size));
            }
        }
    }
}

/// Why an upload wasn't written.
enum Broken {
    Caller,
    Disk(io::Error),
}

/// Go's `removeStale`: removes the files a server that stopped left half
/// written in `dir`. Only old ones go, so that a file another server
/// sharing the folder is writing stays.
pub fn remove_stale(dir: &Path, age: Duration) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let old = |e: &std::fs::DirEntry| {
        let changed = e.metadata().and_then(|m| m.modified()).ok()?;
        SystemTime::now().duration_since(changed).ok()
    };
    for e in entries.flatten() {
        let ours = e.file_name().to_string_lossy().starts_with(PREFIX);
        if ours && old(&e).is_some_and(|t| t > age) {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;

    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("mimir-{name}-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("models")).unwrap();
        dir
    }

    fn upload(dir: &Path, name: &str) -> Upload {
        let path = dir.join("models").join(name);
        std::fs::write(&path, "weights").unwrap();
        Upload { path, size: 7 }
    }

    #[test]
    fn an_upload_is_its_owner_s_once() {
        let dir = folder("uploads");
        let all = Uploads::new(dir.to_str().unwrap(), 100);
        let id = all
            .add(upload(&dir, "a"), "user 1".into())
            .unwrap()
            .unwrap();
        assert_eq!(id.len(), 32);
        assert!(all.take(&id, "user 2").is_none());
        let taken = all.take(&id, "user 1").unwrap();
        assert!(taken.path.exists());
        assert!(all.take(&id, "user 1").is_none());
        let path = taken.path.clone();
        drop(taken);
        assert!(!path.exists());
        // Four each wait at once; the fifth's file goes.
        for i in 0..4 {
            let u = upload(&dir, &format!("b{i}"));
            assert!(all.add(u, "user 1".into()).unwrap().is_some());
        }
        assert!(all
            .add(upload(&dir, "c"), "user 1".into())
            .unwrap()
            .is_none());
        assert!(!dir.join("models/c").exists());
        assert!(all
            .add(upload(&dir, "d"), "key 1".into())
            .unwrap()
            .is_some());
        all.sweep(KEPT_FOR);
        assert!(dir.join("models/b0").exists());
        all.sweep(Duration::ZERO);
        assert_eq!(std::fs::read_dir(dir.join("models")).unwrap().count(), 0);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn half_written_files_of_a_stopped_server_go() {
        let dir = folder("stale").join("models");
        std::fs::write(dir.join(".upload-1"), "x").unwrap();
        std::fs::write(dir.join("m.mim"), "x").unwrap();
        remove_stale(&dir, STALE);
        assert!(dir.join(".upload-1").exists());
        std::thread::sleep(Duration::from_millis(5));
        remove_stale(&dir, Duration::ZERO);
        assert!(!dir.join(".upload-1").exists() && dir.join("m.mim").exists());
        std::fs::remove_dir_all(dir.parent().unwrap()).unwrap();
    }

    #[test]
    fn sizes_are_worded_as_go_does() {
        assert_eq!(megabytes(256 << 20), "256 MB");
        assert_eq!(megabytes(2 << 30), "2 GB");
        assert_eq!(megabytes((1 << 30) + (1 << 20)), "1025 MB");
    }
}
