// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! A training run as the link carries it, and what came of it: the
//! conversions of internal/cluster/pool.go and internal/worker/builtin.go,
//! for the server that hands a run out and the worker that takes it.

use std::path::Path;

use mimir_api::mimir::v1 as pb;
use mimir_arch::layers::{self, Layer};
use mimir_arch::{rules, Spec};
use mimir_data::schema::Column;
use mimir_runtime::Map;
use mimir_training::settings::DayOff;
use mimir_training::{Base, DatasetKind, Epoch, Outcome, Report, Settings, Source, Task};

use crate::models::proto;

/// A count as the link carries it. None gets near the bounds.
fn small(n: usize) -> i32 {
    i32::try_from(n).unwrap_or(i32::MAX)
}

/// A count the link brought: 0 for one below it.
fn count(n: i32) -> usize {
    usize::try_from(n).unwrap_or(0)
}

/// The run `task` of a job as a worker is asked for it, still without a
/// task id.
pub fn to_link(job: &str, task: &Task<'_>) -> pb::TrainTask {
    let (source, base) = (task.source, task.base);
    let mut out = pb::TrainTask {
        job_id: job.to_owned(),
        architecture: task.arch.name.clone(),
        settings: Some(settings_to_link(&task.settings)),
        dataset_kind: pb::DatasetKind::from_number(source.kind as i32).unwrap_or_default(),
        target: source.target.clone(),
        columns: columns_to_link(&source.columns),
        history: history_to_link(&task.history),
        base_weights: base.map(|b| b.weights.bytes().to_vec()).unwrap_or_default(),
        base_labels: base.map(|b| b.labels.clone()).unwrap_or_default(),
        base_features: base.map(|b| b.features.clone()).unwrap_or_default(),
        ..pb::TrainTask::default()
    };
    let file = source.file.clone();
    if source.kind.archive() {
        out.archive = file;
    } else if source.kind == DatasetKind::Text {
        out.text = file;
        out.base_adapter = base.map(|b| b.adapter.clone()).unwrap_or_default();
    } else {
        out.csv = file;
    }
    out
}

/// How many bytes of files [`to_link`] would put in the message.
pub fn weight(task: &Task<'_>) -> usize {
    let base = task.base.map_or(0, |b| b.weights.len() + b.adapter.len());
    base.saturating_add(task.source.file.len())
}

fn settings_to_link(s: &Settings) -> pb::TrainingSettings {
    pb::TrainingSettings {
        epochs: small(s.epochs),
        batch_size: small(s.batch_size),
        learning_rate: s.learning_rate,
        hold_out: s.hold_out,
        layers: proto::layers(&s.layers),
        balance: s.balance,
        learn_all: s.learn_all,
        rules: proto::rules(&s.rules),
        groups: small(s.groups),
        study: s.study,
        also: proto::also(&s.also),
        days_off: s
            .days_off
            .iter()
            .map(|d| pb::DayOff {
                date: d.date.clone(),
                end_date: d.end.clone(),
                name: d.name.clone(),
                ..pb::DayOff::default()
            })
            .collect(),
        ..pb::TrainingSettings::default()
    }
}

/// The settings a worker was sent. A rule that is neither up nor down is
/// left out; the server checked them.
pub fn settings(s: pb::TrainingSettings) -> Settings {
    let layers: Vec<Layer> = s
        .layers
        .iter()
        .map(|l| match l.kind.as_str() {
            "dropout" => Layer::Dropout(l.rate),
            _ => Layer::Dense(count(l.units)),
        })
        .collect();
    let rules = s
        .rules
        .into_iter()
        .filter_map(|r| Some((r.column, rules::parse_direction(&r.direction).ok()?)))
        .collect();
    let days_off = s.days_off.into_iter().map(|d| DayOff {
        date: d.date,
        end: d.end_date,
        name: d.name,
    });
    Settings {
        epochs: count(s.epochs),
        batch_size: count(s.batch_size),
        learning_rate: s.learning_rate,
        hold_out: s.hold_out,
        layers: layers::format(&layers),
        balance: s.balance,
        learn_all: s.learn_all,
        rules: rules::format(&rules),
        also: s.also.join("\n"),
        groups: count(s.groups),
        days_off: days_off.collect(),
        study: s.study,
        ..Settings::default()
    }
}

/// Where the examples of a run a worker was sent are: taken out of `task`,
/// or the handwritten digits in the folder `digits`.
pub fn source(task: &mut pb::TrainTask, digits: &Path) -> Source {
    let kind = DatasetKind::of(task.dataset_kind as i32).unwrap_or_default();
    let file = match kind {
        DatasetKind::Mnist => Vec::new(),
        DatasetKind::Text => std::mem::take(&mut task.text),
        kind if kind.archive() => std::mem::take(&mut task.archive),
        _ => std::mem::take(&mut task.csv),
    };
    Source {
        kind,
        file,
        target: std::mem::take(&mut task.target),
        columns: columns(std::mem::take(&mut task.columns)),
        digits: digits.to_path_buf(),
    }
}

/// The model a run goes on from, taken out of `task`; none when it starts
/// afresh.
pub fn base(task: &mut pb::TrainTask) -> Result<Option<Base>, String> {
    let weights = std::mem::take(&mut task.base_weights);
    if weights.is_empty() {
        return Ok(None);
    }
    Ok(Some(Base {
        weights: Map::from_bytes(&weights).map_err(|e| e.to_string())?,
        labels: std::mem::take(&mut task.base_labels),
        features: std::mem::take(&mut task.base_features),
        adapter: std::mem::take(&mut task.base_adapter),
    }))
}

/// What a worker made, as it sends it.
pub fn made_to_link(made: Outcome) -> Result<pb::TrainResult, String> {
    let report = match &made.report {
        Some(report) => serde_json::to_vec(report).map_err(|e| e.to_string())?,
        None => Vec::new(),
    };
    let shape = &made.spec.input_shape;
    Ok(pb::TrainResult {
        weights: made.weights,
        history: history_to_link(&made.history),
        spec: Some(pb::ModelSpec {
            input_shape: shape.iter().map(|&n| n as i64).collect(),
            labels: made.spec.labels,
            features: made.features,
            columns: columns_to_link(&made.columns),
        }),
        fresh: made.fresh,
        report,
        devices: small(made.devices),
        ..pb::TrainResult::default()
    })
}

/// What a worker sent of a run that succeeded: Go's `resultOf`.
pub fn made(result: pb::TrainResult) -> Outcome {
    let spec = result.spec.unwrap_or_default();
    let shape = spec.input_shape.iter();
    Outcome {
        weights: result.weights,
        history: history(&result.history),
        spec: Spec {
            input_shape: shape.map(|&n| usize::try_from(n).unwrap_or(0)).collect(),
            labels: spec.labels,
            ..Spec::default()
        },
        columns: columns(proto::sized(spec.columns, &spec.features)),
        features: spec.features,
        fresh: result.fresh,
        report: report(&result.report),
        devices: count(result.devices),
    }
}

/// The run report a worker sent; none when it sent none.
fn report(json: &[u8]) -> Option<Report> {
    let report = serde_json::from_slice::<Report>(json).ok()?;
    (!report.kind.is_empty()).then_some(report)
}

/// The passes finished, as the link carries them.
pub fn history_to_link(history: &[Epoch]) -> Vec<pb::EpochResult> {
    history
        .iter()
        .map(|e| pb::EpochResult {
            epoch: small(e.epoch),
            loss: e.loss,
            accuracy: e.accuracy,
            val_loss: e.val_loss,
            duration_millis: e.millis,
            typical_error: e.mae,
        })
        .collect()
}

/// The passes finished, as the link brought them.
pub fn history(history: &[pb::EpochResult]) -> Vec<Epoch> {
    history
        .iter()
        .map(|e| Epoch {
            epoch: count(e.epoch),
            loss: e.loss,
            accuracy: e.accuracy,
            val_loss: e.val_loss,
            millis: e.duration_millis,
            mae: e.typical_error,
        })
        .collect()
}

fn columns_to_link(columns: &[Column]) -> Vec<pb::Column> {
    columns
        .iter()
        .map(|c| pb::Column {
            name: c.name.clone(),
            kind: c.kind.clone(),
            values: c.values.clone(),
            fill: c.fill,
            min: c.min,
            max: c.max,
            reads: c.reads.clone(),
            blank: c.blank,
            dims: small(c.dims),
            when: c.when,
        })
        .collect()
}

fn columns(columns: Vec<pb::Column>) -> Vec<Column> {
    columns
        .into_iter()
        .map(|c| Column {
            name: c.name,
            kind: c.kind,
            values: c.values,
            fill: c.fill,
            min: c.min,
            max: c.max,
            reads: c.reads,
            blank: c.blank,
            dims: count(c.dims),
            when: c.when,
        })
        .collect()
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn column() -> Column {
        Column {
            name: "city".into(),
            kind: "category".into(),
            values: vec!["Bandung".into(), "Medan".into()],
            fill: 1.5,
            min: -1.0,
            max: 9.0,
            reads: "comma".into(),
            blank: true,
            dims: 0,
            when: true,
        }
    }

    fn epoch() -> Epoch {
        Epoch {
            epoch: 3,
            loss: 0.5,
            accuracy: 0.75,
            val_loss: 0.6,
            millis: 12,
            mae: 0.1,
        }
    }

    #[test]
    fn a_run_arrives_as_it_was_sent() {
        let settings = Settings {
            epochs: 7,
            batch_size: 32,
            learning_rate: 0.01,
            hold_out: 0.2,
            layers: "dense:64,dropout:0.1,dense:32".into(),
            balance: true,
            learn_all: true,
            rules: r#"{"age":"up","debt":"down"}"#.into(),
            also: "height\nweight".into(),
            groups: 4,
            study: true,
            days_off: vec![DayOff {
                date: "2026-12-25".into(),
                end: "2026-12-26".into(),
                name: "Christmas".into(),
            }],
            ..Settings::default()
        };
        let base = Base {
            weights: Map::from_bytes(&[1, 2]).unwrap(),
            labels: vec!["yes".into()],
            features: vec!["age".into()],
            adapter: Vec::new(),
        };
        for kind in [
            DatasetKind::Table,
            DatasetKind::Photos,
            DatasetKind::PhotoTable,
            DatasetKind::Text,
            DatasetKind::Sounds,
            DatasetKind::Boxes,
        ] {
            let source = Source {
                kind,
                file: b"a,b\n1,2\n".to_vec(),
                target: "b".into(),
                columns: vec![column()],
                digits: "digits".into(),
            };
            let mut sent = to_link(
                "job",
                &Task {
                    arch: mimir_arch::lookup("table-mlp").unwrap(),
                    source: &source,
                    settings: settings.clone(),
                    history: vec![epoch()],
                    checkpoints: None,
                    base: Some(&base),
                    group: None,
                },
            );
            assert_eq!(super::source(&mut sent, Path::new("digits")), source);
            let got = super::base(&mut sent).unwrap().unwrap();
            assert_eq!(got.weights.bytes(), [1, 2]);
            assert_eq!(
                (got.labels, got.features),
                (base.labels.clone(), base.features.clone())
            );
            assert_eq!(super::settings(sent.settings.unwrap()), settings);
            assert_eq!(history(&sent.history), [epoch()]);
            assert_eq!((&*sent.job_id, &*sent.architecture), ("job", "table-mlp"));
        }
    }

    #[test]
    fn what_was_made_arrives_as_it_was_sent() {
        let made = Outcome {
            weights: vec![1, 2, 3],
            history: vec![epoch()],
            spec: Spec {
                input_shape: vec![1, 28, 28],
                labels: vec!["no".into(), "yes".into()],
                ..Spec::default()
            },
            features: vec!["city=Bandung".into()],
            columns: vec![column()],
            fresh: true,
            report: Some(Report {
                kind: "class".into(),
                examples: 48,
                accuracy: 0.9,
                ..Report::default()
            }),
            devices: 2,
        };
        let sent = made_to_link(made.clone()).unwrap();
        assert_eq!(super::made(sent), made);
        // One without a report, or with one that says nothing.
        for report in [&b""[..], b"{}", b"nonsense"] {
            let result = pb::TrainResult {
                report: report.to_vec(),
                ..pb::TrainResult::default()
            };
            assert_eq!(super::made(result).report, None);
        }
    }

    #[test]
    fn a_text_column_gets_its_size_from_the_features() {
        let features: Vec<String> = (0..200).map(|n| format!("note#{n}")).collect();
        let result = pb::TrainResult {
            spec: Some(pb::ModelSpec {
                features,
                columns: vec![pb::Column {
                    name: "note".into(),
                    kind: "text".into(),
                    ..pb::Column::default()
                }],
                ..pb::ModelSpec::default()
            }),
            ..pb::TrainResult::default()
        };
        assert_eq!(made(result).columns[0].dims, 200);
    }
}
