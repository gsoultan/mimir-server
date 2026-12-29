// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Reads added documents in the background, one at a time: their text, cut
//! into passages, each with an embedding (`RunDocuments` in internal/api's
//! documents.go, and collection_media.go for recordings and photos).
//!
//! The files are read and split on threads that may block. What limits
//! memory is that one document is read at a time: at most 64 MB of file,
//! 32 MB of text, 50,000 passages and, for a photo, 50 million dots.

use std::future::Future;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use mimir_docs::{split, split_said, Kind, Said};
use mimir_runtime::Purpose;
use mimir_store as tables;
use stormbreaker::driver::postgres::AsyncPgDb;

use super::index::pack;
use super::service::{MATCHES, TRANSCRIPT};
use super::store::{self, Read, MAX_PASSAGES};
use super::{photos, Together};
use crate::accounts::service::Recorder;
use crate::app::{Core, Shared};
use crate::asking::{Shelf, Shelved};
use crate::background::{caught, Every, Stop};
use crate::db::Database;
use crate::files::aside;
use crate::log;
use crate::predict::media::read_photo;
use crate::predict::{Asker, Asks};

/// How many passages are embedded at a time: Go's `embedBatch`.
const BATCH: usize = 16;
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
    loop {
        if stop.or(reader.work_off()).await.is_none() {
            return;
        }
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
    /// Reads documents until none are queued.
    async fn work_off(&mut self) {
        if let Err(e) = self.try_work_off().await {
            log::error("documents: claim", &[("error", e.message.into())]);
        }
    }

    async fn try_work_off(&mut self) -> Result<(), kakarot::Error> {
        let db = self.with.db.get().await;
        let db = db.map_err(|e| crate::auth::internal("database", e))?;
        match &self.half_read {
            HalfRead::All => store::reset_running_documents(&db, None).await?,
            HalfRead::These(ids) if ids.is_empty() => {}
            HalfRead::These(ids) => store::reset_running_documents(&db, Some(ids)).await?,
        }
        self.half_read = HalfRead::These(Vec::new());
        while let Some(d) = store::claim_document(&db).await? {
            if !self.read(&db, &d).await {
                self.half_read = HalfRead::These(vec![d.id]);
                break;
            }
        }
        Ok(())
    }

    /// Reads one claimed document and records how it went; false when that
    /// couldn't be recorded. Go's `readDocument`.
    async fn read(&self, db: &AsyncPgDb, d: &tables::Document) -> bool {
        let began = Instant::now();
        let one = One {
            with: &self.with,
            db,
            d,
        };
        let done = caught("reading a document", one.passages()).await;
        let done = done.unwrap_or_else(|| Err(BROKE.to_owned()));
        let (count, failure) = match &done {
            Ok(read) => (read.len(), None),
            Err(why) => (0, Some(why.clone())),
        };
        let id = || ("document_id", (&d.id).into());
        if let Err(e) = store::finish_document(db, &d.id, done).await {
            log::error("documents: finish", &[id(), ("error", e.message.into())]);
            return false;
        }
        self.with.together.indexes.forget(&d.collection_id);
        let Some(why) = failure else {
            let took = format!(
                "{:?}",
                Duration::from_millis(began.elapsed().as_millis() as u64)
            );
            log::info(
                "document read",
                &[id(), ("passages", count.into()), ("took", took.into())],
            );
            return true;
        };
        log::warn("document not read", &[id(), ("error", why.as_str().into())]);
        let team = d.team_id.as_deref().unwrap_or("");
        let record = &self.with.record;
        record
            .audit_in(team, "server", "document.failed", &d.name, &why)
            .await;
        true
    }
}

/// A document being read.
struct One<'a> {
    with: &'a Reading,
    db: &'a AsyncPgDb,
    d: &'a tables::Document,
}

impl One<'_> {
    /// The document's passages with their embeddings, or in plain words why
    /// there are none. Go's `read1`.
    async fn passages(&self) -> Result<Vec<Read>, String> {
        let c = store::get_collection(self.db, &self.d.collection_id).await;
        let c = c.ok().flatten().ok_or(NO_COLLECTION)?;
        let model = self.model(&c.embedding_model_id).await;
        let model = model.ok_or("The collection's embedding model is gone.")?;
        let path = store::document_path(&self.with.data, &c.id, &self.d.id);
        match Kind::named(&self.d.kind) {
            Some(Kind::Photo) => self.photo(&model, &c.id, path).await,
            Some(Kind::Audio) => {
                let said = self.hear(&c, path).await?;
                self.embed(&model, &c.id, said).await
            }
            Some(kind) => {
                let said = aside(move || read_text(kind, path)).await?;
                self.embed(&model, &c.id, said).await
            }
            None => Err("It couldn't be read: docread: unknown kind.".to_owned()),
        }
    }

    /// A model by its id, whoever may use it.
    async fn model(&self, id: &str) -> Option<Rc<Shelved>> {
        self.with.shelf.get(self.db, id).await.ok().flatten()
    }

    /// What is said in a recording, in passages that know when. Go's
    /// `hear`.
    async fn hear(&self, c: &tables::Collection, path: PathBuf) -> Result<Vec<Said>, String> {
        let recording = file(path).await?;
        if c.speech_model_id.is_empty() {
            return Err("The collection has no model that writes down recordings; choose one in its settings and add it again.".to_owned());
        }
        let m = self.model(&c.speech_model_id).await.ok_or("The model that writes down the collection's recordings is gone; choose another in its settings and add it again.")?;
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
        Ok(split_said(&said.collect::<Vec<_>>()))
    }

    /// The passages with their embeddings, a batch at a time.
    async fn embed(
        &self,
        model: &Shelved,
        collection: &str,
        said: Vec<Said>,
    ) -> Result<Vec<Read>, String> {
        if said.is_empty() {
            return Err("Nothing is said in it.".to_owned());
        }
        let n = said.len();
        if self.count(collection).await?.saturating_add(n as u64) > MAX_PASSAGES {
            return Err(format!("Its {n} passages would take the collection past {MAX_PASSAGES}; make another collection for more."));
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

    async fn count(&self, collection: &str) -> Result<u64, String> {
        let n = store::count_passages(self.db, collection).await;
        n.map_err(|_| BROKE.to_owned())
    }

    /// A photo's passage: its embedding, and its name as its text, so its
    /// words can be found too. Keeps a thumbnail to show it by. Go's
    /// `readPhoto`.
    async fn photo(
        &self,
        model: &Shelved,
        collection: &str,
        path: PathBuf,
    ) -> Result<Vec<Read>, String> {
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
        if self.count(collection).await? >= MAX_PASSAGES {
            return Err(format!("The collection holds {MAX_PASSAGES} photos, the most it can; make another collection for more."));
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

/// The passages of a written document's file. Blocks.
fn read_text(kind: Kind, path: PathBuf) -> Result<Vec<Said>, String> {
    let data = std::fs::read(path).map_err(|_| NO_FILE)?;
    let text = mimir_docs::read(kind, &data).map_err(|e| format!("It couldn't be read: {e}."))?;
    drop(data);
    let said = split(&text, kind).into_iter().map(|text| Said {
        start: 0.0,
        end: 0.0,
        text,
    });
    Ok(said.collect())
}
