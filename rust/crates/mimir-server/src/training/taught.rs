// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Storing what a run taught as a newer version of a model. A new model is
//! stored as any other ([`keep::create`]). A file goes first and its row
//! second, so a row never points at a file that isn't there.

use std::path::PathBuf;

use kakarot::Error;
use mimir_store as tables;
use stormbreaker::aio::{AsyncCrud, AsyncDatabase, AsyncTransaction};
use stormbreaker::driver::postgres::AsyncPgDb;
use stormbreaker::prelude::*;

use crate::auth::internal;
use crate::files::aside;
use crate::models::keep::{self, NewModel};
use crate::models::store::{self, now, version_path, KEPT_VERSIONS};
use crate::models::weights::{self, Weights};

/// What made a version: a pass that continued the model.
const KEPT_LEARNING: i32 = 3;

/// The version with id `as_id` that `new` is of the model with this id, not
/// numbered yet.
fn version(
    id: &str,
    as_id: String,
    new: NewModel,
    w: &Weights,
    note: String,
) -> tables::ModelVersion {
    tables::ModelVersion {
        id: as_id,
        create_time: now(),
        model_id: id.to_owned(),
        number: 1,
        source: KEPT_LEARNING,
        size_bytes: w.sum.size,
        sha256: w.sum.sha256.clone(),
        input_shape: new.input_shape,
        labels: new.labels,
        features: new.features,
        columns: new.columns,
        job_id: new.job_id,
        accuracy: new.accuracy,
        note,
        piece: new.piece,
        shown: new.shown,
    }
}

/// The version the run with this id made, of any model or of this one. A run
/// makes one, so whoever asks for it again gets that one: the answer may have
/// been lost on its way to the run, or the server have stopped before the run
/// was marked as done.
pub async fn made_by(
    db: &AsyncPgDb,
    job: &str,
    model: Option<&str>,
) -> Result<Option<tables::ModelVersion>, Error> {
    if job.is_empty() {
        return Ok(None);
    }
    let mut made =
        tables::ModelVersion::query().filter(tables::ModelVersion::JOB_ID.eq(job.to_owned()));
    if let Some(id) = model {
        made = made.filter(tables::ModelVersion::MODEL_ID.eq(id.to_owned()));
    }
    let made = made.first_async(db).await;
    made.map_err(|e| internal("what a run made", e))
}

/// Moves a version's weights to where they are kept.
async fn place(w: Weights, to: PathBuf) -> Result<(), Error> {
    let placed = aside(move || {
        if let Some(dir) = to.parent() {
            std::fs::create_dir_all(dir)?;
        }
        weights::place(&w, &to)
    });
    placed.await.map_err(|e| internal("write weights", e))
}

/// Stores a newer version of the model with this id, which answers from now on
/// when `live`, and is only kept when not. `None` when the model is gone. One
/// the same run made before is the one. Who tries again gives the same
/// `as_id`, the new version's, and so writes the same file.
pub async fn add_version(
    db: &AsyncPgDb,
    data: &str,
    (id, as_id): (&str, String),
    (new, w): (NewModel, Weights),
    live: bool,
    note: String,
) -> Result<Option<tables::ModelVersion>, Error> {
    let Some(was) = store::model(db, id).await? else {
        return Ok(None);
    };
    let Some(was) = store::ensure_version(db, data, was).await? else {
        return Ok(None);
    };
    if let Some(v) = made_by(db, &new.job_id, Some(id)).await? {
        return Ok(Some(v));
    }
    let mut v = version(id, as_id, new, &w, note);
    let path = version_path(data, &v.id);
    place(w, path.clone()).await?;
    let failed = |e| internal("insert version", e);
    let tx = db.begin().await.map_err(failed)?;
    let added = insert(&tx, data, &mut v, live).await;
    if !matches!(added, Ok(true)) {
        let _ = tx.rollback().await;
        // Its file is nobody's.
        aside(move || weights::remove(&[path])).await;
        return added.map(|_| None);
    }
    // When this fails the version may be there all the same, so its file
    // stays.
    tx.commit().await.map_err(failed)?;
    prune(db, data, id, &was.version_id).await;
    Ok(Some(v))
}

/// Numbers and adds `v`; false when its model is gone.
async fn insert<E>(
    tx: &E,
    data: &str,
    v: &mut tables::ModelVersion,
    live: bool,
) -> Result<bool, Error>
where
    E: stormbreaker::aio::AsyncExecutor
        + stormbreaker::shard::Reaches<stormbreaker::shard::Unsharded>
        + ?Sized,
{
    if store::lock_model(tx, &v.model_id).await?.is_none() {
        return Ok(false);
    }
    let last = tables::ModelVersion::query()
        .filter(tables::ModelVersion::MODEL_ID.eq(v.model_id.clone()))
        .order_by(tables::ModelVersion::NUMBER.desc())
        .first_async(tx)
        .await
        .map_err(|e| internal("last version", e))?;
    v.number = last.map_or(0, |v| v.number).saturating_add(1);
    let added = v.insert_async(tx).await;
    added.map_err(|e| internal("insert version", e))?;
    if live {
        keep::put_live(tx, data, v).await?;
    }
    Ok(true)
}

/// Removes a model's oldest versions past those kept, never the one that
/// answers or the one on trial. Nor `was`, which answered until now: a question
/// being answered or a backup going on may still need its file. It goes with the
/// next ones. A failure only leaves some more of them.
async fn prune(db: &AsyncPgDb, data: &str, id: &str, was: &str) {
    let Ok(Some(m)) = store::model(db, id).await else {
        return;
    };
    let old = tables::ModelVersion::query()
        .filter(tables::ModelVersion::MODEL_ID.eq(id.to_owned()))
        .order_by(tables::ModelVersion::NUMBER.desc())
        .offset(KEPT_VERSIONS)
        .limit(1000)
        .all_async(db)
        .await;
    for v in old.unwrap_or_default() {
        if v.id != m.version_id && v.id != m.trial_version_id && v.id != was {
            // Looked at again, so one put live meanwhile stays.
            let _ = store::delete_version(db, data, id, &v.id).await;
        }
    }
}
