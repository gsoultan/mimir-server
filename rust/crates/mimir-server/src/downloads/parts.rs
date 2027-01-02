// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! A large file in parts, so that one that breaks off goes on from where it
//! was: tus 1.0.0 (<https://tus.io/protocols/resumable-upload>), an open
//! protocol that other programs speak too, with its creation, expiration and
//! termination.
//!
//! | Call | Asks or says | Answer |
//! | --- | --- | --- |
//! | `POST /api/uploads` | `Upload-Length` | 201 with its `Location` |
//! | `PATCH /api/uploads/{id}` | `Upload-Offset`, and the next bytes | 204 with the new `Upload-Offset` |
//! | `HEAD /api/uploads/{id}` | | 200 with the `Upload-Offset` to go on from |
//! | `DELETE /api/uploads/{id}` | | 204 |
//!
//! What came so far is a file beside the models, and its name says how large
//! it is going to be and whose it is. Nothing else is kept of an upload, so a
//! server that was started again goes on with it, and so does another one that
//! shares the data folder.

use std::collections::HashMap;
use std::fs::{File, OpenOptions, TryLockError};
use std::io;
use std::path::{Path, PathBuf};
use std::pin::pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime};

use chrono::{DateTime, Utc};
use kakarot::{Code, Error, Result};
use kinetio::future::{select, Either};
use kinetio_http::stream::BodyReader;
use kinetio_http::{Method, Request, StatusCode};
use mimir_cluster::{Stop, Why};
use sha2::{Digest, Sha256};

use super::reply::{refuse, Body, Reply, Shape, HTTP_DATE};
use super::upload::{megabytes, passed_over, Upload, MAX_WAITING, PIECE, PREFIX, STALE};
use crate::auth::{failed_precondition, internal, rate_limited};
use crate::files;
use crate::uploads::patience;

/// An upload that got nothing for this long makes way for a new one of the
/// same person, who has as many as they may.
const IDLE: Duration = Duration::from_secs(60 * 60);

/// How long a part waits for the one before it to let go of the file.
const LETTING_GO: Duration = Duration::from_secs(5);

/// The version of the protocol.
const VERSION: &str = "1.0.0";

/// What the content of a part is.
const CONTENT: &str = "application/offset+octet-stream";

// Statuses the HTTP library doesn't name.
const UNSUPPORTED_MEDIA_TYPE: u16 = 415;
const LOCKED: u16 = 423;
const PRECONDITION_FAILED: u16 = 412;

/// Whether a call to /api/uploads starts a file that comes in parts.
pub fn starts(req: &Request<'_>) -> bool {
    req.header("tus-resumable").is_some() || req.header("upload-length").is_some()
}

/// How large the upload called `id` is going to be: an id is 32 letters that
/// nobody can guess, and that.
fn size_in(id: &str) -> Option<u64> {
    let (name, size) = id.split_once('-')?;
    let hex = |b: u8| matches!(b, b'0'..=b'9' | b'a'..=b'f');
    if name.len() != 32 || !name.bytes().all(hex) {
        return None;
    }
    let n: u64 = size.parse().ok()?;
    // One way to write it only, since it is part of a file's name.
    (n.to_string() == size).then_some(n)
}

/// What the files of `owner` are marked with.
pub(super) fn mark(owner: &str) -> String {
    let sum = Sha256::digest(owner.as_bytes());
    sum.iter().take(16).map(|b| format!("{b:02x}")).collect()
}

/// A random name for an upload.
pub(super) fn name() -> Result<String> {
    let mut b = [0u8; 16];
    getrandom::fill(&mut b).map_err(|e| internal("upload id", e))?;
    Ok(b.iter().map(|b| format!("{b:02x}")).collect())
}

/// The files that come in parts.
pub struct Parts {
    /// The folder the models are in.
    dir: PathBuf,
    /// The largest file taken.
    most: u64,
    writing: Arc<Writing>,
}

impl Parts {
    pub fn new(dir: &Path, most: u64) -> Parts {
        Parts {
            dir: dir.to_owned(),
            most,
            writing: Arc::default(),
        }
    }

    fn path(&self, id: &str, owner: &str) -> PathBuf {
        self.dir.join(format!("{PREFIX}{id}-{}", mark(owner)))
    }

    /// The answer to a call about the upload `id`, or to one that starts an
    /// upload when that is empty.
    pub async fn answer(
        &self,
        req: &Request<'_>,
        mut body: BodyReader,
        owner: &str,
        id: &str,
    ) -> Reply {
        let mut reply = if req.header("tus-resumable") == Some(VERSION) {
            let answer = match req.method() {
                Method::Post => self.start(req, owner).await,
                Method::Patch => self.take_in(req, body, owner, id).await,
                Method::Delete => self.end(owner, id).await,
                _ => self.look(owner, id).await,
            };
            answer.unwrap_or_else(|e| refuse(&e, Shape::Plain))
        } else {
            let mut reply = no(
                PRECONDITION_FAILED,
                "failed_precondition",
                "This server takes files in parts as tus 1.0.0 says. Send Tus-Resumable: 1.0.0.",
            );
            reply.headers.push(("tus-version", VERSION.to_owned()));
            passed_over(&mut body).await;
            reply
        };
        reply.headers.push(("tus-resumable", VERSION.to_owned()));
        reply
    }

    /// Makes room for a file of `Upload-Length` bytes.
    async fn start(&self, req: &Request<'_>, owner: &str) -> Result<Reply> {
        let size: u64 = req
            .header("upload-length")
            .and_then(|v| v.trim().parse().ok())
            .ok_or_else(|| {
                Error::new(Code::INVALID, "Say how large the file is in Upload-Length.")
            })?;
        if size == 0 {
            return Err(Error::new(Code::INVALID, "The file is empty."));
        }
        if size > self.most {
            return Err(Error::new(
                rate_limited(),
                format!("This file is larger than the {} this server takes. An owner can raise the limit with -max-model-mb.", megabytes(self.most)),
            ));
        }
        let id = format!("{}-{size}", name()?);
        let (dir, path, mark) = (self.dir.clone(), self.path(&id, owner), mark(owner));
        let made = files::aside(move || {
            if !fits(&dir, size) {
                return Err(Error::new(
                    failed_precondition(),
                    "The server's disk has too little room for this file.",
                ));
            }
            let may = has_room(&dir, &mark);
            may.and_then(|may| match may {
                true => mimir_os::files::new_private(&path).map(|_| true),
                false => Ok(false),
            })
            .map_err(|e| internal("upload", e))
        });
        if !made.await? {
            return Err(Error::new(
                rate_limited(),
                format!("You have {MAX_WAITING} uploads on their way. Finish or stop one of them, or wait an hour."),
            ));
        }
        let mut reply = done(StatusCode::CREATED);
        reply
            .headers
            .push(("location", format!("/api/uploads/{id}")));
        expires(&mut reply, SystemTime::now());
        Ok(reply)
    }

    /// How much of it came.
    async fn look(&self, owner: &str, id: &str) -> Result<Reply> {
        let size = size_in(id).ok_or_else(gone)?;
        let found = kinetio::fs::metadata(self.path(id, owner)).await;
        let meta = found.map_err(missing)?;
        let mut reply = done(StatusCode::OK);
        reply.headers.push(("upload-length", size.to_string()));
        reply
            .headers
            .push(("upload-offset", meta.len().to_string()));
        expires(
            &mut reply,
            meta.modified().unwrap_or_else(|_| SystemTime::now()),
        );
        Ok(reply)
    }

    /// Writes the next bytes of it, to the end also when the caller is gone:
    /// what came of a part that breaks off stays.
    async fn take_in(
        &self,
        req: &Request<'_>,
        mut body: BodyReader,
        owner: &str,
        id: &str,
    ) -> Result<Reply> {
        let size = size_in(id).ok_or_else(gone)?;
        let path = self.path(id, owner);
        let part = Part::of(req, size);
        let turn = part.is_ok().then(|| self.turn(&path));
        files::to_its_end(PIECE, async move {
            let answer = match (part, turn) {
                (Ok(part), Some(turn)) => part.write(path, &mut body, &turn.stop).await,
                (Err(refused), _) => Ok(refused),
                (Ok(_), None) => Err(gone()),
            };
            if !matches!(&answer, Ok(reply) if reply.status == StatusCode::NO_CONTENT) {
                passed_over(&mut body).await;
            }
            answer
        })
        .await
    }

    /// Throws it away.
    async fn end(&self, owner: &str, id: &str) -> Result<Reply> {
        size_in(id).ok_or_else(gone)?;
        let path = self.path(id, owner);
        // Whatever is being written to it goes with it.
        drop(self.turn(&path));
        let removed = files::aside(move || std::fs::remove_file(path)).await;
        removed.map_err(missing)?;
        Ok(done(StatusCode::NO_CONTENT))
    }

    /// Keeps the file at `path`, all of which is here, for `owner` and gives
    /// it an id, as if they had sent it.
    ///
    /// # Errors
    /// When the disk can't.
    pub async fn keep(&self, path: PathBuf, owner: &str) -> Result<String> {
        let (name, dir, mark) = (name()?, self.dir.clone(), mark(owner));
        let kept = files::aside(move || {
            let id = format!("{name}-{}", std::fs::metadata(&path)?.len());
            std::fs::rename(&path, dir.join(format!("{PREFIX}{id}-{mark}")))?;
            io::Result::Ok(id)
        });
        kept.await.map_err(|e| internal("upload", e))
    }

    /// Takes the file `id` from `owner`, once all of it is here.
    ///
    /// # Errors
    /// Why it can't be used.
    pub async fn take(&self, id: &str, owner: &str) -> Result<Upload> {
        let to = self.dir.join(format!("{PREFIX}{}", name()?));
        let size = size_in(id).ok_or_else(used)?;
        let path = self.whole(id, owner, Some(to)).await?;
        Ok(Upload { path, size })
    }

    /// Where the file `id` of `owner` is, once all of it is here.
    ///
    /// # Errors
    /// Why it can't be used.
    pub async fn find(&self, id: &str, owner: &str) -> Result<PathBuf> {
        self.whole(id, owner, None).await
    }

    /// Where the file is once all of it is here, moved `to` where it says so.
    async fn whole(&self, id: &str, owner: &str, to: Option<PathBuf>) -> Result<PathBuf> {
        let size = size_in(id).ok_or_else(used)?;
        let path = self.path(id, owner);
        let found = files::aside(move || {
            let file = OpenOptions::new().read(true).write(true).open(&path)?;
            // Nobody writes to it from here on: a part starts where the file
            // ends, and this one has its end.
            if file.try_lock().is_err() || file.metadata()?.len() != size {
                return Ok(None);
            }
            // It is as new as one that came whole, so that it isn't cleared
            // away while it is read.
            file.set_modified(SystemTime::now())?;
            let Some(to) = to else {
                return Ok(Some(path));
            };
            std::fs::rename(&path, &to)?;
            Ok(Some(to))
        });
        match found.await {
            Ok(Some(path)) => Ok(path),
            Ok(None) => Err(Error::new(
                Code::INVALID,
                "Not all of that file has arrived yet. Send the rest of it first.",
            )),
            Err(e) if gone_already(&e) => Err(used()),
            Err(e) => Err(internal("upload", e)),
        }
    }

    /// The writing of the file at `path` from here on. Who wrote to it before
    /// is told to let go: a connection that was lost without a word looks as
    /// if more were to come.
    fn turn(&self, path: &Path) -> Turn {
        let stop = Stop::new();
        if let Some(before) = all(&self.writing).insert(path.to_owned(), stop.clone()) {
            before.stop(Why::Asked);
        }
        Turn {
            writing: self.writing.clone(),
            path: path.to_owned(),
            stop,
        }
    }
}

/// A part as its call describes it.
struct Part {
    /// Where in the file it starts.
    from: u64,
    /// How large the file is going to be.
    size: u64,
    /// How large the part says it is.
    said: Option<u64>,
}

impl Part {
    /// The part that `req` sends, or what to answer instead.
    fn of(req: &Request<'_>, size: u64) -> std::result::Result<Part, Reply> {
        let number = |name| req.header(name).and_then(|v| v.trim().parse::<u64>().ok());
        if req.header("content-type").map(str::trim) != Some(CONTENT) {
            let words = format!("Send a part as {CONTENT}.");
            return Err(no(UNSUPPORTED_MEDIA_TYPE, "invalid_argument", &words));
        }
        let Some(from) = number("upload-offset") else {
            let words = "Say where in the file this part goes in Upload-Offset.";
            return Err(no(400, "invalid_argument", words));
        };
        let said = number("content-length");
        Ok(Part { from, size, said })
    }

    async fn write(self, path: PathBuf, body: &mut BodyReader, stop: &Stop) -> Result<Reply> {
        let Some(file) = open(path).await? else {
            return Ok(no(
                LOCKED,
                "unavailable",
                "Another part of this file is still coming in. Try again in a moment.",
            ));
        };
        let file = kinetio::fs::File::from(file);
        let meta = file.metadata().await;
        let here = meta.map_err(|e| internal("upload", e))?.len();
        if self.from != here {
            let words = format!("The next part of this file starts at byte {here}.");
            let mut reply = no(409, "failed_precondition", &words);
            reply.headers.push(("upload-offset", here.to_string()));
            return Ok(reply);
        }
        let most = self.size.saturating_sub(here);
        let until = Instant::now() + patience(self.said.unwrap_or(most));
        let (here, came) = append(&file, body, (here, self.size), stop, until).await;
        if here > self.from {
            // The answer says that they are kept.
            let kept = file.sync_data().await;
            kept.map_err(|e| internal("write upload", e))?;
        }
        match came {
            Ok(()) => {
                let mut reply = done(StatusCode::NO_CONTENT);
                reply.headers.push(("upload-offset", here.to_string()));
                expires(&mut reply, SystemTime::now());
                Ok(reply)
            }
            Err(Broken::TooLong) => Err(Error::new(
                rate_limited(),
                format!(
                    "This part goes past the {} bytes the file was to have.",
                    self.size
                ),
            )),
            Err(Broken::Caller) => Err(Error::new(
                Code::INVALID,
                "The part stopped before all of it arrived. Ask how much did, and go on from there.",
            )),
            Err(Broken::Disk(e)) => Err(internal("write upload", e)),
        }
    }
}

/// The parts being written, to tell to let go.
type Writing = Mutex<HashMap<PathBuf, Stop>>;

fn all(writing: &Writing) -> std::sync::MutexGuard<'_, HashMap<PathBuf, Stop>> {
    writing.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Who writes to an upload.
struct Turn {
    writing: Arc<Writing>,
    path: PathBuf,
    stop: Stop,
}

impl Drop for Turn {
    fn drop(&mut self) {
        let mut writing = all(&self.writing);
        // One that was told to let go isn't the one there any more.
        if self.stop.asked().is_none() {
            writing.remove(&self.path);
        }
    }
}

/// Why no more of a part was written.
enum Broken {
    Caller,
    TooLong,
    Disk(io::Error),
}

/// Writes the bytes that come to `file`, which has the first of these many and
/// is to have the second. Says how many it has then, and whether the part came
/// to its end.
async fn append(
    file: &kinetio::fs::File,
    body: &mut BodyReader,
    (mut here, size): (u64, u64),
    stop: &Stop,
    until: Instant,
) -> (u64, std::result::Result<(), Broken>) {
    let mut piece: Vec<u8> = Vec::with_capacity(PIECE);
    loop {
        let left = until.saturating_duration_since(Instant::now());
        let more = kinetio::time::timeout(left, body.read(&mut piece));
        let more = match select(pin!(stop.wait()), pin!(more)).await {
            Either::Right(Ok(Ok(n))) => Some(n > 0),
            _ => None,
        };
        if here + piece.len() as u64 > size {
            return (here, Err(Broken::TooLong));
        }
        if piece.len() >= PIECE || (more != Some(true) && !piece.is_empty()) {
            let len = piece.len() as u64;
            let (wrote, back) = file.write_all_at(piece, here).await;
            if let Err(e) = wrote {
                return (here, Err(Broken::Disk(e)));
            }
            here += len;
            piece = back;
            piece.clear();
        }
        match more {
            Some(true) => {}
            Some(false) => return (here, Ok(())),
            None => return (here, Err(Broken::Caller)),
        }
    }
}

/// The file of an upload to write to, with nobody else writing; `None` when
/// somebody else won't let go of it.
async fn open(path: PathBuf) -> Result<Option<File>> {
    let opened = files::aside(move || {
        let file = OpenOptions::new().read(true).write(true).open(path)?;
        let until = Instant::now() + LETTING_GO;
        loop {
            match file.try_lock() {
                Ok(()) => return Ok(Some(file)),
                Err(TryLockError::Error(e)) => return Err(e),
                Err(TryLockError::WouldBlock) if Instant::now() > until => return Ok(None),
                Err(TryLockError::WouldBlock) => std::thread::sleep(Duration::from_millis(20)),
            }
        }
    });
    opened.await.map_err(missing)
}

/// Whether the disk `dir` is on has room for a file of `size` bytes. One that
/// can't be asked may have it.
pub(super) fn fits(dir: &Path, size: u64) -> bool {
    mimir_os::machine::disk(dir).is_none_or(|disk| disk.free >= size)
}

/// Whether someone whose files are marked `mark` may start another one. When
/// they have as many as they may, the one that waits longest goes, if it got
/// nothing for a while.
fn has_room(dir: &Path, mark: &str) -> io::Result<bool> {
    let mut theirs = Vec::new();
    for entry in std::fs::read_dir(dir)?.flatten() {
        let name = entry.file_name();
        let ours = name.to_str().and_then(|n| n.strip_prefix(PREFIX));
        let id = ours.and_then(|n| n.strip_suffix(mark)?.strip_suffix('-'));
        if id.and_then(size_in).is_some() {
            let since = entry.metadata().and_then(|m| m.modified());
            theirs.push((since.unwrap_or_else(|_| SystemTime::now()), entry.path()));
        }
    }
    if theirs.len() < MAX_WAITING {
        return Ok(true);
    }
    let Some((since, path)) = theirs.into_iter().min() else {
        return Ok(true);
    };
    if since.elapsed().is_ok_and(|waited| waited > IDLE) {
        std::fs::remove_file(path)?;
        return Ok(true);
    }
    Ok(false)
}

fn gone() -> Error {
    Error::new(
        Code::NOT_FOUND,
        "That upload isn't here any more. Send the file again.",
    )
}

fn used() -> Error {
    Error::new(Code::INVALID, "That upload isn't here any more: an upload can be used once, within an hour of sending it. Send the file again.")
}

fn gone_already(e: &io::Error) -> bool {
    e.kind() == io::ErrorKind::NotFound
}

fn missing(e: io::Error) -> Error {
    if gone_already(&e) {
        gone()
    } else {
        internal("upload", e)
    }
}

/// An answer that is all in its headers.
fn done(status: StatusCode) -> Reply {
    let mut reply = Reply::new(status, "", Body::Whole(Vec::new()));
    reply.headers.retain(|(name, _)| *name != "content-type");
    reply
}

/// A refusal with a status of its own.
fn no(status: u16, code: &'static str, words: &str) -> Reply {
    let e = Error::new(Code::INVALID, words);
    let mut reply = refuse(&e, Shape::Plain);
    reply.status = StatusCode::from_u16(status).unwrap_or(reply.status);
    let said = crate::settings::gojson::Obj::new()
        .str("code", code)
        .str("message", words)
        .end();
    reply.body = Body::Whole(format!("{said}\n").into_bytes());
    reply
}

/// Says until when an upload that last got something at `since` waits.
fn expires(reply: &mut Reply, since: SystemTime) {
    let until: DateTime<Utc> = (since + STALE).into();
    let until = until.format(HTTP_DATE).to_string();
    reply.headers.push(("upload-expires", until));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_the_disk_has_no_room_for_is_known() {
        let dir = std::env::temp_dir();
        assert!(fits(&dir, 1));
        assert_eq!(fits(&dir, u64::MAX), !cfg!(target_os = "linux"));
        assert!(fits(Path::new("/no such folder"), u64::MAX));
    }
}
