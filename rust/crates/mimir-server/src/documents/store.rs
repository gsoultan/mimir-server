// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Collections, their documents and passages. The files are in `<data>/documents/<collection>/<document>`, and a
//! photo's thumbnail beside it as `<document>.jpg`. While one is read, a note
//! of how often that was tried is there too ([`super::tries`]).

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use chrono::{DateTime, Duration, DurationRound, Utc};
use kakarot::Error;
use mimir_store as tables;
use mimir_store::batch::insert_all;
use stormbreaker::aio::{AsyncCrud, AsyncDatabase, AsyncTransaction};
use stormbreaker::driver::postgres::{AsyncPgDb, AsyncPgTx};
use stormbreaker::prelude::*;

use super::index::{Named, Part, Source};
use super::tries;
use crate::accounts::store::new_id;
use crate::auth::internal;
use crate::benchmarks::store::make_dir;
use crate::datasets::fixes::write_file_atomic;
use crate::files::aside;

/// The most passages one collection holds.
pub const MAX_PASSAGES: u64 = 50000;

/// Kinds of collection.
pub const DOCUMENTS: &str = "documents";
pub const PHOTOS: &str = "photos";

/// What a document is up to, as its row says it.
pub const QUEUED: i32 = 1;
pub const RUNNING: i32 = 2;
pub const SUCCEEDED: i32 = 3;
pub const FAILED: i32 = 4;

/// How many passages are read from the database at once: a few megabytes.
const PAGE: usize = 1000;

fn db_err(what: &'static str) -> impl Fn(stormbreaker::Error) -> Error {
    move |e| internal(what, e)
}

/// The time to the millisecond, in UTC.
pub fn now() -> DateTime<Utc> {
    let t = Utc::now();
    t.duration_trunc(Duration::milliseconds(1)).unwrap_or(t)
}

/// Where a collection's files live.
pub fn document_dir(data: &str, collection: &str) -> PathBuf {
    Path::new(data).join("documents").join(collection)
}

/// Where a document's file lives.
pub fn document_path(data: &str, collection: &str, id: &str) -> PathBuf {
    document_dir(data, collection).join(id)
}

/// Where a photo's small JPG lives.
pub fn thumbnail_path(data: &str, collection: &str, id: &str) -> PathBuf {
    document_dir(data, collection).join(format!("{id}.jpg"))
}

/// A team's collections by name.
pub async fn list_collections(
    db: &AsyncPgDb,
    team: &str,
) -> Result<Vec<tables::Collection>, Error> {
    tables::Collection::query()
        .filter(tables::Collection::TEAM_ID.eq(Some(team.to_owned())))
        .order_by(tables::Collection::NAME.asc())
        .order_by(tables::Collection::ID.asc())
        .limit(1000)
        .all_async(db)
        .await
        .map_err(db_err("list collections"))
}

/// One collection.
pub async fn get_collection(db: &AsyncPgDb, id: &str) -> Result<Option<tables::Collection>, Error> {
    tables::Collection::query()
        .filter(tables::Collection::ID.eq(id.to_owned()))
        .first_async(db)
        .await
        .map_err(db_err("get collection"))
}

/// Adds a collection.
pub async fn create_collection(db: &AsyncPgDb, row: &mut tables::Collection) -> Result<(), Error> {
    row.insert_async(db)
        .await
        .map(|_| ())
        .map_err(db_err("insert collection"))
}

/// Changes a collection's name, models and instructions; false when it is
/// gone.
pub async fn update_collection(db: &AsyncPgDb, c: &tables::Collection) -> Result<bool, Error> {
    let n = tables::Collection::query()
        .filter(tables::Collection::ID.eq(c.id.clone()))
        .update_async(
            db,
            vec![
                tables::Collection::NAME.set(c.name.clone()),
                tables::Collection::LANGUAGE_MODEL_ID.set(c.language_model_id.clone()),
                tables::Collection::RERANK_MODEL_ID.set(c.rerank_model_id.clone()),
                tables::Collection::SPEECH_MODEL_ID.set(c.speech_model_id.clone()),
                tables::Collection::INSTRUCTIONS.set(c.instructions.clone()),
            ],
        )
        .await
        .map_err(db_err("update collection"))?;
    Ok(n > 0)
}

/// A collection's documents, newest first.
pub async fn list_documents(
    db: &AsyncPgDb,
    collection: &str,
) -> Result<Vec<tables::Document>, Error> {
    tables::Document::query()
        .filter(tables::Document::COLLECTION_ID.eq(collection.to_owned()))
        .order_by(tables::Document::CREATE_TIME.desc())
        .order_by(tables::Document::ID.desc())
        .limit(10000)
        .all_async(db)
        .await
        .map_err(db_err("list documents"))
}

/// One document.
pub async fn get_document(db: &AsyncPgDb, id: &str) -> Result<Option<tables::Document>, Error> {
    tables::Document::query()
        .filter(tables::Document::ID.eq(id.to_owned()))
        .first_async(db)
        .await
        .map_err(db_err("get document"))
}

/// One model.
pub async fn get_model(db: &AsyncPgDb, id: &str) -> Result<Option<tables::MlModel>, Error> {
    tables::MlModel::query()
        .filter(tables::MlModel::ID.eq(id.to_owned()))
        .first_async(db)
        .await
        .map_err(db_err("get model"))
}

/// Deletes a collection with its documents, their passages and files; false
/// when it is gone.
pub async fn delete_collection(db: &AsyncPgDb, data: &str, id: &str) -> Result<bool, Error> {
    let n = tables::Collection::query()
        .filter(tables::Collection::ID.eq(id.to_owned()))
        .delete_async(db)
        .await
        .map_err(db_err("delete collection"))?;
    if n == 0 {
        return Ok(false);
    }
    let dir = document_dir(data, id);
    aside(move || missing_is_fine(std::fs::remove_dir_all(dir)))
        .await
        .map_err(|e| internal("delete collection", e))?;
    Ok(true)
}

/// Keeps a document's file and queues it to be read.
pub async fn add_document(
    db: &AsyncPgDb,
    data: &str,
    row: &mut tables::Document,
    file: Vec<u8>,
) -> Result<(), Error> {
    let dir = document_dir(data, &row.collection_id);
    let path = document_path(data, &row.collection_id, &row.id);
    let kept = path.clone();
    aside(move || make_dir(&dir).and_then(|()| write_file_atomic(&kept, &file)))
        .await
        .map_err(|e| internal("write document", e))?;
    if let Err(e) = row.insert_async(db).await {
        let _ = aside(move || std::fs::remove_file(path)).await;
        return Err(internal("insert document", e));
    }
    Ok(())
}

/// Deletes a document that isn't being read, with its passages and files;
/// false when there is none.
pub async fn delete_document(
    db: &AsyncPgDb,
    data: &str,
    d: &tables::Document,
) -> Result<bool, Error> {
    let n = tables::Document::query()
        .filter(tables::Document::ID.eq(d.id.clone()))
        .filter(tables::Document::STATUS.ne(RUNNING))
        .delete_async(db)
        .await
        .map_err(db_err("delete document"))?;
    if n == 0 {
        return Ok(false);
    }
    let files = [
        thumbnail_path(data, &d.collection_id, &d.id),
        tries::path(data, &d.collection_id, &d.id),
        document_path(data, &d.collection_id, &d.id),
    ];
    let gone = move || {
        let mut files = files.iter();
        files.try_for_each(|f| missing_is_fine(std::fs::remove_file(f)))
    };
    aside(gone)
        .await
        .map_err(|e| internal("delete document", e))?;
    Ok(true)
}

/// A file that isn't there is as good as deleted.
fn missing_is_fine(done: std::io::Result<()>) -> std::io::Result<()> {
    match done {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        done => done,
    }
}

/// Keeps a photo's small JPG.
pub async fn save_thumbnail(path: PathBuf, jpg: Vec<u8>) -> std::io::Result<()> {
    aside(move || write_file_atomic(&path, &jpg)).await
}

/// Commits what went well and undoes the rest.
async fn finish<T>(
    tx: AsyncPgTx,
    done: stormbreaker::Result<T>,
    what: &'static str,
) -> Result<T, Error> {
    match done {
        Ok(v) => tx.commit().await.map(|()| v).map_err(db_err(what)),
        Err(e) => {
            let _ = tx.rollback().await;
            Err(internal(what, e))
        }
    }
}

/// The documents that wait for a while, by their ids, and the collections
/// whose documents all do.
#[derive(Debug, Default)]
pub struct Later {
    pub documents: Vec<String>,
    pub collections: Vec<String>,
}

/// Takes the document queued first to be read, if there is one that no other
/// server has taken and that isn't for later.
pub async fn claim_document(
    db: &AsyncPgDb,
    later: Later,
) -> Result<Option<tables::Document>, Error> {
    type D = tables::Document;
    let tx = db.begin().await.map_err(db_err("claim document"))?;
    let done = async {
        let found = D::query()
            .filter(D::STATUS.eq(QUEUED))
            .filter(D::ID.not_in(later.documents))
            .filter(D::COLLECTION_ID.not_in(later.collections))
            .order_by(D::CREATE_TIME.asc())
            .order_by(D::ID.asc())
            .limit(1)
            .for_update()
            .skip_locked()
            .first_async(&tx)
            .await?;
        let Some(mut d) = found else {
            return Ok(None);
        };
        d.status = RUNNING;
        D::query()
            .filter(D::ID.eq(d.id.clone()))
            .update_async(&tx, vec![D::STATUS.set(RUNNING)])
            .await?;
        Ok(Some(d))
    }
    .await;
    finish(tx, done, "claim document").await
}

/// A passage as it was read, before it has a row.
#[derive(Debug, Default, PartialEq)]
pub struct Read {
    pub text: String,
    /// Its embedding, as [`super::index::pack`] keeps it.
    pub vector: Vec<u8>,
    pub start: f64,
    pub end: f64,
}

/// Ends a document being read: with its passages, which replace any it had, or
/// failed with why. A document deleted meanwhile is not an error.
pub async fn finish_document(
    db: &AsyncPgDb,
    id: &str,
    read: Result<Vec<Read>, String>,
) -> Result<(), Error> {
    type D = tables::Document;
    let tx = db.begin().await.map_err(db_err("finish document"))?;
    let done = async {
        let one = || D::query().filter(D::ID.eq(id.to_owned()));
        let Some(d) = one().for_update().first_async(&tx).await? else {
            return Ok(());
        };
        let mut set = vec![D::END_TIME.set(Some(now()))];
        match read {
            Err(why) => set.extend([D::STATUS.set(FAILED), D::ERROR.set(why)]),
            Ok(passages) => {
                let count = i64::try_from(passages.len()).unwrap_or(i64::MAX);
                insert_passages(&tx, &d, passages).await?;
                set.extend([
                    D::STATUS.set(SUCCEEDED),
                    D::ERROR.set(String::new()),
                    D::PASSAGES.set(count),
                ]);
            }
        }
        one().update_async(&tx, set).await.map(|_| ())
    }
    .await;
    finish(tx, done, "finish document").await
}

/// Adds a document's passages, numbered from 1, some at a time so their
/// rows aren't all held twice.
async fn insert_passages(
    tx: &AsyncPgTx,
    d: &tables::Document,
    passages: Vec<Read>,
) -> stormbreaker::Result<()> {
    tables::Passage::query()
        .filter(tables::Passage::DOCUMENT_ID.eq(d.id.clone()))
        .delete_async(tx)
        .await?;
    let time = now();
    let mut rows = passages
        .into_iter()
        .zip(1i32..)
        .map(|(p, number)| tables::Passage {
            id: new_id(),
            create_time: time,
            document_id: d.id.clone(),
            collection_id: d.collection_id.clone(),
            number,
            text: p.text,
            vector: Some(p.vector),
            search: Default::default(),
            start_seconds: p.start,
            end_seconds: p.end,
        });
    loop {
        let mut some: Vec<_> = rows.by_ref().take(PAGE).collect();
        if some.is_empty() {
            return Ok(());
        }
        insert_all(&mut some, tx).await?;
    }
}

/// How many passages a collection's documents have.
pub async fn count_passages(db: &AsyncPgDb, collection: &str) -> Result<u64, Error> {
    let n = tables::Passage::query()
        .filter(tables::Passage::COLLECTION_ID.eq(collection.to_owned()))
        .count_async(db)
        .await
        .map_err(db_err("count passages"))?;
    Ok(u64::try_from(n).unwrap_or(0))
}

/// The documents that read as being read: at most one for each server.
pub async fn running_documents(db: &AsyncPgDb) -> Result<Vec<tables::Document>, Error> {
    tables::Document::query()
        .filter(tables::Document::STATUS.eq(RUNNING))
        .limit(1000)
        .all_async(db)
        .await
        .map_err(db_err("running documents"))
}

/// Queues again documents that read as being read: those with these ids, or
/// all that a previous process left half read.
pub async fn reset_running_documents(db: &AsyncPgDb, ids: Option<&[String]>) -> Result<(), Error> {
    type D = tables::Document;
    let mut running = D::query().filter(D::STATUS.eq(RUNNING));
    if let Some(ids) = ids {
        running = running.filter(D::ID.is_in(ids.iter().cloned()));
    }
    running
        .update_async(db, vec![D::STATUS.set(QUEUED)])
        .await
        .map(|_| ())
        .map_err(db_err("reset running documents"))
}

/// Which of these documents are there and were read.
pub async fn read_of(db: &AsyncPgDb, ids: &[String]) -> Result<HashSet<String>, Error> {
    type D = tables::Document;
    let mut out = HashSet::new();
    for some in ids.chunks(PAGE) {
        let there = D::query()
            .filter(D::ID.is_in(some.iter().cloned()))
            .filter(D::STATUS.eq(SUCCEEDED))
            .pluck_async(db, D::ID)
            .await
            .map_err(db_err("read documents"))?;
        out.extend(there);
    }
    Ok(out)
}

/// A collection as its index is made of it.
#[derive(Clone)]
pub struct Stored {
    db: AsyncPgDb,
    collection: String,
}

impl Stored {
    pub fn new(db: AsyncPgDb, collection: &str) -> Stored {
        let collection = collection.to_owned();
        Stored { db, collection }
    }

    /// Its documents that were read.
    fn read(&self) -> stormbreaker::Select<tables::Document> {
        tables::Document::query()
            .filter(tables::Document::COLLECTION_ID.eq(self.collection.clone()))
            .filter(tables::Document::STATUS.eq(SUCCEEDED))
    }
}

impl Source for Stored {
    async fn count(&self) -> Result<usize, Error> {
        let n = self.read().count_async(&self.db).await;
        let n = n.map_err(db_err("count documents"))?;
        Ok(usize::try_from(n).unwrap_or(0))
    }

    /// No more than its passages may be, as each has one at least.
    async fn documents(&self, since: Option<DateTime<Utc>>) -> Result<Vec<Named>, Error> {
        type D = tables::Document;
        let mut read = self.read().limit(MAX_PASSAGES);
        if since.is_some() {
            read = read.filter(D::END_TIME.ge(since));
        }
        let found = read.project_async(&self.db, (D::ID, D::NAME, D::END_TIME));
        let found = found.await.map_err(db_err("list documents"))?;
        let named = found.into_iter();
        Ok(named
            .map(|(id, name, ended)| Named::new(id, name, ended))
            .collect())
    }

    /// At most [`MAX_PASSAGES`], a page at a time: a page's rows are gone
    /// before the next is read.
    async fn passages(&self, of: Vec<Named>) -> Result<Part, Error> {
        type P = tables::Passage;
        let mut ids: Vec<String> = Vec::new();
        for some in of.chunks(PAGE) {
            let of_these = P::query()
                .filter(P::DOCUMENT_ID.is_in(some.iter().map(|d| d.id.to_string())))
                .limit(MAX_PASSAGES.saturating_sub(ids.len() as u64))
                .pluck_async(&self.db, P::ID)
                .await
                .map_err(db_err("collection passages"))?;
            ids.extend(of_these);
        }
        ids.sort_unstable();
        let mut part = Part::new(of);
        for some in ids.chunks(PAGE) {
            let mut rows = P::query()
                .filter(P::ID.is_in(some.iter().cloned()))
                .all_async(&self.db)
                .await
                .map_err(db_err("collection passages"))?;
            let add = move || {
                rows.sort_unstable_by(|a, b| a.id.cmp(&b.id));
                part.add(rows);
                part
            };
            part = aside(add).await;
        }
        Ok(part)
    }
}
