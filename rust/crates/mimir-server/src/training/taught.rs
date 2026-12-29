// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Storing what a run taught, as a new model or a newer version of one:
//! internal/store's `Create`, `AddVersion` and `prune`. A file goes first
//! and its row second, so a row never points at a file that isn't there.

use std::path::PathBuf;
use std::sync::Arc;

use mimir_store as tables;
use mimir_training::{Error, Result};
use sha2::{Digest, Sha256};
use stormbreaker::aio::{AsyncCrud, AsyncDatabase, AsyncTransaction};
use stormbreaker::driver::postgres::AsyncPgDb;
use stormbreaker::prelude::*;

use super::datasets::from_api;
use super::rows::failed;
use crate::accounts::store::new_id;
use crate::benchmarks::store::make_dir;
use crate::datasets::fixes::write_file_atomic;
use crate::files::aside;
use crate::models::store::{self, now, version_path, weights_path};
use crate::models::weights::link_or_copy;
use crate::webhooks::store::DEFAULT_TEAM;

/// What made a version: a run, or a pass of one that continued the model.
/// Go's `VersionTrained` and `VersionKeepLearning`.
const TRAINED: i32 = 2;
const KEPT_LEARNING: i32 = 3;

/// How many versions of a model are kept: Go's `KeptVersions`.
const KEPT_VERSIONS: u64 = 20;

/// What a run knows of the model it made.
pub struct Taught {
    pub name: String,
    pub description: String,
    pub architecture: String,
    pub team_id: String,
    pub job_id: String,
    pub worker_id: String,
    pub base_model_id: String,
    pub accuracy: f64,
    pub input_shape: Vec<i64>,
    pub labels: Vec<String>,
    pub features: Vec<String>,
    pub columns: serde_json::Value,
    /// How a language model answers until someone says otherwise.
    pub chat: Chat,
    pub weights: Arc<Vec<u8>>,
}

/// The chat settings of a language model. Every model has them; Go's
/// `Language`.
pub struct Chat {
    pub instructions: String,
    pub temperature: f64,
    pub max_tokens: i32,
}

impl Default for Chat {
    /// Go's `DefaultLanguage`.
    fn default() -> Chat {
        Chat {
            instructions: String::new(),
            temperature: 0.7,
            max_tokens: 256,
        }
    }
}

impl Taught {
    /// The version it is, not numbered yet.
    fn version(&self, model_id: &str, source: i32, note: String) -> tables::ModelVersion {
        tables::ModelVersion {
            id: new_id(),
            create_time: now(),
            model_id: model_id.to_owned(),
            number: 1,
            source,
            size_bytes: i64::try_from(self.weights.len()).unwrap_or(i64::MAX),
            sha256: Sha256::digest(self.weights.as_slice())
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect(),
            input_shape: self.input_shape.clone(),
            labels: self.labels.clone(),
            features: self.features.clone(),
            columns: self.columns.clone(),
            job_id: self.job_id.clone(),
            accuracy: self.accuracy,
            note,
        }
    }

    /// The model it is, answering with version `v`.
    fn model(self, v: &tables::ModelVersion) -> tables::MlModel {
        tables::MlModel {
            id: v.model_id.clone(),
            name: self.name,
            description: self.description,
            architecture: self.architecture,
            size_bytes: v.size_bytes,
            sha256: v.sha256.clone(),
            create_time: v.create_time,
            update_time: v.create_time,
            input_shape: self.input_shape,
            labels: self.labels,
            features: self.features,
            job_id: self.job_id,
            accuracy: self.accuracy,
            team_id: Some(match self.team_id.is_empty() {
                true => DEFAULT_TEAM.to_owned(),
                false => self.team_id,
            }),
            worker_id: self.worker_id,
            columns: self.columns,
            instructions: self.chat.instructions,
            temperature: self.chat.temperature,
            max_tokens: self.chat.max_tokens,
            on_device: false,
            version_id: v.id.clone(),
            base_model_id: self.base_model_id,
            trial_version_id: String::new(),
            trial_share: 0,
            trial_shadow: false,
            trial_start: None,
            new_version_share: 0,
            renew_every_seconds: 0,
            renew_use: 0,
            renew_warned_for: None,
            cutoff_label: String::new(),
            cutoff_percent: 0,
            review_below: 0,
            retrain_on_alert: false,
        }
    }
}

fn unwritten(e: std::io::Error) -> Error {
    Error::other(format!("store: write weights: {e}"))
}

/// Writes a version's weights; the live ones too, for a new model, which
/// share the bytes on the disk.
async fn write(weights: Arc<Vec<u8>>, version: PathBuf, live: Option<PathBuf>) -> Result<()> {
    let written = aside(move || {
        if let Some(dir) = version.parent() {
            make_dir(dir)?;
        }
        write_file_atomic(&version, &weights)?;
        live.map_or(Ok(()), |live| link_or_copy(&version, &live))
    });
    written.await.map_err(unwritten)
}

async fn remove(paths: Vec<PathBuf>) {
    aside(move || {
        for p in paths {
            // One that was never written is as good as removed.
            let _ = std::fs::remove_file(p);
        }
    })
    .await;
}

/// Stores a new model and its first version. Go's `Create`.
pub async fn create(db: &AsyncPgDb, data: &str, t: Taught) -> Result<tables::MlModel> {
    let mut v = t.version(&new_id(), TRAINED, String::new());
    let (kept, live) = (version_path(data, &v.id), weights_path(data, &v.model_id));
    write(t.weights.clone(), kept.clone(), Some(live.clone())).await?;
    let mut m = t.model(&v);
    let tx = db.begin().await.map_err(failed("insert model"))?;
    let stored = async {
        m.insert_async(&tx).await.map_err(failed("insert model"))?;
        v.insert_async(&tx).await.map_err(failed("insert version"))
    }
    .await;
    let done = match stored {
        Ok(()) => tx.commit().await.map_err(failed("insert model")),
        Err(e) => {
            let _ = tx.rollback().await;
            Err(e)
        }
    };
    if let Err(e) = done {
        remove(vec![kept, live]).await;
        return Err(e);
    }
    Ok(m)
}

/// Stores a newer version of the model with this id, which answers from
/// now on when `live`, and is only kept when not. Go's `AddVersion`.
pub async fn add_version(
    db: &AsyncPgDb,
    data: &str,
    id: &str,
    t: Taught,
    live: bool,
    note: String,
) -> Result<tables::ModelVersion> {
    let was = store::model(db, id).await.map_err(from_api)?;
    let was = was.ok_or(Error::NotFound)?;
    let was = store::ensure_version(db, data, was).await;
    was.map_err(from_api)?.ok_or(Error::NotFound)?;
    let mut v = t.version(id, KEPT_LEARNING, note);
    let path = version_path(data, &v.id);
    write(t.weights, path.clone(), None).await?;
    let tx = db.begin().await.map_err(failed("insert version"))?;
    let stored = async {
        lock(&tx, id).await?;
        let last = tables::ModelVersion::query()
            .filter(tables::ModelVersion::MODEL_ID.eq(id.to_owned()))
            .order_by(tables::ModelVersion::NUMBER.desc())
            .first_async(&tx)
            .await
            .map_err(failed("last version"))?;
        v.number = last.map_or(0, |v| v.number).saturating_add(1);
        v.insert_async(&tx)
            .await
            .map_err(failed("insert version"))?;
        match live {
            true => put_live(&tx, data, &v).await,
            false => Ok(()),
        }
    }
    .await;
    let done = match stored {
        Ok(()) => tx.commit().await.map_err(failed("insert version")),
        Err(e) => {
            let _ = tx.rollback().await;
            Err(e)
        }
    };
    if let Err(e) = done {
        remove(vec![path]).await;
        return Err(e);
    }
    prune(db, data, id).await;
    Ok(v)
}

async fn lock<E>(tx: &E, id: &str) -> Result<()>
where
    E: stormbreaker::aio::AsyncExecutor
        + stormbreaker::shard::Reaches<stormbreaker::shard::Unsharded>
        + ?Sized,
{
    let found = tables::MlModel::query()
        .filter(tables::MlModel::ID.eq(id.to_owned()))
        .for_update()
        .first_async(tx)
        .await
        .map_err(failed("lock model"))?;
    found.map(drop).ok_or(Error::NotFound)
}

/// Makes the weights of `v` the model's, and its row say so, ending the
/// trial it had: a trial compares a version with the one live. Go's
/// `putLive`.
async fn put_live<E>(tx: &E, data: &str, v: &tables::ModelVersion) -> Result<()>
where
    E: stormbreaker::aio::AsyncExecutor
        + stormbreaker::shard::Reaches<stormbreaker::shard::Unsharded>
        + ?Sized,
{
    use tables::MlModel as M;
    let (from, to) = (version_path(data, &v.id), weights_path(data, &v.model_id));
    let linked = aside(move || link_or_copy(&from, &to)).await;
    linked.map_err(unwritten)?;
    let sets = vec![
        M::SIZE_BYTES.set(v.size_bytes),
        M::SHA256.set(v.sha256.clone()),
        M::UPDATE_TIME.set(now()),
        M::INPUT_SHAPE.set(v.input_shape.clone()),
        M::LABELS.set(v.labels.clone()),
        M::FEATURES.set(v.features.clone()),
        M::JOB_ID.set(v.job_id.clone()),
        M::ACCURACY.set(v.accuracy),
        M::COLUMNS.set(v.columns.clone()),
        M::VERSION_ID.set(v.id.clone()),
        M::TRIAL_VERSION_ID.set(String::new()),
        M::TRIAL_SHARE.set(0),
        M::TRIAL_SHADOW.set(false),
        M::TRIAL_START.set(None),
    ];
    M::query()
        .filter(M::ID.eq(v.model_id.clone()))
        .update_async(tx, sets)
        .await
        .map(|_| ())
        .map_err(failed("put version live"))
}

/// Removes a model's oldest versions past those kept, never the one that
/// answers or the one on trial. A failure only leaves some more of them.
/// Go's `prune`.
async fn prune(db: &AsyncPgDb, data: &str, id: &str) {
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
        if v.id != m.version_id && v.id != m.trial_version_id {
            // Looked at again, so one put live meanwhile stays.
            let _ = store::delete_version(db, data, id, &v.id).await;
        }
    }
}
