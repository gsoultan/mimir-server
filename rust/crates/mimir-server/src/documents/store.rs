// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Collections, their documents and passages: internal/store's
//! documents.go, on stormbreaker's async API. The files live where the Go
//! server keeps them: `<data>/documents/<collection>/<document>`, and a
//! photo's thumbnail beside it as `<document>.jpg`.

use std::path::{Path, PathBuf};

use chrono::{DateTime, Duration, DurationRound, Utc};
use kakarot::Error;
use mimir_store as tables;
use stormbreaker::aio::{AsyncCrud, AsyncDatabase, AsyncTransaction};
use stormbreaker::driver::postgres::{AsyncPgDb, AsyncPgTx};
use stormbreaker::prelude::*;

use super::index::{Index, Maker};
use crate::accounts::store::new_id;
use crate::auth::internal;
use crate::benchmarks::store::make_dir;
use crate::datasets::fixes::write_file_atomic;
use crate::files::aside;

/// Go's `store.MaxPassages`: the most passages one collection holds.
pub const MAX_PASSAGES: u64 = 50000;

/// Kinds of collection.
pub const DOCUMENTS: &str = "documents";
pub const PHOTOS: &str = "photos";

/// What a document is up to, as its row says it: Go's `JobStatus`.
pub const QUEUED: i32 = 1;
pub const RUNNING: i32 = 2;
pub const SUCCEEDED: i32 = 3;
pub const FAILED: i32 = 4;

/// How many passages are read from the database at once: a few megabytes.
const PAGE: usize = 1000;

fn db_err(what: &'static str) -> impl Fn(stormbreaker::Error) -> Error {
    move |e| internal(what, e)
}

/// Go's `store.now`: the time to the millisecond, in UTC.
pub fn now() -> DateTime<Utc> {
    let t = Utc::now();
    t.duration_trunc(Duration::milliseconds(1)).unwrap_or(t)
}

/// Where a collection's files live. Go's `DocumentDir`.
pub fn document_dir(data: &str, collection: &str) -> PathBuf {
    Path::new(data).join("documents").join(collection)
}

/// Where a document's file lives. Go's `DocumentPath`.
pub fn document_path(data: &str, collection: &str, id: &str) -> PathBuf {
    document_dir(data, collection).join(id)
}

/// Where a photo's small JPG lives. Go's `ThumbnailPath`.
pub fn thumbnail_path(data: &str, collection: &str, id: &str) -> PathBuf {
    document_dir(data, collection).join(format!("{id}.jpg"))
}

/// A team's collections by name. Go's `ListCollections`.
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

/// One collection. Go's `GetCollection`.
pub async fn get_collection(db: &AsyncPgDb, id: &str) -> Result<Option<tables::Collection>, Error> {
    tables::Collection::query()
        .filter(tables::Collection::ID.eq(id.to_owned()))
        .first_async(db)
        .await
        .map_err(db_err("get collection"))
}

/// Adds a collection. Go's `CreateCollection`.
pub async fn create_collection(db: &AsyncPgDb, row: &mut tables::Collection) -> Result<(), Error> {
    row.insert_async(db)
        .await
        .map(|_| ())
        .map_err(db_err("insert collection"))
}

/// Changes a collection's name, models and instructions; false when it is
/// gone. Go's `UpdateCollection`.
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

/// Every document of a team's, for totals per collection. Go's
/// `TeamDocuments`.
pub async fn team_documents(db: &AsyncPgDb, team: &str) -> Result<Vec<tables::Document>, Error> {
    tables::Document::query()
        .filter(tables::Document::TEAM_ID.eq(Some(team.to_owned())))
        .limit(100000)
        .all_async(db)
        .await
        .map_err(db_err("team documents"))
}

/// A collection's documents, newest first. Go's `ListDocuments`.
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

/// One document. Go's `GetDocument`.
pub async fn get_document(db: &AsyncPgDb, id: &str) -> Result<Option<tables::Document>, Error> {
    tables::Document::query()
        .filter(tables::Document::ID.eq(id.to_owned()))
        .first_async(db)
        .await
        .map_err(db_err("get document"))
}

/// A document's passages in order. Go's `DocumentPassages`.
pub async fn document_passages(
    db: &AsyncPgDb,
    document: &str,
) -> Result<Vec<tables::Passage>, Error> {
    tables::Passage::query()
        .filter(tables::Passage::DOCUMENT_ID.eq(document.to_owned()))
        .order_by(tables::Passage::NUMBER.asc())
        .limit(MAX_PASSAGES)
        .all_async(db)
        .await
        .map_err(db_err("document passages"))
}

/// A team's models, newest first. Go's `store.List`.
pub async fn team_models(db: &AsyncPgDb, team: &str) -> Result<Vec<tables::MlModel>, Error> {
    tables::MlModel::query()
        .filter(tables::MlModel::TEAM_ID.eq(Some(team.to_owned())))
        .order_by(tables::MlModel::CREATE_TIME.desc())
        .order_by(tables::MlModel::ID.desc())
        .limit(1000)
        .all_async(db)
        .await
        .map_err(db_err("list models"))
}

/// One model. Go's `store.Get`.
pub async fn get_model(db: &AsyncPgDb, id: &str) -> Result<Option<tables::MlModel>, Error> {
    tables::MlModel::query()
        .filter(tables::MlModel::ID.eq(id.to_owned()))
        .first_async(db)
        .await
        .map_err(db_err("get model"))
}

/// Deletes a collection with its documents, their passages and files; false
/// when it is gone. Go's `DeleteCollection`.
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

/// Keeps a document's file and queues it to be read. Go's `AddDocument`.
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
/// false when there is none. Go's `DeleteDocument`.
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
    let thumbnail = thumbnail_path(data, &d.collection_id, &d.id);
    let file = document_path(data, &d.collection_id, &d.id);
    let gone = move || {
        missing_is_fine(std::fs::remove_file(thumbnail))?;
        missing_is_fine(std::fs::remove_file(file))
    };
    aside(gone)
        .await
        .map_err(|e| internal("delete document", e))?;
    Ok(true)
}

fn missing_is_fine(done: std::io::Result<()>) -> std::io::Result<()> {
    match done {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        done => done,
    }
}

/// Keeps a photo's small JPG. Go's `SaveThumbnail`.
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

/// Takes the document queued first to be read, if there is one that no
/// other server has taken. Go's `ClaimDocument`.
pub async fn claim_document(db: &AsyncPgDb) -> Result<Option<tables::Document>, Error> {
    type D = tables::Document;
    let tx = db.begin().await.map_err(db_err("claim document"))?;
    let done = async {
        let found = D::query()
            .filter(D::STATUS.eq(QUEUED))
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

/// Ends a document being read: with its passages, which replace any it had,
/// or failed with why. A document deleted meanwhile is not an error. Go's
/// `FinishDocument`.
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
        tables::Passage::insert_many_async(&mut some, tx).await?;
    }
}

/// How many passages a collection's documents have. Go's
/// `CollectionPassages`.
pub async fn count_passages(db: &AsyncPgDb, collection: &str) -> Result<u64, Error> {
    let n = tables::Passage::query()
        .filter(tables::Passage::COLLECTION_ID.eq(collection.to_owned()))
        .count_async(db)
        .await
        .map_err(db_err("count passages"))?;
    Ok(u64::try_from(n).unwrap_or(0))
}

/// Queues again documents that read as being read: those with these ids, or
/// all that a previous process left half read. Go's
/// `ResetRunningDocuments`.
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

/// Reads a collection's passages into memory, at most [`MAX_PASSAGES`], a
/// page at a time: a page's rows are gone before the next is read.
pub async fn load_index(db: &AsyncPgDb, collection: &str) -> Result<Index, Error> {
    type P = tables::Passage;
    let mut ids: Vec<String> = P::query()
        .filter(P::COLLECTION_ID.eq(collection.to_owned()))
        .limit(MAX_PASSAGES)
        .pluck_async(db, P::ID)
        .await
        .map_err(db_err("collection passages"))?;
    ids.sort_unstable();
    let names = tables::Document::query()
        .filter(tables::Document::COLLECTION_ID.eq(collection.to_owned()))
        .project_async(db, (tables::Document::ID, tables::Document::NAME))
        .await
        .map_err(db_err("list documents"))?;
    let mut maker = Maker::new(names);
    for some in ids.chunks(PAGE) {
        let mut rows = P::query()
            .filter(P::ID.is_in(some.iter().cloned()))
            .all_async(db)
            .await
            .map_err(db_err("collection passages"))?;
        let add = move || {
            rows.sort_unstable_by(|a, b| a.id.cmp(&b.id));
            maker.add(rows);
            maker
        };
        maker = aside(add).await;
    }
    Ok(maker.finish())
}
