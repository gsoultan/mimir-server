// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The models runs start from and make: the rows of `models` and their
//! versions, and their files in the data folder. A run waits for a database
//! that is away ([`Side::insist`]) rather than lose what it learned.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use mimir_arch::media::Shown;
use mimir_runtime::{open_weights, Map};
use mimir_store as tables;
use mimir_training::exam::{Cutoff, Question};
use mimir_training::jobs::{Model, Version};
use mimir_training::{Error, Models, Result};
use serde_json::{json, Value};

use super::datasets::from_api;
use super::rows::read;
use super::side::{Side, SOON};
use super::taught::{add_version, made_by};
use super::wire::sized;
use crate::accounts::store::new_id;
use crate::datasets::fixes::columns;
use crate::datasets::schema::Column;
use crate::models::keep::{self, Chat, NewModel};
use crate::models::store;
use crate::models::weights::{spill, Weights};

/// How long storing a model may take.
const STORE: Duration = Duration::from_secs(5 * 60);

pub struct StoredModels {
    pub side: Arc<Side>,
    /// The data folder.
    pub data: String,
}

/// A row as the queue sees it.
pub fn model_of(m: tables::MlModel) -> Model {
    Model {
        columns: sized(columns(&m.columns), &m.features),
        language: json!({
            "instructions": m.instructions,
            "temperature": m.temperature,
            "max_tokens": m.max_tokens,
        }),
        input_shape: shape(&m.input_shape),
        cutoff: Cutoff {
            label: m.cutoff_label,
            percent: m.cutoff_percent,
        },
        id: m.id,
        name: m.name,
        description: m.description,
        architecture: m.architecture,
        job_id: m.job_id,
        team_id: m.team_id.unwrap_or_default(),
        worker_id: m.worker_id,
        base_model_id: m.base_model_id,
        accuracy: m.accuracy,
        labels: m.labels,
        features: m.features,
        new_version_share: m.new_version_share,
        piece: usize::try_from(m.piece).unwrap_or(0),
        shown: Shown::of(m.shown),
    }
}

fn shape(s: &[i64]) -> Vec<usize> {
    s.iter().map(|&n| usize::try_from(n).unwrap_or(0)).collect()
}

/// The chat settings a run passes on, from [`model_of`]'s; the usual ones
/// when it has none.
fn chat(v: &Value) -> Chat {
    if v.is_null() {
        return Chat::default();
    }
    let max = v["max_tokens"].as_i64().unwrap_or_default();
    Chat {
        instructions: v["instructions"].as_str().unwrap_or_default().to_owned(),
        temperature: v["temperature"].as_f64().unwrap_or_default(),
        max_tokens: i32::try_from(max).unwrap_or_default(),
    }
}

/// What a run knows of the model it made.
fn taught(m: &Model) -> NewModel {
    let side = |&n: &usize| i64::try_from(n).unwrap_or(i64::MAX);
    NewModel {
        name: m.name.clone(),
        description: m.description.clone(),
        architecture: m.architecture.clone(),
        team_id: m.team_id.clone(),
        input_shape: m.input_shape.iter().map(side).collect(),
        labels: m.labels.clone(),
        features: m.features.clone(),
        columns: Value::Array(m.columns.iter().map(Column::to_json).collect()),
        job_id: m.job_id.clone(),
        accuracy: m.accuracy,
        worker_id: m.worker_id.clone(),
        base_model_id: m.base_model_id.clone(),
        chat: chat(&m.language),
        piece: i64::try_from(m.piece).unwrap_or(0),
        shown: m.shown.number(),
    }
}

/// Writes weights beside the models, to be moved to their place. This is
/// the queue's own thread, which may wait for the disk.
fn spilled(data: &str, b: &[u8]) -> Result<Weights> {
    let written = std::fs::create_dir_all(Path::new(data).join("models"));
    let written = written.and_then(|()| spill(data, b));
    written.map_err(|e| Error::other(format!("store: write weights: {e}")))
}

/// A saved test question as the exam asks it.
pub fn question_of(q: tables::TestQuestion) -> Question {
    Question {
        id: q.id,
        fields: read(q.fields),
        label: q.label,
        value: q.value,
    }
}

impl Models for StoredModels {
    fn model(&self, id: &str) -> Result<Model> {
        self.side.insist(|| {
            let id = id.to_owned();
            self.side.ask(SOON, async move |desk| {
                let found = store::model(&desk.db().await?, &id).await;
                let found = found.map_err(from_api)?;
                found.map(model_of).ok_or(Error::NotFound)
            })
        })
    }

    fn weights(&self, id: &str) -> Result<Map> {
        let path = self.side.insist(|| {
            let id = id.to_owned();
            self.side.ask(SOON, async move |desk| {
                let found = store::model(&desk.db().await?, &id).await;
                let m = found.map_err(from_api)?.ok_or(Error::NotFound)?;
                Ok(keep::live_weights(desk.data(), &m).await)
            })
        })?;
        match path.try_exists() {
            Ok(false) => Err(Error::NotFound),
            Err(e) => Err(Error::other(e.to_string())),
            Ok(true) => open_weights(&path).map_err(|e| Error::other(e.to_string())),
        }
    }

    fn create(&self, m: &Model, weights: &[u8]) -> Result<String> {
        let ids = keep::new_ids();
        self.side.insist(|| {
            let ids = ids.clone();
            let (new, w) = (taught(m), spilled(&self.data, weights)?);
            self.side.ask(STORE, async move |desk| {
                let db = desk.db().await?;
                let before = made_by(&db, &new.job_id, None).await.map_err(from_api)?;
                if let Some(v) = before {
                    return Ok(v.model_id);
                }
                let made = keep::create_as(ids, &db, desk.data(), new, w).await;
                let made = made.map_err(from_api)?;
                desk.core.shared.changes.bump();
                Ok(made.id)
            })
        })
    }

    fn add_version(
        &self,
        id: &str,
        m: &Model,
        weights: &[u8],
        live: bool,
        note: &str,
    ) -> Result<Version> {
        let as_id = new_id();
        self.side.insist(|| {
            let (id, as_id, note) = (id.to_owned(), as_id.clone(), note.to_owned());
            let made = (taught(m), spilled(&self.data, weights)?);
            self.side.ask(STORE, async move |desk| {
                let db = desk.db().await?;
                let ids = (id.as_str(), as_id);
                let made = add_version(&db, desk.data(), ids, made, live, note).await;
                let made = made.map_err(from_api)?.ok_or(Error::NotFound)?;
                desk.core.shared.changes.bump();
                Ok(Version {
                    id: made.id,
                    number: made.number.into(),
                })
            })
        })
    }

    fn start_trial(&self, id: &str, version: &str, share: i32) -> Result<()> {
        self.side.insist(|| {
            let (id, version) = (id.to_owned(), version.to_owned());
            self.side.ask(SOON, async move |desk| {
                let db = desk.db().await?;
                let v = store::version(&db, &id, &version).await;
                let v = v.map_err(from_api)?.ok_or(Error::NotFound)?;
                let started = store::start_trial(&db, desk.data(), &id, &v, share, false).await;
                started.map_err(from_api)?.ok_or(Error::NotFound)?;
                desk.core.shared.changes.bump();
                Ok(())
            })
        })
    }

    fn questions(&self, id: &str) -> Result<Vec<Question>> {
        self.side.insist(|| {
            let id = id.to_owned();
            self.side.ask(SOON, async move |desk| {
                let kept = store::test_questions(&desk.db().await?, &id).await;
                let kept = kept.map_err(from_api)?;
                Ok(kept.into_iter().map(question_of).collect())
            })
        })
    }
}
