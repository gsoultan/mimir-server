// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! A run on its way to a worker and back, as internal/cluster's
//! `trainTask` and `resultOf` write and read it.

use mimir_api::mimir::v1 as pb;
use mimir_arch::Spec;
use mimir_training::settings::DayOff;
use mimir_training::{DatasetKind, Epoch, Outcome, Report, Settings, Task};

use crate::datasets::schema::{Column, TEXT_DIMS};
use crate::models::proto;

fn i32_of(n: usize) -> i32 {
    i32::try_from(n).unwrap_or(i32::MAX)
}

fn size(n: impl TryInto<usize>) -> usize {
    n.try_into().unwrap_or(0)
}

fn settings(s: &Settings) -> pb::TrainingSettings {
    pb::TrainingSettings {
        epochs: i32_of(s.epochs),
        batch_size: i32_of(s.batch_size),
        learning_rate: s.learning_rate,
        hold_out: s.hold_out,
        layers: proto::layers(&s.layers),
        balance: s.balance,
        rules: proto::rules(&s.rules),
        groups: i32_of(s.groups),
        study: s.study,
        also: proto::also(&s.also),
        days_off: s.days_off.iter().map(day_off).collect(),
        learn_all: s.learn_all,
        ..pb::TrainingSettings::default()
    }
}

fn day_off(d: &DayOff) -> pb::DayOff {
    pb::DayOff {
        date: d.date.clone(),
        end_date: d.end.clone(),
        name: d.name.clone(),
        ..pb::DayOff::default()
    }
}

/// How the passes over the examples went, for the wire.
pub fn epochs(h: &[Epoch]) -> Vec<pb::EpochResult> {
    h.iter()
        .map(|e| pb::EpochResult {
            epoch: i32_of(e.epoch),
            loss: e.loss,
            accuracy: e.accuracy,
            val_loss: e.val_loss,
            duration_millis: e.millis,
            typical_error: e.mae,
        })
        .collect()
}

/// The same, back.
pub fn history(h: Vec<pb::EpochResult>) -> Vec<Epoch> {
    h.into_iter()
        .map(|e| Epoch {
            epoch: size(e.epoch),
            loss: e.loss,
            accuracy: e.accuracy,
            val_loss: e.val_loss,
            millis: e.duration_millis,
            mae: e.typical_error,
        })
        .collect()
}

/// A column, for the wire.
pub fn column(c: &Column) -> pb::Column {
    pb::Column {
        name: c.name.clone(),
        kind: c.kind.clone(),
        values: c.values.clone(),
        fill: c.fill,
        min: c.min,
        max: c.max,
        reads: c.reads.clone(),
        blank: c.blank,
        dims: i32_of(c.dims),
        when: c.when,
    }
}

/// The same, back.
pub fn column_back(c: pb::Column) -> Column {
    Column {
        name: c.name,
        kind: c.kind,
        values: c.values,
        fill: c.fill,
        min: c.min,
        max: c.max,
        reads: c.reads,
        blank: c.blank,
        dims: size(c.dims),
        when: c.when,
    }
}

/// Go's `schema.Sized`: a text column that says nothing of its size takes
/// as many numbers as there are features named after it, when that is more
/// than usual.
pub fn sized(mut columns: Vec<Column>, features: &[String]) -> Vec<Column> {
    for c in &mut columns {
        if c.kind != "text" || c.dims > 0 {
            continue;
        }
        let mut n = 0usize;
        for f in features {
            let number = f.strip_prefix(c.name.as_str());
            let number = number.and_then(|f| f.strip_prefix('#'));
            if number.is_some_and(|f| *f == n.to_string()) {
                n += 1;
            }
        }
        if n > TEXT_DIMS {
            c.dims = n;
        }
    }
    columns
}

/// How many bytes of files [`task`] would put in the message.
pub fn weight(t: &Task<'_>) -> usize {
    let base = t
        .base
        .map_or(0, |b| b.weights.bytes().len() + b.adapter.len());
    base.saturating_add(t.source.file.len())
}

/// The message that asks a worker to teach t.
pub fn task(job: &str, t: &Task<'_>) -> pb::TrainTask {
    let (base, source) = (t.base, t.source);
    let mut out = pb::TrainTask {
        job_id: job.to_owned(),
        architecture: t.arch.name.clone(),
        settings: Some(settings(&t.settings)),
        dataset_kind: pb::DatasetKind::from_number(source.kind as i32).unwrap_or_default(),
        target: source.target.clone(),
        columns: source.columns.iter().map(column).collect(),
        history: epochs(&t.history),
        base_weights: base.map(|b| b.weights.bytes().to_vec()).unwrap_or_default(),
        base_labels: base.map(|b| b.labels.clone()).unwrap_or_default(),
        base_features: base.map(|b| b.features.clone()).unwrap_or_default(),
        ..pb::TrainTask::default()
    };
    match source.kind {
        DatasetKind::Text => {
            out.text = source.file.clone();
            out.base_adapter = base.map(|b| b.adapter.clone()).unwrap_or_default();
        }
        kind if kind.archive() => out.archive = source.file.clone(),
        _ => out.csv = source.file.clone(),
    }
    out
}

/// What a worker's result made.
pub fn outcome(r: pb::TrainResult) -> Outcome {
    let spec = r.spec.unwrap_or_default();
    let columns = spec.columns.into_iter().map(column_back).collect();
    // A report without a kind is none: an older worker sent something else.
    let report = std::str::from_utf8(&r.report)
        .ok()
        .and_then(Report::from_json)
        .filter(|r| !r.kind.is_empty());
    Outcome {
        weights: r.weights,
        history: history(r.history),
        spec: Spec {
            input_shape: spec.input_shape.into_iter().map(size).collect(),
            labels: spec.labels,
            ..Spec::default()
        },
        columns: sized(columns, &spec.features),
        features: spec.features,
        fresh: r.fresh,
        report,
        devices: size(r.devices),
    }
}
