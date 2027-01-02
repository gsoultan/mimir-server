// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Models coming and going with their files, `UseVersion` and `Delete` do it.
//! A file goes first and its row second, so that a row never points at a file
//! that isn't there. A stop between the two, or a row that may have been stored
//! with the answer lost on its way here, leaves a file nobody names, which harms
//! nothing. A caller who leaves part way doesn't stop such a change
//! ([`to_its_end`]).
//!
//! Each version has a file of its own, and a model answers with the one its row
//! names ([`live_weights`]). The file under the model's own name is a second
//! name of the same bytes, for older servers on the same folder.

use std::io;
use std::path::PathBuf;

use kakarot::Error;
use mimir_store as tables;
use serde_json::Value;
use stormbreaker::aio::{AsyncCrud, AsyncDatabase, AsyncTransaction};
use stormbreaker::driver::postgres::{AsyncPgDb, AsyncPgTx};
use stormbreaker::prelude::*;

use super::service::version_not_found;
use super::store::{
    db_err, lock_model, model, now, version_path, weights_path, VERSION_TRAINED, VERSION_UPLOADED,
};
use super::weights::{self, link_or_copy, Weights};
use crate::accounts::store::new_id;
use crate::auth::internal;
use crate::files::{aside, to_its_end};
use crate::webhooks::store::DEFAULT_TEAM;
use crate::{documents, scorings};

/// The most scorings and collections of one model read at once.
const MOST_ROWS: u64 = 100_000;

/// How a language model answers a chat until someone says otherwise. Every
/// model has these settings.
#[derive(Clone, Debug, PartialEq)]
pub struct Chat {
    pub instructions: String,
    pub temperature: f64,
    pub max_tokens: i32,
}

impl Default for Chat {
    fn default() -> Chat {
        Chat {
            instructions: String::new(),
            temperature: 0.7,
            max_tokens: 256,
        }
    }
}

/// What is known of a model before it has an id.
#[derive(Clone, Debug, Default)]
pub struct NewModel {
    pub name: String,
    pub description: String,
    pub architecture: String,
    /// The first team when empty.
    pub team_id: String,
    pub input_shape: Vec<i64>,
    pub labels: Vec<String>,
    pub features: Vec<String>,
    /// The columns it reads, as [`super::proto::columns_doc`] writes them;
    /// null for none.
    pub columns: Value,
    /// The run that taught it; empty for an uploaded one.
    pub job_id: String,
    pub accuracy: f64,
    pub worker_id: String,
    /// The model a fine-tune runs on.
    pub base_model_id: String,
    pub chat: Chat,
    /// Above 0, the size of the pieces it cuts photos into.
    pub piece: i64,
    /// How it is shown photos, as the number of a [`Shown`](mimir_arch::media::Shown).
    pub shown: i32,
}

impl NewModel {
    fn row(self, w: &Weights, (id, version_id): (String, String)) -> tables::MlModel {
        let at = now();
        tables::MlModel {
            id,
            name: self.name,
            description: self.description,
            architecture: self.architecture,
            size_bytes: w.sum.size,
            sha256: w.sum.sha256.clone(),
            create_time: at,
            update_time: at,
            input_shape: self.input_shape,
            labels: self.labels,
            features: self.features,
            job_id: self.job_id,
            accuracy: self.accuracy,
            team_id: Some(if self.team_id.is_empty() {
                DEFAULT_TEAM.to_owned()
            } else {
                self.team_id
            }),
            worker_id: self.worker_id,
            columns: match self.columns {
                Value::Null => Value::Array(Vec::new()),
                columns => columns,
            },
            instructions: self.chat.instructions,
            temperature: self.chat.temperature,
            max_tokens: self.chat.max_tokens,
            on_device: false,
            version_id,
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
            piece: self.piece,
            shown: self.shown,
        }
    }
}

/// The file with the weights that model `m` answers with: that of the version
/// its row names. So the row alone decides, also after a change of version that
/// was broken off, and in a backup whose files are newer than its database. A
/// model from before versions were kept has only the file under its own name, and
/// so may one whose folder was put back by hand.
pub async fn live_weights(data: &str, m: &tables::MlModel) -> PathBuf {
    if !m.version_id.is_empty() {
        let version = version_path(data, &m.version_id);
        let found = kinetio::fs::metadata(&version).await;
        // Whatever else is wrong with it is told when it is read.
        if !found.is_err_and(|e| e.kind() == io::ErrorKind::NotFound) {
            return version;
        }
    }
    weights_path(data, &m.id)
}

/// The first version of a new model.
fn first_version(m: &tables::MlModel) -> tables::ModelVersion {
    tables::ModelVersion {
        id: m.version_id.clone(),
        create_time: m.create_time,
        model_id: m.id.clone(),
        number: 1,
        source: if m.job_id.is_empty() {
            VERSION_UPLOADED
        } else {
            VERSION_TRAINED
        },
        size_bytes: m.size_bytes,
        sha256: m.sha256.clone(),
        input_shape: m.input_shape.clone(),
        labels: m.labels.clone(),
        features: m.features.clone(),
        columns: m.columns.clone(),
        job_id: m.job_id.clone(),
        accuracy: m.accuracy,
        note: String::new(),
        piece: m.piece,
        shown: m.shown,
    }
}

/// Adds a model whose weights are ready, and its first version, which shares
/// their bytes on the disk.
pub async fn create(
    db: &AsyncPgDb,
    data: &str,
    new: NewModel,
    weights: Weights,
) -> Result<tables::MlModel, Error> {
    let (db, data) = (db.clone(), data.to_owned());
    to_its_end(0, async move {
        create_as(new_ids(), &db, &data, new, weights).await
    })
    .await
}

/// New ids for a model and its first version.
pub fn new_ids() -> (String, String) {
    (new_id(), new_id())
}

/// [`create`] with these ids, so that who tries again writes the same files. It
/// ends with its caller: a try left behind would come in the way of the next
/// one.
pub async fn create_as(
    ids: (String, String),
    db: &AsyncPgDb,
    data: &str,
    new: NewModel,
    weights: Weights,
) -> Result<tables::MlModel, Error> {
    let mut m = new.row(&weights, ids);
    let live = weights_path(data, &m.id);
    let kept = version_path(data, &m.version_id);
    let files = [live.clone(), kept.clone()];
    aside(move || {
        weights::place(&weights, &live)?;
        link_or_copy(&live, &kept).inspect_err(|_| weights::remove(std::slice::from_ref(&live)))
    })
    .await
    .map_err(|e| internal("write weights", e))?;
    let tx = match insert(db, &mut m).await {
        Ok(tx) => tx,
        Err(e) => {
            aside(move || weights::remove(&files)).await;
            return Err(e);
        }
    };
    // When this fails the rows may be there all the same, so the files stay.
    tx.commit().await.map_err(db_err("commit"))?;
    Ok(m)
}

/// Adds a model and its first version, in the transaction it gives.
async fn insert(db: &AsyncPgDb, m: &mut tables::MlModel) -> Result<AsyncPgTx, Error> {
    let mut v = first_version(m);
    let tx = db.begin().await.map_err(db_err("begin"))?;
    let done = async {
        m.insert_async(&tx).await.map_err(db_err("insert model"))?;
        v.insert_async(&tx).await.map_err(db_err("insert version"))
    }
    .await;
    if let Err(e) = done {
        let _ = tx.rollback().await;
        return Err(e);
    }
    Ok(tx)
}

/// Makes a model answer with version `v`, one of its own, and ends the trial
/// it had, if any. `None` when the model is gone.
pub async fn use_version(
    db: &AsyncPgDb,
    data: &str,
    v: &tables::ModelVersion,
) -> Result<Option<tables::MlModel>, Error> {
    let (db, data, v) = (db.clone(), data.to_owned(), v.clone());
    to_its_end(0, async move {
        let tx = db.begin().await.map_err(db_err("begin"))?;
        match switch(&tx, &data, &v).await {
            Ok(true) => tx.commit().await.map_err(db_err("commit"))?,
            Ok(false) => {
                let _ = tx.rollback().await;
                return Ok(None);
            }
            Err(e) => {
                let _ = tx.rollback().await;
                return Err(e);
            }
        }
        model(&db, &v.model_id).await
    })
    .await
}

/// Puts `v` live with its model's row locked; false when the model is gone. A
/// version deleted since it was looked up isn't put live: its file goes with
/// it.
async fn switch<E>(tx: &E, data: &str, v: &tables::ModelVersion) -> Result<bool, Error>
where
    E: stormbreaker::aio::AsyncExecutor
        + stormbreaker::shard::Reaches<stormbreaker::shard::Unsharded>
        + ?Sized,
{
    if lock_model(tx, &v.model_id).await?.is_none() {
        return Ok(false);
    }
    let there = tables::ModelVersion::query()
        .filter(tables::ModelVersion::ID.eq(v.id.clone()))
        .exists_async(tx)
        .await
        .map_err(db_err("get version"))?;
    if !there {
        return Err(version_not_found(&v.id));
    }
    put_live(tx, data, v).await?;
    Ok(true)
}

/// Makes the model answer with `v`, in the transaction that has the model's row
/// locked. The file under the model's own name goes first; when the row then
/// doesn't change, nothing reads it.
pub async fn put_live<E>(tx: &E, data: &str, v: &tables::ModelVersion) -> Result<(), Error>
where
    E: stormbreaker::aio::AsyncExecutor
        + stormbreaker::shard::Reaches<stormbreaker::shard::Unsharded>
        + ?Sized,
{
    use tables::MlModel as M;
    let (from, to) = (version_path(data, &v.id), weights_path(data, &v.model_id));
    aside(move || link_or_copy(&from, &to))
        .await
        .map_err(|e| internal("write weights", e))?;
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
        M::PIECE.set(v.piece),
        M::SHOWN.set(v.shown),
        M::VERSION_ID.set(v.id.clone()),
        // A trial compares a version with the one live; a new live one
        // ends it, whether it is the version tried or not.
        M::TRIAL_VERSION_ID.set(String::new()),
        M::TRIAL_SHARE.set(0),
        M::TRIAL_SHADOW.set(false),
        M::TRIAL_START.set(None),
    ];
    M::query()
        .filter(M::ID.eq(v.model_id.clone()))
        .update_async(tx, sets)
        .await
        .map_err(db_err("put version live"))?;
    Ok(())
}

/// The fine-tunes that run on a model, by name.
pub async fn fine_tunes(db: &AsyncPgDb, id: &str) -> Result<Vec<tables::MlModel>, Error> {
    use tables::MlModel as M;
    M::query()
        .filter(M::BASE_MODEL_ID.eq(id.to_owned()))
        // Matches the partial index's.
        .filter(M::BASE_MODEL_ID.ne(String::new()))
        .order_by(M::NAME.asc())
        .order_by(M::ID.asc())
        .limit(1000)
        .all_async(db)
        .await
        .map_err(db_err("fine-tunes"))
}

/// What a model's going takes with it on the disk.
struct Files {
    files: Vec<PathBuf>,
    /// Folders of documents that only it can search.
    folders: Vec<PathBuf>,
}

async fn files_of(db: &AsyncPgDb, data: &str, id: &str) -> Result<Files, Error> {
    use tables::{Collection, ModelVersion, Scoring};
    let versions = ModelVersion::query()
        .filter(ModelVersion::MODEL_ID.eq(id.to_owned()))
        .all_async(db)
        .await
        .map_err(db_err("list versions"))?;
    let scored = Scoring::query()
        .filter(Scoring::MODEL_ID.eq(id.to_owned()))
        .limit(MOST_ROWS)
        .all_async(db)
        .await
        .map_err(db_err("model scorings"))?;
    let collections = Collection::query()
        .filter(Collection::EMBEDDING_MODEL_ID.eq(id.to_owned()))
        .limit(MOST_ROWS)
        .all_async(db)
        .await
        .map_err(db_err("model collections"))?;
    let mut files: Vec<PathBuf> = versions.iter().map(|v| version_path(data, &v.id)).collect();
    for s in &scored {
        files.extend([
            scorings::store::input_path(data, &s.id),
            scorings::store::result_path(data, &s.id),
            scorings::store::temp_path(data, &s.id),
        ]);
    }
    files.push(weights_path(data, id));
    Ok(Files {
        files,
        folders: collections
            .iter()
            .map(|c| documents::store::document_dir(data, &c.id))
            .collect(),
    })
}

/// Deletes a model, what the database keeps with it, and their files; false
/// when it is gone already.
pub async fn delete(db: &AsyncPgDb, data: &str, id: &str) -> Result<bool, Error> {
    let of = files_of(db, data, id).await?;
    let (db, id) = (db.clone(), id.to_owned());
    to_its_end(0, async move {
        let n = tables::MlModel::query()
            .filter(tables::MlModel::ID.eq(id))
            .delete_async(&db)
            .await
            .map_err(db_err("delete model"))?;
        if n == 0 {
            return Ok(false);
        }
        aside(move || {
            weights::remove(&of.files);
            for folder in of.folders {
                let _ = std::fs::remove_dir_all(folder);
            }
        })
        .await;
        Ok(true)
    })
    .await
}
