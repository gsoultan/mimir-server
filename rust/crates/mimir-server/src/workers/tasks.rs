// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! A training run as a worker is sent it, and what it sends back. The server's
//! half is training/wire.rs.

use std::path::Path;

use mimir_api::mimir::v1 as pb;
use mimir_arch::layers::{self, Layer};
use mimir_arch::rules;
use mimir_runtime::Map;
use mimir_training::settings::DayOff;
use mimir_training::{Base, DatasetKind, Outcome, Report, Settings, Source};

use crate::training::wire;

/// A count the link brought: 0 for one below it.
fn count(n: i32) -> usize {
    usize::try_from(n).unwrap_or(0)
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
        look_closely: count(s.look_closely),
        keep_together: s.keep_together,
        rules: rules::format(&rules),
        also: s.also.join("\n"),
        groups: count(s.groups),
        days_off: days_off.collect(),
        study: s.study,
        ..Settings::default()
    }
}

/// Where the examples of a run a worker was sent are: taken out of `task`,
/// or the handwritten digits in the folder `digits`. What doesn't fit in memory
/// is kept in the folder `spare` for as long as it learns.
pub fn source(task: &mut pb::TrainTask, digits: &Path, spare: &Path) -> Source {
    let kind = DatasetKind::of(task.dataset_kind as i32).unwrap_or_default();
    let file = match kind {
        DatasetKind::Mnist => Vec::new(),
        DatasetKind::Text => std::mem::take(&mut task.text),
        kind if kind.archive() => std::mem::take(&mut task.archive),
        _ => std::mem::take(&mut task.csv),
    };
    let columns = std::mem::take(&mut task.columns);
    Source {
        kind,
        file: file.into(),
        target: std::mem::take(&mut task.target),
        columns: columns.into_iter().map(wire::column_back).collect(),
        digits: digits.to_path_buf(),
        spare: Some(spare.to_path_buf()),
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
        weights: Map::keep(weights),
        labels: std::mem::take(&mut task.base_labels),
        features: std::mem::take(&mut task.base_features),
        adapter: std::mem::take(&mut task.base_adapter),
    }))
}

/// What a worker made, as it sends it.
pub fn made(made: Outcome) -> pb::TrainResult {
    let shape = made.spec.input_shape.iter();
    let report = made.report.as_ref().map(Report::to_json);
    pb::TrainResult {
        weights: made.weights,
        history: wire::epochs(&made.history),
        spec: Some(pb::ModelSpec {
            input_shape: shape.map(|&n| i64::try_from(n).unwrap_or(0)).collect(),
            labels: made.spec.labels,
            features: made.features,
            columns: made.columns.iter().map(wire::column).collect(),
        }),
        fresh: made.fresh,
        report: report.unwrap_or_default().into_bytes(),
        devices: i32::try_from(made.devices).unwrap_or(0),
        ..pb::TrainResult::default()
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use mimir_arch::Spec;
    use mimir_cluster::{File, Lesson};
    use mimir_data::schema::Column;
    use mimir_training::{Epoch, Task};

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

    /// The task a worker gets, with each file in its place.
    fn arrived(lesson: Lesson<'_>) -> pb::TrainTask {
        let mut task = lesson.task;
        for (file, bytes) in lesson.files {
            let place = match file {
                File::Csv => &mut task.csv,
                File::Text => &mut task.text,
                File::Archive => &mut task.archive,
                File::BaseWeights => &mut task.base_weights,
                File::BaseAdapter => &mut task.base_adapter,
            };
            assert!(place.is_empty(), "{file:?} twice");
            *place = bytes.to_vec();
        }
        task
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
            keep_together: "customer".into(),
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
            adapter: vec![3],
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
                file: b"a,b\n1,2\n".to_vec().into(),
                target: "b".into(),
                columns: vec![column()],
                digits: "digits".into(),
                spare: Some("spare".into()),
            };
            let task = Task {
                arch: mimir_arch::lookup("table-mlp").unwrap(),
                source: &source,
                settings: settings.clone(),
                history: vec![epoch()],
                checkpoints: None,
                base: Some(&base),
                ready: None,
                group: None,
            };
            let lesson = wire::lesson("job", &task);
            // They are the run's own, not copies.
            let mut from = lesson.files.iter().map(|(_, bytes)| bytes.as_ptr());
            assert_eq!(from.next(), Some(source.file.as_ptr()));
            assert_eq!(from.next(), Some(base.weights.bytes().as_ptr()));
            let mut sent = arrived(lesson);
            let took = super::source(&mut sent, Path::new("digits"), Path::new("spare"));
            assert_eq!(took, source);
            let got = super::base(&mut sent).unwrap().unwrap();
            assert_eq!(got.weights.bytes(), [1, 2]);
            // Only a language model has an adapter to go on from.
            let adapter = if kind == DatasetKind::Text { 1 } else { 0 };
            assert_eq!(got.adapter.len(), adapter, "{kind:?}");
            assert_eq!(
                (got.labels, got.features),
                (base.labels.clone(), base.features.clone())
            );
            assert_eq!(super::settings(sent.settings.unwrap()), settings);
            assert_eq!(wire::history(sent.history), [epoch()]);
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
        assert_eq!(wire::outcome(super::made(made.clone())), made);
        let unscored = Outcome {
            report: None,
            ..made
        };
        assert_eq!(wire::outcome(super::made(unscored.clone())), unscored);
    }
}
