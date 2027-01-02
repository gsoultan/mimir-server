// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What is kept of the files the server fetches by itself, such as many
//! gigabytes of photos from storage: the file as it grows, and a note of how
//! far it is. Both are beside the uploads, so that another server that shares
//! the data folder can tell, and they are cleared away as uploads are.
//!
//! The note is written every second. One that wasn't for a while is of a server
//! that was stopped. A fetch whose note is gone is to end.

use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime};

use kakarot::{Code, Error, Result};
use serde::{Deserialize, Serialize};

use super::parts::{fits, mark, name};
use super::upload::PREFIX;
use crate::auth::{failed_precondition, internal, rate_limited};
use crate::files;

/// How often a note is written.
pub const BEAT: Duration = Duration::from_secs(1);

/// A note that got no older word than this is of a fetch that goes on.
const ALIVE: Duration = Duration::from_secs(60);

/// How many files the server fetches at once.
const MOST: usize = 4;

/// How long a note is, so that one written over another leaves nothing of it.
const LONG: usize = 4 << 10;

/// How much of what went wrong is kept.
const MAX_WORDS: usize = 1000;

/// How far a fetch is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    #[default]
    Looking,
    Reading,
    Checking,
    Done,
    Failed,
}

impl State {
    fn goes_on(self) -> bool {
        !matches!(self, State::Done | State::Failed)
    }
}

/// What is known of a fetch.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Note {
    pub state: State,
    pub files: u64,
    pub bytes: u64,
    pub files_read: u64,
    pub bytes_read: u64,
    /// Files there was no room for, and those that couldn't be used.
    pub left_out: u64,
    pub skipped: u64,
    /// The longest side photos were given; 0 for as they were.
    pub side: usize,
    pub error: String,
    /// The upload it became, or the dataset.
    pub upload: String,
    pub dataset: String,
    /// What the dataset is to be called, and its kind.
    pub name: String,
    pub kind: i32,
}

/// The fetches of one person.
#[derive(Clone, Debug)]
pub struct Fetches {
    dir: PathBuf,
    mark: String,
}

/// A fetch's own files.
#[derive(Clone, Debug)]
pub struct Place {
    pub id: String,
    note: PathBuf,
    /// How many notes were asked for, and which of them is the last that was
    /// written. One may be late, and then says less than what is there.
    asked: Arc<AtomicU64>,
    wrote: Arc<Mutex<u64>>,
    /// Where what it fetches goes.
    pub file: PathBuf,
}

/// A fetch as it was last heard of.
struct Seen {
    id: String,
    note: Note,
    /// How long ago it was heard of.
    ago: Duration,
}

impl Seen {
    fn goes_on(&self) -> bool {
        self.note.state.goes_on() && self.ago < ALIVE
    }
}

fn gone() -> Error {
    Error::new(
        Code::NOT_FOUND,
        "That isn't being read from storage any more. Start it again.",
    )
}

impl Fetches {
    /// Those of `owner`, in the folder uploads are in.
    pub(super) fn new(dir: &Path, owner: &str) -> Fetches {
        Fetches {
            dir: dir.to_owned(),
            mark: mark(owner),
        }
    }

    fn place(&self, id: &str) -> Place {
        let path = |what| self.dir.join(format!("{PREFIX}{id}-{what}-{}", self.mark));
        Place {
            id: id.to_owned(),
            note: path(NOTE),
            asked: Arc::default(),
            wrote: Arc::default(),
            file: path("fetched"),
        }
    }

    /// The same when `id` is one: part of a file's name.
    fn known(&self, id: &str) -> Result<Place> {
        let hex = |b: u8| matches!(b, b'0'..=b'9' | b'a'..=b'f');
        match id.len() == 32 && id.bytes().all(hex) {
            true => Ok(self.place(id)),
            false => Err(gone()),
        }
    }

    /// Starts one that takes up to `bytes` on the disk, with its first note.
    ///
    /// # Errors
    /// When this person, or the server, fetches enough already, or the disk is
    /// full.
    pub async fn start(&self, bytes: u64, note: &Note) -> Result<Place> {
        let place = self.place(&name()?);
        let (all, new, note) = (self.clone(), place.clone(), note.clone());
        let started = files::aside(move || {
            let mut on = 0;
            for (seen, theirs) in all.all()? {
                if seen.goes_on() {
                    on += 1;
                    if theirs {
                        return Ok(Err("You are reading files from storage already. Wait for them, or stop that first."));
                    }
                }
            }
            if on >= MOST {
                return Ok(Err("The server is reading enough from storage for now. Try again once some of it is done."));
            }
            if !fits(&all.dir, bytes) {
                return Ok(Err("full"));
            }
            write(&mimir_os::files::new_private(&new.note)?, &note)?;
            io::Result::Ok(Ok(()))
        });
        match started.await.map_err(|e| internal("fetch", e))? {
            Ok(()) => Ok(place),
            Err("full") => Err(Error::new(
                failed_precondition(),
                "The server's disk has too little room for these files.",
            )),
            Err(busy) => Err(Error::new(rate_limited(), busy)),
        }
    }

    /// All fetches there is a note of, and whether each is this person's.
    fn all(&self) -> io::Result<Vec<(Seen, bool)>> {
        let mut out = Vec::new();
        for entry in std::fs::read_dir(&self.dir)?.flatten() {
            let name = entry.file_name();
            let named = name.to_str().and_then(|n| n.strip_prefix(PREFIX));
            let Some((id, rest)) = named.and_then(|n| n.split_once('-')) else {
                continue;
            };
            let Some(mark) = rest.strip_prefix(NOTE).and_then(|r| r.strip_prefix('-')) else {
                continue;
            };
            // One that goes meanwhile is no more.
            if let Ok(seen) = look(id, &entry.path()) {
                out.push((seen, mark == self.mark));
            }
        }
        Ok(out)
    }

    /// The fetch `id`, or this person's last one when that is empty; None when
    /// there is none.
    pub async fn find(&self, id: &str) -> Result<Option<(String, Note)>> {
        let found = if id.is_empty() {
            let all = self.clone();
            let theirs = files::aside(move || all.all()).await;
            let theirs = theirs.map_err(|e| internal("fetch", e))?;
            let theirs = theirs.into_iter().filter(|(_, theirs)| *theirs);
            theirs.map(|(seen, _)| seen).min_by_key(|seen| seen.ago)
        } else {
            let (id, place) = (id.to_owned(), self.known(id)?);
            let seen = files::aside(move || look(&id, &place.note)).await;
            Some(seen.map_err(missing)?)
        };
        let Some(mut seen) = found else {
            return Ok(None);
        };
        if seen.note.state.goes_on() && !seen.goes_on() {
            seen.note.state = State::Failed;
            seen.note.error =
                "The server was stopped while it read these files. Start again.".to_owned();
        }
        Ok(Some((seen.id, seen.note)))
    }

    /// Ends the fetch `id`, and throws away what it has so far.
    ///
    /// # Errors
    /// When there is none.
    pub async fn stop(&self, id: &str) -> Result<()> {
        let place = self.known(id)?;
        let removed = files::aside(move || {
            std::fs::remove_file(&place.note)?;
            // Whoever fetches it lets go within a beat. Where a file that is
            // open can't be removed, they remove it.
            let _ = std::fs::remove_file(&place.file);
            io::Result::Ok(())
        });
        removed.await.map_err(missing)
    }
}

/// What a note's file is called, beside who it is of.
const NOTE: &str = "fetch";

fn missing(e: io::Error) -> Error {
    match e.kind() {
        io::ErrorKind::NotFound => gone(),
        _ => internal("fetch", e),
    }
}

/// Reads the note at `path`. One that is written at that moment is read again.
fn look(id: &str, path: &Path) -> io::Result<Seen> {
    let mut tries = 0;
    loop {
        let changed = std::fs::metadata(path)?.modified()?;
        match serde_json::from_slice(&std::fs::read(path)?) {
            Ok(note) => {
                return Ok(Seen {
                    id: id.to_owned(),
                    note,
                    ago: SystemTime::now()
                        .duration_since(changed)
                        .unwrap_or_default(),
                })
            }
            Err(e) if tries == 5 => return Err(e.into()),
            Err(_) => std::thread::sleep(Duration::from_millis(5)),
        }
        tries += 1;
    }
}

/// Writes a note in one go over the last one.
fn write(mut file: &File, note: &Note) -> io::Result<()> {
    let mut words = serde_json::to_vec(note)?;
    words.resize(words.len().max(LONG), b' ');
    file.write_all(&words)
}

impl Place {
    /// Keeps how far it is; false when it is to end.
    ///
    /// # Errors
    /// When the disk can't take it.
    pub async fn note(&self, note: &Note) -> io::Result<bool> {
        let (path, mut note) = (self.note.clone(), note.clone());
        if let Some((end, _)) = note.error.char_indices().nth(MAX_WORDS) {
            note.error.truncate(end);
        }
        let n = self.asked.fetch_add(1, Ordering::Relaxed) + 1;
        let wrote = self.wrote.clone();
        files::aside(move || {
            let mut wrote = wrote.lock().unwrap_or_else(PoisonError::into_inner);
            if *wrote > n {
                return Ok(true);
            }
            *wrote = n;
            // Never made anew: one that is gone says that somebody stopped it.
            match OpenOptions::new().write(true).open(path) {
                Ok(file) => write(&file, &note).map(|()| true),
                Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
                Err(e) => Err(e),
            }
        })
        .await
    }

    /// Throws away what was fetched, which may be gone already.
    pub async fn clear(&self) {
        let _ = files::remove([self.file.clone()]).await;
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("mimir-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn age(place: &Place, by: Duration) {
        let file = OpenOptions::new().write(true).open(&place.note).unwrap();
        file.set_modified(SystemTime::now() - by).unwrap();
    }

    #[test]
    fn a_fetch_is_followed_and_stopped_by_who_started_it() {
        let dir = folder("fetches");
        kinetio::block_on(async move {
            let (ann, bob) = (Fetches::new(&dir, "user a"), Fetches::new(&dir, "user b"));
            assert_eq!(ann.find("").await.unwrap(), None);
            let place = ann.start(1, &Note::default()).await.unwrap();
            let busy = ann.start(1, &Note::default()).await.unwrap_err();
            assert!(busy.message.starts_with("You are reading"), "{busy:?}");
            let mut note = Note {
                state: State::Reading,
                files: 7,
                error: "é".repeat(5000),
                ..Note::default()
            };
            assert!(place.note(&note).await.unwrap());
            let (id, kept) = ann.find(&place.id).await.unwrap().unwrap();
            assert_eq!((&id, kept.files), (&place.id, 7));
            assert_eq!(kept.error.chars().count(), MAX_WORDS);
            assert_eq!(ann.find("").await.unwrap().unwrap().0, id);
            assert_eq!(bob.find("").await.unwrap(), None);
            for other in [&id, "", "../x", &"g".repeat(32)] {
                assert!(bob.stop(other).await.is_err());
            }
            // A shorter note leaves nothing of a longer one.
            note.error.clear();
            assert!(place.note(&note).await.unwrap());
            assert_eq!(ann.find(&id).await.unwrap().unwrap().1, note);
            // One that is late doesn't undo a later one.
            *place.wrote.lock().unwrap() += 10;
            assert!(place.note(&Note::default()).await.unwrap());
            assert_eq!(ann.find(&id).await.unwrap().unwrap().1, note);
            *place.wrote.lock().unwrap() -= 10;
            std::fs::write(&place.file, "zip").unwrap();
            ann.stop(&id).await.unwrap();
            assert!(!place.file.exists());
            assert!(!place.note(&note).await.unwrap(), "it is to end");
            assert_eq!(
                ann.find(&id).await.unwrap_err().message,
                "That isn't being read from storage any more. Start it again."
            );
            std::fs::remove_dir_all(&dir).unwrap();
        });
    }

    #[test]
    fn what_a_stopped_server_fetched_doesn_t_go_on() {
        let dir = folder("fetches-stopped");
        kinetio::block_on(async move {
            let ann = Fetches::new(&dir, "user a");
            let place = ann.start(1, &Note::default()).await.unwrap();
            age(&place, ALIVE + BEAT);
            let (_, note) = ann.find(&place.id).await.unwrap().unwrap();
            assert_eq!(note.state, State::Failed);
            assert!(note.error.starts_with("The server was stopped"));
            // It is in nobody's way, and the last one is the one found.
            let next = ann.start(1, &Note::default()).await.unwrap();
            assert_eq!(ann.find("").await.unwrap().unwrap().0, next.id);
            assert!(next
                .note(&Note {
                    state: State::Done,
                    ..Note::default()
                })
                .await
                .unwrap());
            age(&next, ALIVE + BEAT);
            assert_eq!(
                ann.find(&next.id).await.unwrap().unwrap().1.state,
                State::Done
            );
            for who in 0..MOST {
                let other = Fetches::new(&dir, &format!("user {who}"));
                other.start(1, &Note::default()).await.unwrap();
            }
            let busy = ann.start(1, &Note::default()).await.unwrap_err();
            assert!(busy.message.starts_with("The server is"), "{busy:?}");
            std::fs::remove_dir_all(&dir).unwrap();
        });
    }
}
