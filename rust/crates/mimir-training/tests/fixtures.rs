// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Teaches every kind the Go server taught, from the same data with the
//! same settings, and sets the runs side by side.
//!
//! What a run reads, keeps aside and counts must be the same; what it
//! learned only about as good, as trees and starting weights differ.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::io::Read;
use std::path::{Path, PathBuf};

use common::kind;
use flate2::read::GzDecoder;
use mimir_data::schema::Column;
use mimir_training::{fit, DatasetKind, Error, Nobody, Outcome, Settings, Source};
use serde_json::{json, Value};

/// Kinds that take minutes, and gigabytes, without the optimizer: they are
/// tried only when MIMIR_ONLY names one.
const SLOW: [&str; 3] = ["find-things", "photo-mobilenet", "photo-resnet"];

/// Kinds that try several models and keep the best, which can be another
/// one here than in Go; what a report says of the one kept differs then.
const PICKS: [&str; 4] = ["number-auto", "number-either", "table-auto", "table-either"];

/// The parts of a report that say what was learned from and scored, not
/// how well.
const SAME: [&str; 17] = [
    "kind",
    "examples",
    "on_training",
    "made",
    "left",
    "skipped",
    "taught_rows",
    "held_back",
    "learned_all",
    "copies",
    "learned",
    "baseline",
    "baseline_label",
    "base_mae",
    "base_rmse",
    "base_within10",
    "base_log_loss",
];

/// What reports say now and Go's didn't. Nor did those of networks say how many
/// rows were held back: they chose by the rows kept aside for scoring.
const NEW: [&str; 3] = ["right", "sureness", "held_back"];

/// Scores that may be this much worse, and no more, and those better low,
/// by this share of Go's.
const HIGH: [(&str, f64); 4] = [
    ("accuracy", 0.04),
    ("balanced_accuracy", 0.04),
    ("auc", 0.03),
    ("r2", 0.04),
];
const LOW: [(&str, f64); 3] = [("mae", 0.1), ("rmse", 0.1), ("log_loss", 0.25)];

fn fixtures() -> Option<PathBuf> {
    std::env::var_os("MIMIR_FIXTURES").map(PathBuf::from)
}

fn unzip(path: &Path) -> Vec<u8> {
    let file = std::fs::File::open(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let mut out = Vec::new();
    GzDecoder::new(file).read_to_end(&mut out).unwrap();
    out
}

/// A run of the Go server and what it was taught from.
struct Was {
    name: String,
    about: Value,
    source: Source,
}

fn read(dir: &Path, name: &str) -> Option<Was> {
    let about = unzip(&dir.join(format!("{name}.json.gz")));
    let about: Value = serde_json::from_slice(&about).unwrap();
    if about["report"].is_null() {
        return None;
    }
    let known = about["known"].as_array().map(Vec::as_slice);
    let source = Source {
        kind: DatasetKind::of(about["kind"].as_i64().unwrap() as i32).unwrap(),
        file: unzip(&dir.join(about["data"].as_str().unwrap())).into(),
        target: about["target"].as_str().unwrap_or_default().to_owned(),
        columns: known
            .unwrap_or_default()
            .iter()
            .map(Column::from_json)
            .collect(),
        ..Source::default()
    };
    Some(Was {
        name: name.to_owned(),
        about,
        source,
    })
}

fn teach(w: &Was) -> Result<Outcome, Error> {
    let settings: Settings = serde_json::from_value(w.about["settings"].clone()).unwrap();
    let settings = Settings {
        // As Go picked the examples it kept aside.
        by_count: true,
        ..settings
    };
    fit(&common::task(&w.name, &w.source, settings), &Nobody)
}

/// Null for a list that is empty.
fn or_null(v: Value) -> Value {
    match &v {
        Value::Array(a) if a.is_empty() => Value::Null,
        _ => v,
    }
}

/// What of a run isn't as Go's was.
fn apart(w: &Was, got: &Outcome) -> Vec<String> {
    let mut out = Vec::new();
    let mut same = |what: &str, got: &Value, want: &Value| {
        let near = match (got.as_f64(), want.as_f64()) {
            (Some(g), Some(w)) => (g - w).abs() <= 1e-9 * w.abs().max(1.0),
            _ => got == want,
        };
        if !near {
            let cut = |v: &Value| v.to_string().chars().take(300).collect::<String>();
            out.push(format!("{what}: {} and not {}", cut(got), cut(want)));
        }
    };
    let was = &w.about["report"];
    let report = got.report.as_ref().unwrap().to_json();
    let report: Value = serde_json::from_str(&report).unwrap();
    let columns = w.about["columns"].as_array().map(Vec::as_slice);
    let columns: Vec<Column> = columns
        .unwrap_or_default()
        .iter()
        .map(Column::from_json)
        .collect();
    assert_eq!(got.columns, columns, "{}", w.name);
    let labels = |v: &Value| match report["groups"].is_null() {
        true => v.clone(),
        // Groups come in the order they were found in.
        false => {
            let name = |v: &Value| v.as_str().unwrap()[8..].to_owned();
            let mut all: Vec<String> = v.as_array().unwrap().iter().map(name).collect();
            all.sort_unstable();
            json!(all)
        }
    };
    same(
        "labels",
        &labels(&json!(got.spec.labels)),
        &labels(&w.about["labels"]),
    );
    same("shape", &json!(got.spec.input_shape), &w.about["shape"]);
    same(
        "features",
        &or_null(json!(got.features)),
        &w.about["features"],
    );
    let epochs = |v: &Value| v.as_array().map(Vec::len);
    let history = json!(got.history);
    assert!(epochs(&history).unwrap() <= epochs(&w.about["history"]).unwrap().max(1));
    let family = |r: &Value| match PICKS.contains(&w.name.as_str()) {
        true => r["method"]["kind"].clone(),
        false => r["story"]["family"].clone(),
    };
    let other = family(&report) != family(was);
    let newly = |part: &str| NEW.contains(&part) && was[part].is_null();
    for part in SAME.iter().filter(|p| !newly(p)) {
        if !other || *part != "held_back" {
            same(part, &report[part], &was[part]);
        }
    }
    let story = [
        "rows", "kept", "columns", "labels", "shares", "answer", "family",
    ];
    for part in story.iter().filter(|_| !other) {
        same(part, &report["story"][part], &was["story"][part]);
    }
    let supports = |r: &Value| -> Vec<Value> {
        let all = r["classes"].as_array().map(Vec::as_slice);
        all.unwrap_or_default()
            .iter()
            .map(|c| json!([c["label"], c["support"]]))
            .collect()
    };
    same("classes", &json!(supports(&report)), &json!(supports(was)));
    same(
        "taught",
        &report["taught"]["examples"],
        &was["taught"]["examples"],
    );
    // The report has the same parts, whatever is in them.
    let parts = |v: &Value| -> Vec<String> {
        let all = v.as_object().unwrap();
        all.keys().filter(|k| !newly(k)).cloned().collect()
    };
    if !other {
        same("parts", &json!(parts(&report)), &json!(parts(was)));
    }
    // Chance moves a score more the fewer examples it is of: two models that
    // are right three times in four are about this far apart.
    let few = 0.6 / (report["examples"].as_f64().unwrap()).sqrt();
    let score = |part: &str| Some((report[part].as_f64()?, was[part].as_f64()?));
    for (part, by) in HIGH {
        let far = score(part).filter(|(got, want)| *got < want - by - few);
        out.extend(far.map(|(got, want)| format!("{part}: {got}, Go's {want}")));
    }
    for (part, by) in LOW {
        let far = score(part).filter(|(got, want)| *got > want * (1.0 + by) + few);
        out.extend(far.map(|(got, want)| format!("{part}: {got}, Go's {want}")));
    }
    out
}

#[test]
fn every_kind_does_as_well_as_the_go_server() {
    let Some(dir) = fixtures() else {
        println!("set MIMIR_FIXTURES to run");
        return;
    };
    let only = std::env::var("MIMIR_ONLY").unwrap_or_default();
    let mut names: Vec<String> = std::fs::read_dir(&dir)
        .unwrap()
        .filter_map(|f| f.unwrap().file_name().into_string().ok())
        .filter_map(|f| f.strip_suffix(".json.gz").map(str::to_owned))
        .filter(|n| n.contains(&only))
        .collect();
    names.sort_unstable();
    let mut wrong = Vec::new();
    for w in names.iter().filter_map(|n| read(&dir, n)) {
        if only.is_empty() && SLOW.contains(&w.name.as_str()) {
            continue;
        }
        let got = match teach(&w) {
            Ok(got) => got,
            Err(e) => {
                wrong.push(format!("{}: {e}", w.name));
                continue;
            }
        };
        assert_eq!(kind(&w.name).name, w.name);
        let r = got.report.as_ref().unwrap();
        let was = &w.about["report"];
        for (part, now) in [("accuracy", r.accuracy), ("r2", r.r2), ("mae", r.mae)] {
            if was[part].is_number() {
                println!(
                    "{} {part} {now:.4}, Go's {:.4}",
                    w.name,
                    was[part].as_f64().unwrap()
                );
            }
        }
        wrong.extend(apart(&w, &got).iter().map(|m| format!("{}: {m}", w.name)));
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
