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
//! 32 MB of text, 50,000 passages and, for a photo, 50 million dots. None is
//! begun while memory is critical. Each step has a limit in time too, so that
//! the others get their turn. One that brings the server down all the same is
//! read once more at the next start and then left out ([`super::tries`]).
//!
//! A document that can't be read now for a reason of the server's own, as its
//! model can't be loaded for want of memory, waits for that a while where it
//! is, then goes back in the queue and is tried again later. The others are
//! read meanwhile. Only what is about the document ends it, or an hour of
//! this.

use std::collections::HashMap;
use std::future::Future;
use std::io::{self, ErrorKind};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use kakarot::Code;
use mimir_docs::{split, split_said, Kind, Said};
use mimir_runtime::Purpose;
use mimir_store as tables;
use stormbreaker::driver::postgres::AsyncPgDb;

use super::index::pack;
use super::service::{MATCHES, TRANSCRIPT};
use super::store::{self, Later, Read, MAX_PASSAGES};
use super::{photos, tries, Together};
use crate::accounts::service::Recorder;
use crate::app::{Core, Shared};
use crate::asking::{Shelf, Shelved};
use crate::auth::rate_limited;
use crate::background::{caught, Every, Stop};
use crate::db::Database;
use crate::files::aside;
use crate::log;
use crate::memguard::{Guard, Level};
use crate::predict::media::read_photo;
use crate::predict::{Asker, Asks, TOO_BIG};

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

/// How often the queue is looked at though nobody woke the reader: for once
/// the database answers or memory is free again, and for what another
/// server's reader left.
const LOOK: Duration = Duration::from_secs(30);
/// How often in a row a document is tried while the server is short of what
/// reading it takes. After the first it waits for one look, then for twice as
/// many each time, up to [`LONGEST_WAIT`], which comes to an hour. As none is
/// begun while memory is critical, one it is short for each time takes the
/// memory itself.
const MOST_TRIES: u32 = 10;
const LONGEST_WAIT: u32 = 20;
/// The most documents that wait beside the others. Once there are more, what
/// the server is short of is short for all, and a look ends at the next one.
const MOST_WAITING: usize = 100;
/// One that wasn't tried for so long since it was to be is gone.
const FORGET_AFTER: Duration = Duration::from_secs(24 * 60 * 60);

/// How long a document being read waits for a model where it is, at least and
/// at most: as long as what was made of it until then took, as that would be
/// lost. What the document's own file took is given back within seconds.
const PATIENCE: (Duration, Duration) = (Duration::from_secs(60), Duration::from_secs(60 * 60));
/// How long it lets go by before it asks for the model again.
const AGAIN: Duration = Duration::from_secs(1);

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
    memory: Guard,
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
            memory: c.shared.memory.clone(),
        }
    }
}

/// The reader as the server starts it, on a thread of its own.
pub async fn serve(shared: Shared, stop: Stop) {
    run(Reading::new(&Core::new(&shared)), stop, LOOK, PATIENCE).await;
}

/// Reads queued documents until it is time to stop, looking every `every`
/// and whenever one is added. One that the server is short of a model for
/// waits for it at least and at most for `patience` before the next is read.
/// One cut short when the server stops is read again at the next start.
pub async fn run(reading: Reading, stop: Stop, every: Duration, patience: (Duration, Duration)) {
    let mut reader = Reader {
        with: reading,
        half_read: HalfRead::All,
        waits: Waits::new(every, Instant::now()),
        patience,
    };
    let mut every = Every::new(every);
    while reader.work_off(&stop).await {
        let added = &reader.with.together.added;
        if !every.beat_or(&stop, added).await {
            return;
        }
    }
}

/// The documents that read as being read though nobody reads them, to be
/// queued again.
enum HalfRead {
    /// All there are: those a process before this one left.
    All,
    /// Those that couldn't be put back in the queue.
    These(Vec<String>),
}

struct Reader {
    with: Reading,
    half_read: HalfRead,
    waits: Waits,
    patience: (Duration, Duration),
}

/// The documents that wait for the server to have what reading them takes,
/// while the others are read.
struct Waits {
    /// When the reader began, and the time from one look to the next. It
    /// waits by the number of looks there were, not by the clock: a try takes
    /// its time too, and so would have every wait last a look longer.
    began: Instant,
    look: Duration,
    /// How often each was tried in a row, and the look at which it is to be
    /// again.
    documents: HashMap<String, (u32, u32)>,
    /// The collections they are in, and the look at which others of these
    /// are to be read. Those need the same models, so there is at most one in
    /// vain at a look.
    collections: HashMap<String, u32>,
}

impl Waits {
    fn new(look: Duration, now: Instant) -> Waits {
        Waits {
            began: now,
            look: look.max(Duration::from_millis(1)),
            documents: HashMap::new(),
            collections: HashMap::new(),
        }
    }

    /// How many looks there were. Those someone woke the reader for don't
    /// count.
    fn looks(&self, now: Instant) -> u32 {
        let passed = now.saturating_duration_since(self.began);
        let looks = passed.as_nanos() / self.look.as_nanos();
        u32::try_from(looks).unwrap_or(u32::MAX)
    }

    /// Counts a try in vain of a document, and says whether it may wait once
    /// more.
    fn more(&mut self, collection: &str, document: &str, now: Instant) -> bool {
        let looks = self.looks(now);
        let others = looks.saturating_add(1);
        self.collections.insert(collection.to_owned(), others);
        let found = self.documents.entry(document.to_owned());
        let (tries, next) = found.or_default();
        let wait = 2u32.saturating_pow(*tries).min(LONGEST_WAIT);
        *next = looks.saturating_add(wait);
        *tries = tries.saturating_add(1);
        *tries < MOST_TRIES
    }

    /// The server had what this one takes, or it is given up.
    fn ended(&mut self, document: &str) {
        self.documents.remove(document);
    }

    /// Those whose time hasn't come.
    fn later(&mut self, now: Instant) -> Later {
        let (looks, look) = (self.looks(now), self.look);
        self.collections.retain(|_, next| *next > looks);
        let all = &mut self.documents;
        all.retain(|_, (_, next)| look.saturating_mul(looks.saturating_sub(*next)) < FORGET_AFTER);
        let waiting = all.iter().filter(|(_, (_, next))| *next > looks);
        Later {
            documents: waiting.map(|(id, _)| id.clone()).collect(),
            collections: self.collections.keys().cloned().collect(),
        }
    }
}

/// What became of a document that was claimed.
#[derive(Clone, Copy, PartialEq)]
enum Outcome {
    /// It has its passages, or why there are none.
    Ended,
    /// It was read, but how it ended couldn't be written down.
    Unwritten,
    /// It couldn't be read now, as the server was short of something, which
    /// others may not need.
    Short,
    /// The database failed, which the others need as well.
    NotNow,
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
        // Reading one takes memory, and so does loading its model.
        while self.with.memory.level() < Level::Critical {
            let later = self.waits.later(Instant::now());
            let many = later.documents.len() >= MOST_WAITING;
            let Some(next) = stop.or(store::claim_document(&db, later)).await else {
                return Ok(false);
            };
            let Some(d) = next? else { return Ok(true) };
            // Neither is cut short when it is time to stop, so that only a
            // server that went down leaves a try behind.
            let tries = self.tries_of(&d);
            let before = tries::begin(tries.clone()).await;
            let read = stop.or(self.read(&db, &d)).await;
            if matches!(read, Some(Outcome::NotNow | Outcome::Short)) {
                tries::take_back(tries, before).await;
            } else {
                tries::end(tries).await;
            }
            match read {
                None => return Ok(false),
                Some(Outcome::Ended) => self.waits.ended(&d.id),
                Some(Outcome::Short) => {
                    if !self.put_back(&db, d.id, stop).await || many {
                        return Ok(true);
                    }
                }
                Some(Outcome::Unwritten | Outcome::NotNow) => {
                    self.put_back(&db, d.id, stop).await;
                    return Ok(true);
                }
            }
        }
        Ok(true)
    }

    /// Queues a document again that reads as being read: now or, should the
    /// database not answer, at the next look. Whether it is queued.
    async fn put_back(&mut self, db: &AsyncPgDb, id: String, stop: &Stop) -> bool {
        let id = vec![id];
        let queued = stop.or(store::reset_running_documents(db, Some(&id))).await;
        let queued = matches!(queued, Some(Ok(_)));
        if !queued {
            self.half_read = HalfRead::These(id);
        }
        queued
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

    /// Reads one claimed document and records how it went.
    async fn read(&mut self, db: &AsyncPgDb, d: &tables::Document) -> Outcome {
        let began = Instant::now();
        let one = One {
            with: &self.with,
            db,
            d,
            began,
            patience: self.patience,
        };
        let done = caught("reading a document", one.passages()).await;
        let id = || ("document_id", (&d.id).into());
        let done = match done {
            Some(Ok(all)) => Ok(all),
            Some(Err(Unread::Because(why))) => Err(why),
            Some(Err(Unread::NotNow(e))) => {
                log::error("documents: read", &[id(), ("error", e.message.into())]);
                return Outcome::NotNow;
            }
            Some(Err(Unread::Short(why)))
                if self.waits.more(&d.collection_id, &d.id, Instant::now()) =>
            {
                log::warn("document waits", &[id(), ("error", why.into())]);
                return Outcome::Short;
            }
            Some(Err(Unread::Short(why))) => Err(why),
            None => Err(BROKE.to_owned()),
        };
        let count = done.as_ref().ok().map(Vec::len);
        if let Err(e) = self.ended(db, d, done).await {
            log::error("documents: finish", &[id(), ("error", e.message.into())]);
            return Outcome::Unwritten;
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
        Outcome::Ended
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
        let Some(why) = failure else {
            self.with.together.indexes.ended(&d.collection_id);
            return Ok(());
        };
        let id = ("document_id", (&d.id).into());
        log::warn("document not read", &[id, ("error", why.as_str().into())]);
        let team = d.team_id.as_deref().unwrap_or("");
        let record = &self.with.record;
        record
            .audit_in(team, "server", "document.failed", &d.name, &why)
            .await;
        Ok(())
    }
}

/// Why a document has no passages.
enum Unread {
    /// In plain words, for whoever added it.
    Because(String),
    /// The database failed, which says nothing about the document.
    NotNow(kakarot::Error),
    /// The server is short of something for now, such as memory for its
    /// model. The words are for whoever added it, should that not pass.
    Short(String),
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
    began: Instant,
    patience: (Duration, Duration),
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
        let done = done.map_err(|e| self.unmade("It couldn't be written down", &e))?;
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
            let texts: Vec<String> = batch.iter().map(|s| s.text.clone()).collect();
            let asks = &self.with.asks;
            let embedding = || asks.embed(Asker::Server, model, texts.clone(), Purpose::Document);
            let what = "Its passages couldn't be embedded";
            let made = self.made(what, embedding).await?;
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
        let looking = || photos::embed_photo(asks, model, photo.clone());
        let vector = self.made("It couldn't be looked at", looking).await?;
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

    /// What a model makes of a part of the document, or else `what`. Should
    /// the server be short of memory for the model, it is asked again and
    /// again for as long as this one may wait.
    async fn made<T, W>(&self, what: &str, work: impl Fn() -> W) -> Result<T, Unread>
    where
        W: Future<Output = kakarot::Result<T>>,
    {
        let (least, most) = self.patience;
        let mut until = None;
        loop {
            let why = match in_time(LONGEST, work()).await {
                Ok(made) => return Ok(made),
                Err(e) => self.unmade(what, &e),
            };
            let now = Instant::now();
            let until = *until.get_or_insert(now + self.began.elapsed().clamp(least, most));
            if !matches!(why, Unread::Short(_)) || now >= until {
                return Err(why);
            }
            kinetio::time::sleep(AGAIN).await;
        }
    }

    /// Why a model made nothing of the document: `what` couldn't be done,
    /// and what the model said.
    fn unmade(&self, what: &str, e: &kakarot::Error) -> Unread {
        let why = format!("{what}: {}", e.message);
        if is_short(e, self.with.memory.level()) {
            Unread::Short(why)
        } else {
            Unread::Because(why)
        }
    }
}

/// Whether a model wasn't asked because the server is short of memory or
/// has too much to do, which passes. A model that needs more memory than the
/// server ever gives one doesn't get it later either, unless memory is
/// critical, when it gives less.
fn is_short(e: &kakarot::Error, memory: Level) -> bool {
    let too_big = e.message.starts_with(TOO_BIG) && memory < Level::Critical;
    e.code == Code::UNAVAILABLE || e.code == rate_limited() && !too_big
}

/// What a model comes to within `limit`, or why it doesn't.
async fn in_time<T>(
    limit: Duration,
    work: impl Future<Output = kakarot::Result<T>>,
) -> kakarot::Result<T> {
    let late = |_| {
        Err(kakarot::Error::new(
            Code::TIMEOUT,
            "The request ended before the model finished.",
        ))
    };
    let done = kinetio::time::timeout(limit, work).await;
    done.unwrap_or_else(late)
}

const NO_FILE: &str = "Its file is gone.";

async fn file(path: PathBuf) -> Result<Vec<u8>, Unread> {
    crate::files::read(path).await.map_err(no_file)
}

/// Why there is nothing to read: the file is gone, or the server can't open
/// it now, as when it has too many others open.
fn no_file(e: io::Error) -> Unread {
    if e.kind() == ErrorKind::NotFound {
        return NO_FILE.into();
    }
    Unread::Short(format!("The server can't read its file right now ({e}). Ask whoever looks after the server to check its disk, then add it again."))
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
async fn text_of(kind: Kind, path: PathBuf) -> Result<Vec<Said>, Unread> {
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
fn read_text(kind: Kind, path: PathBuf, stop: &dyn Fn() -> bool) -> Result<Vec<Said>, Unread> {
    let data = std::fs::read(path).map_err(no_file)?;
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

    /// What is said of a document that couldn't be read, and whether it
    /// waits.
    fn told(why: Unread) -> (String, bool) {
        match why {
            Unread::Because(why) => (why, false),
            Unread::Short(why) => (why, true),
            Unread::NotNow(e) => (e.message, true),
        }
    }

    #[test]
    fn a_file_ends_when_told_and_with_too_many_passages() {
        let at = std::env::temp_dir().join(format!("mimir-read-text-{}", std::process::id()));
        let read = |text: &str, stop: bool| {
            std::fs::write(&at, text).unwrap();
            read_text(Kind::Markdown, at.clone(), &|| stop).map_err(|e| told(e).0)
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
        let gone = ("Its file is gone.".to_owned(), false);
        let read = |at: &PathBuf| read_text(Kind::Text, at.clone(), &|| false).map_err(told);
        assert_eq!(read(&at).unwrap_err(), gone);
        let read_whole = |at: &PathBuf| kinetio::block_on(file(at.clone())).map_err(told);
        assert_eq!(read_whole(&at).unwrap_err(), gone);
        // One that is there but can't be read now isn't gone.
        std::fs::create_dir(&at).unwrap();
        for (why, waits) in [read(&at).unwrap_err(), read_whole(&at).unwrap_err()] {
            assert!(waits);
            assert!(why.starts_with("The server can't read its file right now ("));
        }
        std::fs::remove_dir(&at).unwrap();
    }

    #[test]
    fn a_document_waits_for_what_passes_alone() {
        let short = |code, why: &str, memory| is_short(&kakarot::Error::new(code, why), memory);
        let low = "The server is low on memory right now.";
        for memory in [Level::Ok, Level::High, Level::Critical] {
            assert!(short(Code::UNAVAILABLE, low, memory));
            assert!(short(rate_limited(), "Too many questions wait.", memory));
            for code in [
                Code::INVALID,
                Code::INTERNAL,
                Code::NOT_FOUND,
                Code::TIMEOUT,
                Code::CANCELED,
            ] {
                assert!(!short(code, low, memory), "{code:?}");
            }
        }
        // A model that is too large is so tomorrow, unless it was given less
        // than usual.
        let large = format!("{TOO_BIG}: it takes 9 GB");
        assert!(!short(rate_limited(), &large, Level::Ok));
        assert!(!short(rate_limited(), &large, Level::High));
        assert!(short(rate_limited(), &large, Level::Critical));
    }

    #[test]
    fn a_document_waits_for_an_hour_and_the_others_for_a_look() {
        let began = Instant::now();
        let mut waits = Waits::new(LOOK, began);
        // Each look comes a little late, and a try takes its time.
        let look = |n: u32| began + LOOK * n + Duration::from_millis(3);
        let took = Duration::from_secs(20);
        let mut n = 0;
        for tries in 1..=MOST_TRIES {
            let later = waits.later(look(n));
            assert!(later.documents.is_empty() && later.collections.is_empty());
            assert_eq!(waits.more("shop", "a", look(n) + took), tries < MOST_TRIES);
            let later = waits.later(look(n) + took);
            assert_eq!(
                (later.documents, later.collections),
                (vec!["a".into()], vec!["shop".into()])
            );
            // The others of its collection are read from the next look on,
            // and this one after twice as many as the last time.
            let wait = [1, 2, 4, 8, 16, 20, 20, 20, 20, 20][tries as usize - 1];
            assert!(waits.later(look(n + 1)).collections.is_empty());
            if wait > 1 {
                assert_eq!(waits.later(look(n + wait - 1)).documents, ["a"]);
            }
            if tries < MOST_TRIES {
                n += wait;
            }
        }
        let waited = (look(n) - began).as_secs();
        assert!((55 * 60..=60 * 60).contains(&waited), "{waited} s");
        // Another one has as long, and so has this one once it was read.
        assert!(waits.more("shop", "b", look(n)));
        waits.ended("a");
        assert!(waits.more("shop", "a", look(n)));
        // What was deleted while it waited isn't kept in mind for good.
        waits.later(look(n) + FORGET_AFTER + LOOK * LONGEST_WAIT);
        assert!(waits.documents.is_empty());
    }
}
