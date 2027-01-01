// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! A model as its row in the database describes it, made ready to be
//! asked.

use std::path::PathBuf;

use mimir_arch::media::Shown;
use mimir_arch::registry::output;
use mimir_arch::{Architecture, Spec};
use mimir_data::schema::{Column, TEXT, TEXT_DIMS};
use mimir_runtime::Cutoff;
use mimir_store as tables;

use crate::models::keep::live_weights;
use crate::models::store::version_path;

/// A model ready to be asked.
#[derive(Clone, Debug)]
pub struct Ready {
    pub id: String,
    pub name: String,
    /// The version whose weights these are.
    pub version_id: String,
    pub kind: Architecture,
    pub spec: Spec,
    pub columns: Vec<Column>,
    pub features: Vec<String>,
    /// How a yes or no model picks its answer; off for the others.
    pub cutoff: Cutoff,
    /// The only worker it runs on, or "" for anywhere.
    pub worker_id: String,
    /// What the caches know it by: its id, or another name for a version on
    /// trial, so that both stay loaded.
    pub key: String,
    /// Changes with the weights.
    pub weights: String,
    pub file: PathBuf,
    /// Above 0, the size of the pieces it cuts a photo into, each of which
    /// it answers (see [`mimir_arch::answer::of_pieces`]).
    pub piece: usize,
    /// How it is shown a photo: as those it learned from were.
    pub shown: Shown,
}

fn sizes(shape: &[i64]) -> Vec<usize> {
    shape
        .iter()
        .map(|&d| usize::try_from(d).unwrap_or(0))
        .collect()
}

/// A model's columns as its row keeps them. Workers used to send columns back
/// without the width of a text column, which is then counted from the names of
/// the numbers the model reads.
pub fn columns(m: &tables::MlModel) -> Vec<Column> {
    let kept = m.columns.as_array().map(Vec::as_slice).unwrap_or_default();
    let mut all: Vec<Column> = kept.iter().map(Column::from_json).collect();
    for c in &mut all {
        if c.kind == TEXT && c.dims == 0 {
            let n = width(&c.name, &m.features);
            if n > TEXT_DIMS {
                c.dims = n;
            }
        }
    }
    all
}

/// How many of the features, in order, are of the text column `name`.
fn width(name: &str, features: &[String]) -> usize {
    let mut n = 0;
    for f in features {
        let part = f.strip_prefix(name).and_then(|f| f.strip_prefix('#'));
        if part.is_some_and(|p| p == n.to_string()) {
            n += 1;
        }
    }
    n
}

/// The built-in shape and labels of a kind that has them, else the model's
/// own.
fn resolve(kind: &Architecture, shape: &[i64], labels: &[String]) -> Spec {
    if kind.fixed() {
        return Spec {
            input_shape: kind.input_shape.clone(),
            labels: kind.labels.clone(),
            ..Spec::default()
        };
    }
    Spec {
        input_shape: sizes(shape),
        labels: labels.to_vec(),
        ..Spec::default()
    }
}

/// The cut-off a model with these labels answers by.
fn cutoff(m: &tables::MlModel, kind: &Architecture, labels: &[String]) -> Cutoff {
    let c = Cutoff {
        label: m.cutoff_label.clone(),
        percent: m.cutoff_percent,
    };
    if kind.answers == output::CLASS && c.fits(labels) {
        c
    } else {
        Cutoff::default()
    }
}

impl Ready {
    /// The live version of model m, of this kind, whose files are in the
    /// data folder `data`.
    pub async fn live(data: &str, m: &tables::MlModel, kind: &Architecture) -> Ready {
        Ready::with(live_weights(data, m).await, m, kind)
    }

    /// Model m, of this kind, as its row describes it, with the weights in
    /// `file`.
    pub(crate) fn with(file: PathBuf, m: &tables::MlModel, kind: &Architecture) -> Ready {
        let spec = resolve(kind, &m.input_shape, &m.labels);
        Ready {
            id: m.id.clone(),
            name: m.name.clone(),
            version_id: m.version_id.clone(),
            cutoff: cutoff(m, kind, &spec.labels),
            columns: columns(m),
            features: m.features.clone(),
            worker_id: m.worker_id.clone(),
            key: m.id.clone(),
            weights: m.sha256.clone(),
            file,
            piece: usize::try_from(m.piece).unwrap_or(0),
            shown: Shown::of(m.shown),
            kind: kind.clone(),
            spec,
        }
    }

    /// Another version of the model: `m` with that version's shape, labels,
    /// columns, features and sum, and `m.version_id` its id. The caches
    /// know it by `key`.
    pub fn version(data: &str, m: &tables::MlModel, kind: &Architecture, key: &str) -> Ready {
        Ready {
            key: key.to_owned(),
            ..Ready::with(version_path(data, &m.version_id), m, kind)
        }
    }

    /// Whether it reads the column called name.
    pub fn reads(&self, name: &str) -> bool {
        if self.columns.is_empty() {
            return self.features.iter().any(|f| f == name);
        }
        self.columns.iter().any(|c| c.name == name)
    }

    /// The names of the columns it reads.
    pub fn column_names(&self) -> Vec<String> {
        if self.columns.is_empty() {
            return self.features.clone();
        }
        self.columns.iter().map(|c| c.name.clone()).collect()
    }

    /// Whether one worker alone may run it.
    pub fn pinned(&self) -> bool {
        !self.worker_id.is_empty()
    }
}
