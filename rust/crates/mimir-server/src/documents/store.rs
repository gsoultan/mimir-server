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
use stormbreaker::aio::AsyncCrud;
use stormbreaker::driver::postgres::AsyncPgDb;
use stormbreaker::prelude::*;

use crate::auth::internal;

/// Go's `store.MaxPassages`: the most passages one collection holds.
pub const MAX_PASSAGES: u64 = 50000;

/// Kinds of collection.
pub const DOCUMENTS: &str = "documents";
pub const PHOTOS: &str = "photos";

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
