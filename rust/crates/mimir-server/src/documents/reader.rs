// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Reads added documents in the background, one at a time: their text, cut
//! into passages, each with an embedding.
//!
//! The files are read and split on threads that may block. What limits
//! memory is that one document is read at a time: at most 64 MB of file,
//! 32 MB of text, 50,000 passages and, for a photo, 50 million dots. Each
//! step has a limit in time too, so that the others get their turn. One that
//! brings the server down all the same is read once more at the next start
//! and then left out ([`super::tries`]).

use std::future::Future;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use mimir_docs::{split, split_said, Kind, Said};
use mimir_runtime::Purpose;
use mimir_store as tables;
use stormbreaker::driver::postgres::AsyncPgDb;

use super::index::pack;
use super::service::{MATCHES, TRANSCRIPT};
use super::store::{self, Read, MAX_PASSAGES};
use super::{photos, tries, Together};
use crate::accounts::service::Recorder;
use crate::app::{Core, Shared};
use crate::asking::{Shelf, Shelved};
use crate::background::{caught, Every, Stop};
use crate::db::Database;
use crate::files::aside;
use crate::log;
use crate::predict::media::read_photo;
use crate::predict::{Asker, Asks};

/// How many passages are embedded at a time.
const BATCH: usize = 16;
/// How long reading the text out of one file may take. Any file is read
/// within seconds unless it was made to take long.
const LONGEST_FILE: Duration = Duration::from_secs(2 * 60);
/// The most passages of one document: all its collection holds.
const MOST_PASSAGES: usize = MAX_PASSAGES as usize;
/// How long a model may take over one batch of passages or one photo,
/// loading it included. No working one comes near it; a stuck one lets the
/// other documents go on.
const LONGEST: Duration = Duration::from_secs(30 * 60);
/// The same for a whole recording, which may be hours of speech.
const LONGEST_RECORDING: Duration = Duration::from_secs(12 * 60 * 60);

/// How often the queue is looked at though nobody woke the reader: once
/// the database is back, or for what another server's reader left.
const LOOK: Duration = Duration::from_secs(30);

/// Said when the server itself failed.
const BROKE: &str = "Something went wrong on the server; add it again.";
const NO_COLLECTION: &str = "Its collection is gone.";

/// What reading documents takes on one core.
#[derive(Clone)]
pub struct Reading {
    db: Database,
    /// The data folder.
    data: String,
    record: Recorder,
    shelf: Shelf,
    asks: Rc<Asks>,
    together: Together,
}

impl Reading {
    pub fn new(c: &Core) -> Reading {
        Reading {
            db: c.db.clone(),
            data: c.shared.data.clone(),
            record: c.record.clone(),
            shelf: c.shelf.clone(),
            asks: Asks::new(c),
            together: c.shared.documents.clone(),
        }
    }
}

/// The reader as the server starts it, on a thread of its own.
pub async fn serve(shared: Shared, stop: Stop) {
    run(Reading::new(&Core::new(&shared)), stop, LOOK).await;
}

/// Reads queued documents until it is time to stop, looking every `every`
/// and whenever one is added. One cut short when the server stops is read
/// again at the next start.
pub async fn run(reading: Reading, stop: Stop, every: Duration) {
    let mut every = Every::new(every);
    let mut reader = Reader {
        with: reading,
        half_read: HalfRead::All,
    };
    while reader.work_off(&stop).await {
        if !every.beat_or(&stop, &reader.with.together.added).await {
            return;
        }
    }
}

/// The documents that read as being read though nobody reads them, to be
/// queued again.
enum HalfRead {
    /// All there are: those a process before this one left.
    All,
    /// Those whose end couldn't be written down.
    These(Vec<String>),
}

struct Reader {
    with: Reading,
    half_read: HalfRead,
}

impl Reader {
    /// Reads documents until none are queued; false when it is time to stop.
    async fn work_off(&mut self, stop: &Stop) -> bool {
        let done = self.try_work_off(stop).await;
        done.unwrap_or_else(|e| {
            log::error("documents: claim", &[("error", e.message.into())]);
            true
        })
    }

    async fn try_work_off(&mut self, stop: &Stop) -> Result<bool, kakarot::Error> {
        let Some(db) = stop.or(self.take_up()).await else {
            return Ok(false);
        };
        let db = db?;
        self.half_read = HalfRead::These(Vec::new());
        loop {
            let Some(next) = stop.or(store::claim_document(&db)).await else {
                return Ok(false);
            };
            let Some(d) = next? else { return Ok(true) };
            // Neither is cut short when it is time to stop, so that only a
            // server that went down leaves a try behind.
            let tries = self.tries_of(&d);
            tries::begin(tries.clone()).await;
            let read = stop.or(self.read(&db, &d)).await;
            tries::end(tries).await;
            match read {
                None => return Ok(false),
                Some(true) => {}
                Some(false) => {
                    self.half_read = HalfRead::These(vec![d.id]);
                    return Ok(true);
                }
            }
        }
    }

    fn tries_of(&self, d: &tables::Document) -> PathBuf {
        tries::path(&self.with.data, &d.collection_id, &d.id)
    }

    /// The database, once what was left half read is queued again, but for
    /// what the server went down with too often, which is left out.
    async fn take_up(&self) -> Result<AsyncPgDb, kakarot::Error> {
        let db = self.with.db.get().await;
        let db = db.map_err(|e| crate::auth::internal("database", e))?;
        let these = match &self.half_read {
            HalfRead::These(ids) if ids.is_empty() => return Ok(db),
            HalfRead::These(ids) => Some(ids.as_slice()),
            HalfRead::All => {
                for d in store::running_documents(&db).await? {
                    let tries = self.tries_of(&d);
                    if tries::so_far(&tries).await >= tries::MOST {
                        self.ended(&db, &d, Err(tries::LEFT_OUT.to_owned())).await?;
                        tries::end(tries).await;
                    }
                }
                None
            }
        };
        store::reset_running_documents(&db, these).await?;
        Ok(db)
    }

    /// Reads one claimed document and records how it went; false when it
    /// is to be read again, as the database failed.
    async fn read(&self, db: &AsyncPgDb, d: &tables::Document) -> bool {
        let began = Instant::now();
        let one = One {
            with: &self.with,
            db,
            d,
        };
        let done = caught("reading a document", one.passages()).await;
        let id = || ("document_id", (&d.id).into());
        let done = match done {
            Some(Ok(all)) => Ok(all),
            Some(Err(Unread::Because(why))) => Err(why),
            Some(Err(Unread::NotNow(e))) => {
                log::error("documents: read", &[id(), ("error", e.message.into())]);
                return false;
            }
            None => Err(BROKE.to_owned()),
        };
        let count = done.as_ref().ok().map(Vec::len);
        if let Err(e) = self.ended(db, d, done).await {
            log::error("documents: finish", &[id(), ("error", e.message.into())]);
            return false;
        }
        if let Some(count) = count {
            let took = format!(
                "{:?}",
                Duration::from_millis(began.elapsed().as_millis() as u64)
            );
            log::info(
                "document read",
                &[id(), ("passages", count.into()), ("took", took.into())],
            );
        }
        true
    }

    /// Records a document's passages, or why it has none.
    async fn ended(
        &self,
        db: &AsyncPgDb,
        d: &tables::Document,
        done: Result<Vec<Read>, String>,
    ) -> Result<(), kakarot::Error> {
        let failure = done.as_ref().err().cloned();
        store::finish_document(db, &d.id, done).await?;
        self.with.together.indexes.forget(&d.collection_id);
        if let Some(why) = failure {
            let id = ("document_id", (&d.id).into());
            log::warn("document not read", &[id, ("error", why.as_str().into())]);
            let team = d.team_id.as_deref().unwrap_or("");
            let record = &self.with.record;
            record
                .audit_in(team, "server", "document.failed", &d.name, &why)
                .await;
        }
        Ok(())
    }
}

/// Why a document has no passages.
enum Unread {
    /// In plain words, for whoever added it.
    Because(String),
    /// The database failed, which says nothing about the document.
    NotNow(kakarot::Error),
}

impl From<String> for Unread {
    fn from(why: String) -> Unread {
        Unread::Because(why)
    }
}

impl From<&str> for Unread {
    fn from(why: &str) -> Unread {
        Unread::Because(why.to_owned())
    }
}

impl From<kakarot::Error> for Unread {
    fn from(e: kakarot::Error) -> Unread {
        Unread::NotNow(e)
    }
}

/// A document being read.
struct One<'a> {
    with: &'a Reading,
    db: &'a AsyncPgDb,
    d: &'a tables::Document,
}

impl One<'_> {
    /// The document's passages with their embeddings, or why there are none.
    async fn passages(&self) -> Result<Vec<Read>, Unread> {
        let c = store::get_collection(self.db, &self.d.collection_id).await?;
        let c = c.ok_or(NO_COLLECTION)?;
        let model = self.model(&c.embedding_model_id).await?;
        let model = model.ok_or("The collection's embedding model is gone.")?;
        let path = store::document_path(&self.with.data, &c.id, &self.d.id);
        match Kind::named(&self.d.kind) {
            Some(Kind::Photo) => self.photo(&model, &c.id, path).await,
            Some(Kind::Audio) => {
                let said = self.hear(&c, path).await?;
                self.embed(&model, &c.id, said).await
            }
            Some(kind) => {
                let said = text_of(kind, path).await?;
                self.embed(&model, &c.id, said).await
            }
            None => Err("It couldn't be read: docread: unknown kind.".into()),
        }
    }

    /// A model by its id, whoever may use it.
    async fn model(&self, id: &str) -> kakarot::Result<Option<Rc<Shelved>>> {
        self.with.shelf.get(self.db, id).await
    }

    /// What is said in a recording, in passages that know when.
    async fn hear(&self, c: &tables::Collection, path: PathBuf) -> Result<Vec<Said>, Unread> {
        let recording = file(path).await?;
        if c.speech_model_id.is_empty() {
            return Err("The collection has no model that writes down recordings; choose one in its settings and add it again.".into());
        }
        let m = self.model(&c.speech_model_id).await?.ok_or("The model that writes down the collection's recordings is gone; choose another in its settings and add it again.")?;
        let asks = &self.with.asks;
        asks.check_media(&m.row, TRANSCRIPT)
            .map_err(|e| e.message)?;
        let listening = asks.listen(Asker::Server, &m, recording, "", false);
        let done = in_time(LONGEST_RECORDING, listening).await;
        let done = done.map_err(|why| format!("It couldn't be written down: {why}"))?;
        let said = done.heard.segments.into_iter().map(|s| Said {
            start: s.start,
            end: s.end,
            text: s.text,
        });
        let said = split_said(&said.collect::<Vec<_>>(), MOST_PASSAGES);
        Ok(said.ok_or_else(too_many)?)
    }

    /// The passages with their embeddings, a batch at a time.
    async fn embed(
        &self,
        model: &Shelved,
        collection: &str,
        said: Vec<Said>,
    ) -> Result<Vec<Read>, Unread> {
        if said.is_empty() {
            return Err("Nothing is said in it.".into());
        }
        let n = said.len();
        let there = store::count_passages(self.db, collection).await?;
        if there.saturating_add(n as u64) > MAX_PASSAGES {
            return Err(format!("Its {n} passages would take the collection past {MAX_PASSAGES}; make another collection for more.").into());
        }
        let mut out = Vec::with_capacity(n);
        let mut left = said.into_iter();
        loop {
            let batch: Vec<Said> = left.by_ref().take(BATCH).collect();
            if batch.is_empty() {
                return Ok(out);
            }
            let texts = batch.iter().map(|s| s.text.clone()).collect();
            let asks = &self.with.asks;
            let embedding = asks.embed(Asker::Server, model, texts, Purpose::Document);
            let made = in_time(LONGEST, embedding).await;
            let made = made.map_err(|why| format!("Its passages couldn't be embedded: {why}"))?;
            out.extend(batch.into_iter().zip(made.vectors).map(|(s, v)| Read {
                text: s.text,
                vector: pack(&v),
                start: s.start,
                end: s.end,
            }));
        }
    }

    /// A photo's passage: its embedding, and its name as its text, so its
    /// words can be found too. Keeps a thumbnail to show it by.
    async fn photo(
        &self,
        model: &Shelved,
        collection: &str,
        path: PathBuf,
    ) -> Result<Vec<Read>, Unread> {
        let data = file(path).await?;
        let asks = &self.with.asks;
        asks.check_media(&model.row, MATCHES)
            .map_err(|e| e.message)?;
        let made = aside(move || {
            let photo = read_photo(&data)?;
            let thumbnail = photos::thumbnail(&photo);
            Some((photo, thumbnail))
        });
        let (photo, thumbnail) = made.await.ok_or(
            "It isn't a JPG, PNG or GIF photo of at most 50 megapixels that the server can read.",
        )?;
        if store::count_passages(self.db, collection).await? >= MAX_PASSAGES {
            return Err(format!("The collection holds {MAX_PASSAGES} photos, the most it can; make another collection for more.").into());
        }
        let looking = photos::embed_photo(asks, model, photo);
        let vector = in_time(LONGEST, looking).await;
        let vector = vector.map_err(|why| format!("It couldn't be looked at: {why}"))?;
        let at = store::thumbnail_path(&self.with.data, collection, &self.d.id);
        if let Err(e) = store::save_thumbnail(at, thumbnail).await {
            let id = ("document_id", (&self.d.id).into());
            log::warn(
                "documents: thumbnail",
                &[id, ("error", e.to_string().into())],
            );
        }
        Ok(vec![Read {
            text: photos::words(&self.d.name),
            vector: pack(&vector),
            ..Read::default()
        }])
    }
}

/// What a model comes to within `limit`, or why it doesn't.
async fn in_time<T>(
    limit: Duration,
    work: impl Future<Output = kakarot::Result<T>>,
) -> Result<T, String> {
    match kinetio::time::timeout(limit, work).await {
        Ok(done) => done.map_err(|e| e.message),
        Err(_) => Err("The request ended before the model finished.".to_owned()),
    }
}

const NO_FILE: &str = "Its file is gone.";

async fn file(path: PathBuf) -> Result<Vec<u8>, String> {
    crate::files::read(path)
        .await
        .map_err(|_| NO_FILE.to_owned())
}

/// Has a thread end what it reads once nobody waits for it.
struct Gone(Arc<AtomicBool>);

impl Drop for Gone {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

/// The passages of a written document's file. Nothing can stop the thread
/// that reads it from outside, so it looks now and then whether to end:
/// when it has taken too long or this is dropped.
async fn text_of(kind: Kind, path: PathBuf) -> Result<Vec<Said>, String> {
    let gone = Gone(Arc::default());
    let told = gone.0.clone();
    aside(move || {
        let began = Instant::now();
        let stop = || told.load(Ordering::Relaxed) || began.elapsed() > LONGEST_FILE;
        read_text(kind, path, &stop)
    })
    .await
}

/// The same until `stop` says so. Blocks.
fn read_text(kind: Kind, path: PathBuf, stop: &dyn Fn() -> bool) -> Result<Vec<Said>, String> {
    let data = std::fs::read(path).map_err(|_| NO_FILE)?;
    let text = mimir_docs::read(kind, &data, stop);
    let text = text.map_err(|e| format!("It couldn't be read: {e}."))?;
    drop(data);
    let all = split(&text, kind, MOST_PASSAGES).ok_or_else(too_many)?;
    let said = all.into_iter().map(|text| Said {
        start: 0.0,
        end: 0.0,
        text,
    });
    Ok(said.collect())
}

/// Said of a document that no collection has room for.
fn too_many() -> String {
    format!("It has more than {MAX_PASSAGES} passages, the most a collection holds; split it into smaller files and add those to more than one collection.")
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn a_file_ends_when_told_and_with_too_many_passages() {
        let at = std::env::temp_dir().join(format!("mimir-read-text-{}", std::process::id()));
        let read = |text: &str, stop: bool| {
            std::fs::write(&at, text).unwrap();
            read_text(Kind::Markdown, at.clone(), &|| stop)
        };
        let said = read("# Hours\n\nFrom nine to six.", false).unwrap();
        assert_eq!(said.len(), 1);
        assert_eq!(said.first().unwrap().text, "# Hours\n\nFrom nine to six.");
        assert_eq!(
            read("# Hours\n\nFrom nine to six.", true).unwrap_err(),
            "It couldn't be read: it takes too long; split it into smaller files and add those."
        );
        let some = "# A\n\nB\n\n".repeat(MOST_PASSAGES);
        assert_eq!(read(&some, false).unwrap().len(), MOST_PASSAGES);
        assert_eq!(
            read(&(some + "# A\n\nB"), false).unwrap_err(),
            "It has more than 50000 passages, the most a collection holds; split it into smaller files and add those to more than one collection."
        );
        std::fs::remove_file(&at).unwrap();
        assert_eq!(
            read_text(Kind::Text, at, &|| false).unwrap_err(),
            "Its file is gone."
        );
    }
}
