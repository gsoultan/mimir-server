// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Models, versions, runs and their reports as the API shows them: Go's
//! `toProto`, `versionProto`, `jobProto`, `reportProto` and `fileProto`,
//! reading the rows as internal/store reads them.

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use mimir_api::google::protobuf::Timestamp;
use mimir_api::mimir::v1 as pb;
use mimir_arch::Architecture;
use mimir_store as tables;
use serde_json::{Map, Number, Value};

use super::archs::{self, Registry};
use crate::accounts::service::timestamp;

/// Go's `schema.TextDims`: how many numbers a text column becomes unless
/// it says otherwise.
pub const TEXT_DIMS: i32 = 128;

/// Go's `timestamppb.New(time.Time{})`: what a time that was never set
/// shows as where Go writes it anyway.
pub fn zero_time() -> Timestamp {
    Timestamp {
        seconds: -62_135_596_800,
        nanos: 0,
    }
}

fn str_of(v: &Value, k: &str) -> String {
    v[k].as_str().unwrap_or("").to_owned()
}

fn strs_of(v: &Value, k: &str) -> Vec<String> {
    v[k].as_array()
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

fn f64_of(v: &Value, k: &str) -> f64 {
    v[k].as_f64().unwrap_or(0.0)
}

fn i64_of(v: &Value, k: &str) -> i64 {
    v[k].as_i64().unwrap_or(0)
}

/// An int field Go keeps as `int` and the API as `int32`.
fn i32_of(v: &Value, k: &str) -> i32 {
    i64_of(v, k) as i32
}

fn bool_of(v: &Value, k: &str) -> bool {
    v[k].as_bool().unwrap_or(false)
}

fn f64s_of(v: &Value, k: &str) -> Vec<f64> {
    v[k].as_array()
        .map(|a| a.iter().filter_map(Value::as_f64).collect())
        .unwrap_or_default()
}

fn i64s_of(v: &Value) -> Vec<i64> {
    v.as_array()
        .map(|a| a.iter().filter_map(Value::as_i64).collect())
        .unwrap_or_default()
}

fn list<'a>(v: &'a Value, k: &str) -> &'a [Value] {
    v[k].as_array().map(Vec::as_slice).unwrap_or(&[])
}

/// Go's `fromDoc[schema.Column]` and `columnsProto`.
pub fn columns_of(v: &Value) -> Vec<pb::Column> {
    let Some(a) = v.as_array() else {
        return Vec::new();
    };
    a.iter()
        .map(|c| pb::Column {
            name: str_of(c, "name"),
            kind: str_of(c, "kind"),
            values: strs_of(c, "values"),
            fill: f64_of(c, "fill"),
            min: f64_of(c, "min"),
            max: f64_of(c, "max"),
            reads: str_of(c, "reads"),
            blank: bool_of(c, "blank"),
            dims: i32_of(c, "dims"),
            when: bool_of(c, "when"),
        })
        .collect()
}

/// Go's `schema.Sized`: a text column that says nothing of its size takes
/// as many numbers as the features named after it, when more than
/// [`TEXT_DIMS`].
pub fn sized(mut cols: Vec<pb::Column>, features: &[String]) -> Vec<pb::Column> {
    for c in &mut cols {
        if c.kind != "text" || c.dims > 0 {
            continue;
        }
        let mut n: i32 = 0;
        let prefix = format!("{}#", c.name);
        for f in features {
            if f.strip_prefix(&prefix) == Some(n.to_string().as_str()) {
                n += 1;
            }
        }
        if n > TEXT_DIMS {
            c.dims = n;
        }
    }
    cols
}

/// A model's or version's columns as Go reads them.
pub fn columns(v: &Value, features: &[String]) -> Vec<pb::Column> {
    sized(columns_of(v), features)
}

/// A float as Go's encoding/json writes it into a document: whole ones
/// without a fraction.
fn number(x: f64) -> Value {
    if x.fract() == 0.0 && x.abs() < 1e15 {
        Value::Number(Number::from(x as i64))
    } else {
        Number::from_f64(x)
            .map(Value::Number)
            .unwrap_or(Value::Null)
    }
}

/// Go's `doc(cols)`: columns as `json.Marshal` writes `schema.Column`,
/// empty fields left out; none is `[]`.
pub fn columns_doc(cols: &[pb::Column]) -> Value {
    Value::Array(
        cols.iter()
            .map(|c| {
                let mut o = Map::new();
                o.insert("name".into(), Value::String(c.name.clone()));
                o.insert("kind".into(), Value::String(c.kind.clone()));
                if !c.values.is_empty() {
                    o.insert(
                        "values".into(),
                        Value::Array(c.values.iter().cloned().map(Value::String).collect()),
                    );
                }
                for (k, x) in [("fill", c.fill), ("min", c.min), ("max", c.max)] {
                    if x != 0.0 {
                        o.insert(k.into(), number(x));
                    }
                }
                if !c.reads.is_empty() {
                    o.insert("reads".into(), Value::String(c.reads.clone()));
                }
                if c.blank {
                    o.insert("blank".into(), Value::Bool(true));
                }
                if c.dims != 0 {
                    o.insert("dims".into(), Value::Number(Number::from(c.dims)));
                }
                if c.when {
                    o.insert("when".into(), Value::Bool(true));
                }
                Value::Object(o)
            })
            .collect(),
    )
}

/// Go's `Trial.On`.
pub fn trial_on(m: &tables::MlModel) -> bool {
    !m.trial_version_id.is_empty()
}

/// Go's `runtime.Cutoff.Fits`: on, two labels, and one of them.
pub fn cutoff_fits(label: &str, percent: i32, labels: &[String]) -> bool {
    !label.is_empty()
        && (1..=99).contains(&percent)
        && labels.len() == 2
        && labels.iter().any(|l| l == label)
}

/// Go's `cutoffFor`: the cut-off a model answers by, if any.
pub fn cutoff_for(m: &tables::MlModel, a: &Architecture, labels: &[String]) -> Option<pb::Cutoff> {
    if a.answers != archs::CLASS || !cutoff_fits(&m.cutoff_label, m.cutoff_percent, labels) {
        return None;
    }
    Some(pb::Cutoff {
        label: m.cutoff_label.clone(),
        percent: m.cutoff_percent,
    })
}

/// Go's `isLanguage`.
pub fn is_language(m: &tables::MlModel, reg: &Registry) -> bool {
    reg.lookup(&m.architecture)
        .is_some_and(|a| a.answers == archs::WRITTEN)
}

/// Go's `APIName`: the name in lower case, every run of other signs a
/// dash, without dashes or dots at the ends.
pub fn api_name(name: &str) -> String {
    let mut out = String::new();
    let mut run = false;
    for c in name.to_lowercase().chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() || c == '.' {
            out.push(c);
            run = false;
        } else if !run {
            out.push('-');
            run = true;
        }
    }
    out.trim_matches(|c| c == '-' || c == '.').to_owned()
}

fn file_use(n: i32) -> pb::FileUse {
    pb::FileUse::from_number(n).unwrap_or_default()
}

/// Go's `toProto`.
pub fn model_proto(m: &tables::MlModel, reg: &Registry) -> pb::Model {
    let a = reg.lookup(&m.architecture);
    let mut out = pb::Model {
        id: m.id.clone(),
        name: m.name.clone(),
        description: m.description.clone(),
        architecture: m.architecture.clone(),
        status: pb::ModelStatus::Ready,
        size_bytes: m.size_bytes,
        create_time: Some(timestamp(m.create_time)),
        update_time: Some(timestamp(m.update_time)),
        features: m.features.clone(),
        job_id: m.job_id.clone(),
        accuracy: m.accuracy,
        worker_id: m.worker_id.clone(),
        columns: columns(&m.columns, &m.features),
        on_device: m.on_device,
        version: m.sha256.clone(),
        version_id: m.version_id.clone(),
        base_model_id: m.base_model_id.clone(),
        new_version_share: m.new_version_share,
        review_below: m.review_below,
        retrain_on_alert: m.retrain_on_alert,
        renewal: Some(pb::Renewal {
            every_seconds: m.renew_every_seconds,
            r#use: file_use(m.renew_use),
            ..pb::Renewal::default()
        }),
        ..pb::Model::default()
    };
    if a.is_some_and(|a| a.answers == archs::WRITTEN) {
        out.language = Some(pb::LanguageSettings {
            instructions: m.instructions.clone(),
            temperature: m.temperature as f32,
            max_tokens: m.max_tokens,
            api_name: api_name(&m.name),
        });
    }
    if trial_on(m) {
        out.trial = Some(pb::ModelTrial {
            version_id: m.trial_version_id.clone(),
            share: m.trial_share,
            shadow: m.trial_shadow,
            start_time: Some(m.trial_start.map(timestamp).unwrap_or_else(zero_time)),
        });
    }
    let (shape, labels) = archs::resolve(a, &m.input_shape, &m.labels);
    out.input_shape = shape.into_owned();
    out.labels = labels.to_vec();
    if let Some(a) = a {
        out.cutoff = cutoff_for(m, a, labels);
    }
    out
}

/// Go's `versionProto`.
pub fn version_proto(v: &tables::ModelVersion, live: bool) -> pb::ModelVersion {
    pb::ModelVersion {
        id: v.id.clone(),
        number: v.number,
        source: pb::ModelVersionSource::from_number(v.source).unwrap_or_default(),
        create_time: Some(timestamp(v.create_time)),
        size_bytes: v.size_bytes,
        sha256: v.sha256.clone(),
        accuracy: v.accuracy,
        job_id: v.job_id.clone(),
        note: v.note.clone(),
        live,
    }
}

/// Go's `fileProto`: an example file, with the version its pass made
/// when `v` is set.
pub fn file_proto(
    f: &tables::ExampleFile,
    v: Option<&tables::ModelVersion>,
    live_version: &str,
) -> pb::ExampleFile {
    let mut out = pb::ExampleFile {
        id: f.id.clone(),
        file_name: f.file_name.clone(),
        r#use: file_use(f.use_),
        rows: f.rows,
        added_rows: f.added_rows,
        duplicates: f.duplicates,
        created_by: f.created_by.clone(),
        create_time: Some(timestamp(f.create_time)),
        job_id: f.job_id.clone(),
        ..pb::ExampleFile::default()
    };
    if let Some(v) = v {
        out.version_number = v.number;
        out.live = v.id == live_version;
        out.accuracy = v.accuracy;
    }
    out
}

/// Go's `RenewGrace`: how long after a newer file was due the model is
/// late.
const RENEW_GRACE_SECS: i64 = 2 * 24 * 3600;

/// Go's `renewDue`: when the next file is due, and whether it is late.
pub fn renew_due(
    every_secs: i64,
    last: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> Option<(DateTime<Utc>, bool)> {
    let last = last?;
    if every_secs <= 0 {
        return None;
    }
    let due = last + chrono::Duration::seconds(every_secs);
    let grace_ms = (RENEW_GRACE_SECS * 1000).min(every_secs * 1000 / 2);
    Some((due, now > due + chrono::Duration::milliseconds(grace_ms)))
}

/// Go's `renewalProto`.
pub fn renewal_proto(
    m: &tables::MlModel,
    last: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> pb::Renewal {
    let mut out = pb::Renewal {
        every_seconds: m.renew_every_seconds,
        r#use: file_use(m.renew_use),
        last_file_time: last.map(timestamp),
        ..pb::Renewal::default()
    };
    if let Some((due, late)) = renew_due(m.renew_every_seconds, last, now) {
        out.due_time = Some(timestamp(due));
        out.late = late;
    }
    out
}

/// Go's `arch.ParseLayers` as `cluster.LayersToProto` takes it: what
/// parses, even when the checks refuse it; nothing when it doesn't parse.
pub fn layers(s: &str) -> Vec<pb::Layer> {
    if s.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    for p in s.split(',') {
        let Some((kind, v)) = p.split_once(':') else {
            return Vec::new();
        };
        match kind {
            "dense" => match v.parse::<i64>() {
                Ok(n) => out.push(pb::Layer {
                    kind: kind.to_owned(),
                    units: n as i32,
                    rate: 0.0,
                }),
                Err(_) => return Vec::new(),
            },
            "dropout" => match crate::plain::go_parse_float(v) {
                Some(r) => out.push(pb::Layer {
                    kind: kind.to_owned(),
                    units: 0,
                    rate: r,
                }),
                None => return Vec::new(),
            },
            _ => return Vec::new(),
        }
    }
    out
}

/// Go's `arch.ParseRules` as `cluster.RulesToProto` takes it: the rules by
/// column name; nothing when they don't parse.
pub fn rules(s: &str) -> Vec<pb::ColumnRule> {
    if s.is_empty() {
        return Vec::new();
    }
    let Ok(Value::Object(m)) = serde_json::from_str::<Value>(s) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (c, d) in &m {
        let dir = match d.as_str() {
            Some("up") => "up",
            Some("down") => "down",
            _ => return Vec::new(),
        };
        out.push(pb::ColumnRule {
            column: c.clone(),
            direction: dir.to_owned(),
        });
    }
    out.sort_by(|a, b| a.column.cmp(&b.column));
    out
}

/// Go's `arch.ParseAlso`: one column a line.
pub fn also(s: &str) -> Vec<String> {
    s.split('\n')
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_owned)
        .collect()
}

/// Go's `readDaysOff` and `cluster.DaysOffToProto`.
pub fn days_off(v: &Value) -> Vec<pb::DayOff> {
    let Some(a) = v.as_array() else {
        return Vec::new();
    };
    if a.iter().any(|d| !d.is_object()) {
        return Vec::new();
    }
    a.iter()
        .map(|d| pb::DayOff {
            date: str_of(d, "date"),
            end_date: str_of(d, "end_date"),
            name: str_of(d, "name"),
            ..pb::DayOff::default()
        })
        .collect()
}

/// Go's `fromDoc[Epoch]`.
pub fn history(v: &Value) -> Vec<pb::EpochResult> {
    let Some(a) = v.as_array() else {
        return Vec::new();
    };
    a.iter()
        .map(|e| pb::EpochResult {
            epoch: i32_of(e, "epoch"),
            loss: f64_of(e, "loss"),
            accuracy: f64_of(e, "accuracy"),
            val_loss: f64_of(e, "val_loss"),
            duration_millis: i64_of(e, "millis"),
            typical_error: f64_of(e, "mae"),
        })
        .collect()
}

/// Go's `accuracy`: the last epoch's.
pub fn accuracy(j: &tables::TrainingJob) -> f64 {
    j.history
        .as_array()
        .and_then(|a| a.last())
        .map(|e| f64_of(e, "accuracy"))
        .unwrap_or(0.0)
}

/// Go's `jobProto`.
pub fn job_proto(j: &tables::TrainingJob, dataset_name: &str) -> pb::Job {
    pb::Job {
        id: j.id.clone(),
        name: j.name.clone(),
        description: j.description.clone(),
        architecture: j.architecture.clone(),
        dataset_id: j.dataset_id.clone(),
        dataset_name: dataset_name.to_owned(),
        settings: Some(pb::TrainingSettings {
            epochs: j.epochs as i32,
            batch_size: j.batch_size as i32,
            learning_rate: j.learning_rate,
            hold_out: j.hold_out,
            layers: layers(&j.layers),
            balance: j.balance,
            learn_all: j.learn_all,
            rules: rules(&j.rules),
            groups: j.groups as i32,
            workers: j.workers as i32,
            also: also(&j.also),
            days_off: days_off(&j.days_off),
            ..pb::TrainingSettings::default()
        }),
        status: pb::JobStatus::from_number(j.status).unwrap_or_default(),
        error: j.error.clone(),
        epoch: j.epoch as i32,
        model_id: j.model_id.clone(),
        worker: j.worker.clone(),
        created_by: j.created_by.clone(),
        repeat_seconds: j.repeat_seconds,
        parent_id: j.parent_id.clone(),
        forecast_id: j.forecast_id.clone(),
        base_model_id: j.base_model_id.clone(),
        note: j.note.clone(),
        run_on: j.run_on.clone(),
        min_new_rows: j.min_new_rows,
        trained_rows: j.trained_rows,
        check_note: j.check_note.clone(),
        start_from_model_id: j.start_from.clone(),
        create_time: Some(timestamp(j.create_time)),
        accuracy: accuracy(j),
        steps_per_epoch: j.steps_per_epoch as i32,
        step: j.step as i32,
        start_time: j.start_time.map(timestamp),
        end_time: j.end_time.map(timestamp),
        next_run_time: j.next_run.filter(|_| j.repeat_seconds > 0).map(timestamp),
        check_time: j.check_time.map(timestamp),
        history: history(&j.history),
        ..pb::Job::default()
    }
}

/// Go's `reportProto`, from the report a run keeps (Go's `reportOf`: none
/// without a kind).
pub fn report_proto(r: &Value) -> Option<pb::RunReport> {
    let kind = str_of(r, "kind");
    if kind.is_empty() {
        return None;
    }
    let mut out = pb::RunReport {
        kind,
        examples: i64_of(r, "examples"),
        on_training: bool_of(r, "on_training"),
        millis_per_example: f64_of(r, "ms_per_example"),
        size_bytes: i64_of(r, "size_bytes"),
        accuracy: f64_of(r, "accuracy"),
        macro_f1: f64_of(r, "macro_f1"),
        log_loss: f64_of(r, "log_loss"),
        mae: f64_of(r, "mae"),
        rmse: f64_of(r, "rmse"),
        r2: f64_of(r, "r2"),
        within10: f64_of(r, "within10"),
        k: i32_of(r, "k"),
        hit_at: f64s_of(r, "hit_at"),
        mrr: f64_of(r, "mrr"),
        ndcg: f64_of(r, "ndcg"),
        made: i64_of(r, "made"),
        left: i64_of(r, "left"),
        parts: i32_of(r, "parts"),
        skipped: i64_of(r, "skipped"),
        benchmark: i64_of(r, "benchmark"),
        taught_rows: i64_of(r, "taught_rows"),
        held_back: i64_of(r, "held_back"),
        query_seen: i64_of(r, "query_seen"),
        query_kept: i64_of(r, "query_kept"),
        learned_all: bool_of(r, "learned_all"),
        accuracy_low: f64_of(r, "accuracy_low"),
        accuracy_high: f64_of(r, "accuracy_high"),
        mae_low: f64_of(r, "mae_low"),
        mae_high: f64_of(r, "mae_high"),
        baseline: f64_of(r, "baseline"),
        baseline_label: str_of(r, "baseline_label"),
        copies: i64_of(r, "copies"),
        ap50: f64_of(r, "ap50"),
        ap75: f64_of(r, "ap75"),
        tokens: i64_of(r, "tokens"),
        before_accuracy: f64_of(r, "before_accuracy"),
        before_loss: f64_of(r, "before_loss"),
        learned: i64s_of(&r["learned"]),
        plan_logged: f64_of(r, "plan_logged"),
        plan_value: f64_of(r, "plan_value"),
        plan_low: f64_of(r, "plan_low"),
        plan_high: f64_of(r, "plan_high"),
        plan_effective: f64_of(r, "plan_effective"),
        plan_agrees: f64_of(r, "plan_agrees"),
        plan_steps: f64_of(r, "plan_steps"),
        across: strs_of(r, "across"),
        up: strs_of(r, "up"),
        tag: str_of(r, "tag"),
        shown: f64_of(r, "shown"),
        mape: f64_of(r, "mape"),
        base_mae: f64_of(r, "base_mae"),
        base_rmse: f64_of(r, "base_rmse"),
        base_mape: f64_of(r, "base_mape"),
        base_within10: f64_of(r, "base_within10"),
        balanced_accuracy: f64_of(r, "balanced_accuracy"),
        auc: f64_of(r, "auc"),
        base_log_loss: f64_of(r, "base_log_loss"),
        ..pb::RunReport::default()
    };
    let t = &r["taught"];
    if t.is_object() {
        out.taught = Some(pb::TaughtScores {
            examples: i64_of(t, "examples"),
            accuracy: f64_of(t, "accuracy"),
            balanced_accuracy: f64_of(t, "balanced_accuracy"),
            mae: f64_of(t, "mae"),
            r2: f64_of(t, "r2"),
        });
    }
    let m = &r["method"];
    if m.is_object() {
        out.method = Some(pb::SearchMethod {
            kind: str_of(m, "kind"),
            trees: i32_of(m, "trees"),
            metric: str_of(m, "metric"),
            parts: list(m, "parts")
                .iter()
                .map(|p| pb::SearchPart {
                    kind: str_of(p, "kind"),
                    weight: f64_of(p, "weight"),
                    trees: i32_of(p, "trees"),
                })
                .collect(),
            trials: list(m, "trials")
                .iter()
                .map(|t| pb::SearchTrial {
                    kind: str_of(t, "kind"),
                    settings: t["settings"]
                        .as_object()
                        .map(|o| {
                            o.iter()
                                .map(|(k, v)| (k.clone(), v.as_f64().unwrap_or(0.0)))
                                .collect::<HashMap<String, f64>>()
                        })
                        .unwrap_or_default(),
                    score: f64_of(t, "score"),
                    plain: f64_of(t, "plain"),
                    millis: i64_of(t, "ms"),
                    failed: bool_of(t, "failed"),
                })
                .collect(),
        });
    }
    out.story = story_proto(&r["story"]);
    out.spots = list(r, "spots")
        .iter()
        .map(|s| pb::MapSpot {
            x: f64_of(s, "x"),
            y: f64_of(s, "y"),
            tag: str_of(s, "tag"),
        })
        .collect();
    out.classes = list(r, "classes")
        .iter()
        .map(|c| pb::ClassScore {
            label: str_of(c, "label"),
            precision: f64_of(c, "precision"),
            recall: f64_of(c, "recall"),
            f1: f64_of(c, "f1"),
            support: i64_of(c, "support"),
            ap: f64_of(c, "ap"),
            auc: f64_of(c, "auc"),
        })
        .collect();
    out.confusion = list(r, "confusion")
        .iter()
        .map(|row| pb::ConfusionRow {
            counts: i64s_of(row),
        })
        .collect();
    out.points = list(r, "points")
        .iter()
        .map(|p| pb::GuessPoint {
            real: f64_of(p, "real"),
            guess: f64_of(p, "guess"),
        })
        .collect();
    out.curves = list(r, "curves")
        .iter()
        .map(|c| pb::AnswerCurve {
            label: str_of(c, "label"),
            real: i64s_of(&c["real"]),
            other: i64s_of(&c["other"]),
        })
        .collect();
    let g = &r["groups"];
    if g.is_object() {
        out.groups = Some(pb::GroupReport {
            rows: i64_of(g, "rows"),
            chosen: i32_of(g, "chosen"),
            forced: bool_of(g, "forced"),
            kept: f64_of(g, "kept"),
            fits: list(g, "fits")
                .iter()
                .map(|f| pb::GroupFit {
                    k: i32_of(f, "k"),
                    score: f64_of(f, "score"),
                    method: str_of(f, "method"),
                })
                .collect(),
            groups: list(g, "groups")
                .iter()
                .map(|s| pb::GroupSummary {
                    name: str_of(s, "name"),
                    rows: i64_of(s, "rows"),
                    fit: f64_of(s, "fit"),
                    fit_bins: i64s_of(&s["fit_bins"]),
                    traits: list(s, "traits")
                        .iter()
                        .map(|t| pb::GroupTrait {
                            column: str_of(t, "column"),
                            kind: str_of(t, "kind"),
                            value: str_of(t, "value"),
                            group: f64_of(t, "group"),
                            all: f64_of(t, "all"),
                            z: f64_of(t, "z"),
                        })
                        .collect(),
                })
                .collect(),
            points: list(g, "points")
                .iter()
                .map(|p| pb::GroupPoint {
                    x: f64_of(p, "x") as f32,
                    y: f64_of(p, "y") as f32,
                    group: i32_of(p, "group"),
                    fit: f64_of(p, "fit") as f32,
                })
                .collect(),
        });
    }
    let st = &r["study"];
    if st.is_object() {
        out.study = Some(pb::StudyReport {
            fits: i32_of(st, "fits"),
            splits: f64s_of(st, "splits"),
            ran: i32_of(st, "ran"),
            unbalanced: bool_of(st, "unbalanced"),
            by_date: str_of(st, "by_date"),
            curve: list(st, "curve")
                .iter()
                .map(|p| pb::StudyPoint {
                    rows: i64_of(p, "rows"),
                    test: f64_of(p, "test"),
                    learned: f64_of(p, "learned"),
                })
                .collect(),
            passes: list(st, "passes")
                .iter()
                .map(|p| pb::StudyPass {
                    pass: i32_of(p, "pass"),
                    test: f64_of(p, "test"),
                    learned: f64_of(p, "learned"),
                })
                .collect(),
        });
    }
    fill_bases(&mut out);
    Some(out)
}

/// Go's `fillBases`: the plain guesses and the scores older reports left
/// out, worked out from what they have.
pub fn fill_bases(out: &mut pb::RunReport) {
    if out.base_rmse == 0.0 && out.rmse > 0.0 && out.r2 < 1.0 {
        out.base_rmse = out.rmse / (1.0 - out.r2).sqrt();
    }
    if out.kind != "class" && out.kind != "ranked" {
        return;
    }
    if out.balanced_accuracy == 0.0 {
        let (mut sum, mut n) = (0.0, 0);
        for c in &out.classes {
            if c.support > 0 {
                sum += c.recall;
                n += 1;
            }
        }
        if n > 0 {
            out.balanced_accuracy = sum / f64::from(n);
        }
    }
    if out.auc == 0.0 {
        if out.classes.len() == 2 {
            out.auc = out.classes.get(1).map_or(0.0, |c| c.auc);
        } else {
            let (mut sum, mut n) = (0.0, 0);
            for c in &out.classes {
                if c.auc > 0.0 {
                    sum += c.auc;
                    n += 1;
                }
            }
            if n > 0 {
                out.auc = sum / f64::from(n);
            }
        }
    }
    if out.base_log_loss == 0.0 {
        let total: f64 = out.classes.iter().map(|c| c.support as f64).sum();
        for c in &out.classes {
            if c.support > 0 && total > 0.0 {
                let p = c.support as f64 / total;
                out.base_log_loss -= p * p.ln();
            }
        }
    }
}

/// Go's `storyProto`.
fn story_proto(s: &Value) -> Option<pb::RunStory> {
    if !s.is_object() {
        return None;
    }
    let m = &s["map"];
    Some(pb::RunStory {
        rows: i64_of(s, "rows"),
        kept: i64_of(s, "kept"),
        kept_by: str_of(s, "keptBy"),
        answer: str_of(s, "answer"),
        mean: f64_of(s, "mean"),
        labels: strs_of(s, "labels"),
        shares: f64s_of(s, "shares"),
        focus: i32_of(s, "focus"),
        family: str_of(s, "family"),
        trees: i32_of(s, "trees"),
        columns: list(s, "columns")
            .iter()
            .map(|c| pb::StoryColumn {
                name: str_of(c, "name"),
                kind: str_of(c, "kind"),
            })
            .collect(),
        drawn: list(s, "drawn")
            .iter()
            .map(|t| pb::StoryTree {
                nodes: list(t, "nodes")
                    .iter()
                    .map(|n| pb::StoryNode {
                        column: str_of(n, "column"),
                        at: f64_of(n, "at"),
                        r#in: strs_of(n, "in"),
                        is: str_of(n, "is"),
                        left: i32_of(n, "left"),
                        right: i32_of(n, "right"),
                        rows: i64_of(n, "rows"),
                        value: f64_of(n, "value"),
                    })
                    .collect(),
                paths: i64s_of(&t["paths"]).into_iter().map(|p| p as i32).collect(),
            })
            .collect(),
        weights: list(s, "weights")
            .iter()
            .map(|w| pb::StoryWeight {
                column: str_of(w, "column"),
                value: str_of(w, "value"),
                per: str_of(w, "per"),
                weight: f64_of(w, "weight"),
            })
            .collect(),
        map: m.is_object().then(|| pb::StoryMap {
            x: str_of(m, "x"),
            y: str_of(m, "y"),
            points: list(m, "points")
                .iter()
                .map(|p| pb::StoryPoint {
                    x: f64_of(p, "x"),
                    y: f64_of(p, "y"),
                    a: f64_of(p, "a"),
                })
                .collect(),
        }),
        clues: list(s, "clues")
            .iter()
            .map(|c| pb::StoryClue {
                column: str_of(c, "column"),
                value: str_of(c, "value"),
                above: bool_of(c, "above"),
                mean: str_of(c, "mean"),
                times: f64_of(c, "times"),
            })
            .collect(),
        examples: list(s, "examples")
            .iter()
            .map(|e| pb::StoryRow {
                cells: strs_of(e, "cells"),
                answer: str_of(e, "answer"),
                guess: f64_of(e, "guess"),
            })
            .collect(),
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn text_columns_take_their_size_from_the_features() {
        let mut features: Vec<String> = (0..200).map(|i| format!("note#{i}")).collect();
        features.push("age".into());
        let cols = columns(
            &json!([{"name":"note","kind":"text"},{"name":"age","kind":"number","max":60}]),
            &features,
        );
        assert_eq!(cols[0].dims, 200);
        assert_eq!(cols[1].dims, 0);
        let few: Vec<String> = (0..10).map(|i| format!("note#{i}")).collect();
        assert_eq!(
            columns(&json!([{"name":"note","kind":"text"}]), &few)[0].dims,
            0
        );
        assert_eq!(
            columns_doc(&cols),
            json!([{"name":"note","kind":"text","dims":200},{"name":"age","kind":"number","max":60}])
        );
        assert_eq!(columns_doc(&[]), json!([]));
    }

    #[test]
    fn api_names_as_go_makes_them() {
        assert_eq!(api_name("My Chat  Bot v2.1!"), "my-chat-bot-v2.1");
        assert_eq!(api_name("--Ünïcode--"), "n-code");
        assert_eq!(api_name("..x.."), "x");
    }

    #[test]
    fn settings_parse_as_go_parses_them() {
        let l = layers("dense:64,dropout:0.2,dense:+8");
        assert_eq!(l.len(), 3);
        assert_eq!(l[2].units, 8);
        assert!((l[1].rate - 0.2).abs() < 1e-12);
        // The checks refuse 0 units, but what parsed still shows.
        assert_eq!(layers("dense:0").len(), 1);
        assert!(layers("dense:x").is_empty());
        assert!(layers("conv:3").is_empty());
        assert!(layers("").is_empty());
        let r = rules(r#"{"price":"down","age":"up"}"#);
        assert_eq!(r[0].column, "age");
        assert_eq!(r[1].direction, "down");
        assert!(rules(r#"{"a":"sideways"}"#).is_empty());
        assert_eq!(also(" a \n\n b\n"), vec!["a", "b"]);
        assert_eq!(
            days_off(&json!([{"date":"2026-01-01","name":"New year"}]))[0].name,
            "New year"
        );
        assert!(days_off(&json!("x")).is_empty());
    }

    #[test]
    fn renewals_fall_due_as_go_says() {
        let last = DateTime::parse_from_rfc3339("2026-01-01T00:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let day = 86400;
        let (due, late) = renew_due(7 * day, Some(last), last + chrono::Duration::days(8)).unwrap();
        assert_eq!(due, last + chrono::Duration::days(7));
        assert!(!late);
        let (_, late) = renew_due(7 * day, Some(last), last + chrono::Duration::days(10)).unwrap();
        assert!(late);
        // A daily file is late half a day after it was due.
        let (_, late) = renew_due(day, Some(last), last + chrono::Duration::hours(37)).unwrap();
        assert!(late);
        assert!(renew_due(0, Some(last), last).is_none());
        assert!(renew_due(day, None, last).is_none());
    }

    #[test]
    fn reports_fill_in_what_older_ones_left_out() {
        let r = report_proto(&json!({
            "kind": "class", "examples": 10, "rmse": 0.0,
            "classes": [
                {"label":"no","precision":1,"recall":0.5,"f1":0.6,"support":3,"auc":0.7},
                {"label":"yes","precision":1,"recall":1,"f1":1,"support":1,"auc":0.8}
            ]
        }))
        .unwrap();
        assert!((r.balanced_accuracy - 0.75).abs() < 1e-12);
        assert!((r.auc - 0.8).abs() < 1e-12);
        let want = -(0.75f64 * 0.75f64.ln() + 0.25 * 0.25f64.ln());
        assert!((r.base_log_loss - want).abs() < 1e-12);
        let n = report_proto(&json!({"kind":"number","rmse":2.0,"r2":0.75})).unwrap();
        assert!((n.base_rmse - 4.0).abs() < 1e-12);
        assert!(report_proto(&json!({})).is_none());
    }
}
