// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Models the Go server taught, put where the server under test finds
//! them, and what they were asked. Those too big to keep with the code are
//! in the folder MIMIR_FIXTURES names.

#![allow(
    dead_code,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::io::Read;
use std::path::{Path, PathBuf};

use serde_json::{json, Value};
use sha2::Digest;

use super::common::*;

/// One question the Go code answered.
pub struct Asked {
    pub fields: Value,
    /// A photo or a sound, as base64.
    pub file: String,
    pub input: Vec<f32>,
    pub output: Vec<f32>,
}

impl Asked {
    /// The body of a `Predict` of model `id`.
    pub fn body(&self, id: &str, sound: bool) -> Value {
        let mut b = json!({"modelId": id, "fields": self.fields});
        if !self.file.is_empty() {
            b[if sound { "sound" } else { "photo" }] = json!(self.file);
        }
        b
    }
}

pub struct Taught {
    pub row: tables::MlModel,
    pub asked: Vec<Asked>,
    pub sound: bool,
    pub answers: String,
    /// Whether this server can ask it: some kinds are still being moved
    /// from Go.
    pub known: bool,
}

fn unzip(path: &Path) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let file = std::fs::File::open(path).ok()?;
    let mut from = flate2::read::GzDecoder::new(file);
    from.read_to_end(&mut out).ok()?;
    Some(out)
}

/// The folders the taught models are in.
pub fn dirs() -> Vec<PathBuf> {
    let mut dirs = vec![PathBuf::from(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../mimir-arch/testdata/models"
    ))];
    dirs.extend(std::env::var_os("MIMIR_FIXTURES").map(PathBuf::from));
    dirs
}

/// The names of the taught models there are.
pub fn names() -> Vec<String> {
    let files = dirs().into_iter().filter_map(|d| std::fs::read_dir(d).ok());
    let mut all: Vec<String> = files
        .flatten()
        .filter_map(|e| {
            let name = e.ok()?.file_name().into_string().ok()?;
            Some(name.strip_suffix(".mim.gz")?.to_owned())
        })
        .collect();
    all.sort();
    all.dedup();
    all
}

fn floats(v: &Value) -> Vec<f32> {
    let all = v.as_array().map(Vec::as_slice).unwrap_or_default();
    let number = |v: &Value| v.as_f64().unwrap_or(f64::NAN) as f32;
    all.iter().map(number).collect()
}

/// A file of a taught model, such as "table-knn.data.gz".
pub fn file(name: &str) -> Option<Vec<u8>> {
    dirs().iter().find_map(|d| unzip(&d.join(name)))
}

/// Puts a taught model in the database and its weights in the data folder,
/// as the team's; `None` when it isn't here.
pub fn taught(db: &PgDb, team: &str, name: &str) -> Option<Taught> {
    let about: Value = serde_json::from_slice(&file(&format!("{name}.json.gz"))?).unwrap();
    let weights = file(&format!("{name}.mim.gz"))?;
    let arch = about["arch"].as_str().unwrap();
    let list = |v: &Value| serde_json::from_value(v.clone()).unwrap_or_default();
    let mut row = tables::MlModel {
        architecture: arch.into(),
        size_bytes: weights.len() as i64,
        sha256: sum(&weights),
        input_shape: serde_json::from_value(about["shape"].clone()).unwrap_or_default(),
        labels: list(&about["labels"]),
        features: list(&about["features"]),
        columns: match &about["columns"] {
            Value::Array(a) => json!(a),
            _ => json!([]),
        },
        accuracy: 0.0,
        ..model(team, name, "", "")
    };
    put(&row.id, &weights);
    row.insert(db).unwrap();
    let asked = about["asked"].as_array().cloned().unwrap_or_default();
    let kind = mimir_arch::lookup(arch).unwrap();
    let spec = mimir_arch::Spec {
        input_shape: row.input_shape.iter().map(|d| *d as usize).collect(),
        labels: row.labels.clone(),
        ..mimir_arch::Spec::default()
    };
    Some(Taught {
        known: kind.file || mimir_arch::open(kind, &spec, &weights).is_ok(),
        sound: kind.input == mimir_arch::registry::input::SOUND,
        answers: kind.answers.clone(),
        asked: asked
            .iter()
            .filter(|q| q["reason"].as_str().unwrap_or("").is_empty())
            .map(|q| Asked {
                fields: match &q["fields"] {
                    Value::Object(o) => json!(o),
                    _ => json!({}),
                },
                file: q["file"].as_str().unwrap_or("").to_owned(),
                input: floats(&q["input"]),
                output: floats(&q["output"]),
            })
            .collect(),
        row,
    })
}

pub fn sum(b: &[u8]) -> String {
    let sum = sha2::Sha256::digest(b);
    sum.iter().map(|b| format!("{b:02x}")).collect()
}

/// Writes a model's live weights.
pub fn put(id: &str, weights: &[u8]) {
    let dir = test_data().join("models");
    std::fs::create_dir_all(dir.join("versions")).unwrap();
    std::fs::write(dir.join(format!("{id}.mim")), weights).unwrap();
}

/// Keeps `from`, a taught model, as version `number` of model `of`.
pub fn version(db: &PgDb, of: &str, number: i32, from: &Taught) -> tables::ModelVersion {
    let mut v = tables::ModelVersion {
        id: id(),
        create_time: Utc::now(),
        model_id: of.into(),
        number,
        source: 2,
        size_bytes: from.row.size_bytes,
        sha256: from.row.sha256.clone(),
        input_shape: from.row.input_shape.clone(),
        labels: from.row.labels.clone(),
        features: from.row.features.clone(),
        columns: from.row.columns.clone(),
        job_id: String::new(),
        accuracy: 0.5,
        note: String::new(),
    };
    v.insert(db).unwrap();
    let models = test_data().join("models");
    let live = models.join(format!("{}.mim", from.row.id));
    std::fs::copy(live, models.join("versions").join(format!("{}.mim", v.id))).unwrap();
    v
}

/// An answer that picks a label without its scores: those that say the
/// same chances may differ by a constant, and by more for what has next to
/// no chance. The chances themselves stay.
fn level(a: &Value) -> Value {
    let mut a = a.clone();
    if a["guesses"].is_array() && !a["probabilities"].is_null() {
        a["output"]["values"] = Value::Null;
    }
    a
}

/// Whether two JSON answers are the same but for the last digits of their
/// numbers and what differs from one call to the next.
pub fn same(a: &Value, b: &Value) -> bool {
    alike(a, b, 1e-5)
}

/// As [`same`], for numbers up to `near` of their size apart.
pub fn alike(a: &Value, b: &Value, near: f64) -> bool {
    match (a, b) {
        (Value::Object(a), Value::Object(b)) => {
            // Ours adds a detail of its own to an error.
            let error = a.contains_key("code");
            let counts = |k: &&String| {
                !["durationMicros", "predictionId"].contains(&k.as_str())
                    && !(error && *k == "details")
            };
            a.keys().filter(counts).count() == b.keys().filter(counts).count()
                && a.iter()
                    .filter(|(k, _)| counts(k))
                    .all(|(k, v)| b.get(k).is_some_and(|w| alike(v, w, near)))
        }
        (Value::Array(a), Value::Array(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(a, b)| alike(a, b, near))
        }
        (Value::Number(a), Value::Number(b)) => {
            let (a, b) = (a.as_f64().unwrap(), b.as_f64().unwrap());
            (a - b).abs() <= near * a.abs().max(b.abs()).max(1.0)
        }
        _ => a == b,
    }
}

/// The Go server on the same database and data folder, when MIMIR_GO names
/// its address.
pub fn go() -> Option<SocketAddr> {
    std::env::var("MIMIR_GO").ok().map(|a| a.parse().unwrap())
}

/// The headers of someone signed in from their browser.
pub fn signed(cookie: &str) -> [(&str, &str); 2] {
    [("cookie", cookie), ("user-agent", CHROME)]
}

/// What the Rust server says to a call, checked against the Go server's
/// answer when there is one.
pub fn both(rust: SocketAddr, method: &str, body: &Value, cookie: &str) -> (u16, Value) {
    both_near(rust, method, body, cookie, 1e-5)
}

/// As [`both`], for numbers up to `near` of their size apart.
pub fn both_near(
    rust: SocketAddr,
    method: &str,
    body: &Value,
    cookie: &str,
    near: f64,
) -> (u16, Value) {
    let ask = |addr| {
        let (status, body) = call(addr, method, &body.to_string(), &signed(cookie));
        let said = serde_json::from_str(&body).unwrap_or(Value::String(body));
        (status.as_u16(), said)
    };
    let ours = ask(rust);
    if let Some(go) = go() {
        let theirs = ask(go);
        assert!(
            ours.0 == theirs.0 && alike(&level(&ours.1), &level(&theirs.1), near),
            "{method} {:.300}\nours   {} {:.1500}\ntheirs {} {:.1500}",
            body.to_string(),
            ours.0,
            ours.1.to_string(),
            theirs.0,
            theirs.1.to_string()
        );
    }
    ours
}
