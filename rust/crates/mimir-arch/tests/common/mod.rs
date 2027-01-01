// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The models the Go server taught, and what it was asked about them.
#![allow(dead_code, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::HashMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use base64::prelude::{Engine, BASE64_STANDARD};
use flate2::read::GzDecoder;
use mimir_arch::registry::{self, Architecture};
use mimir_arch::{Cells, Data, Spec, Task};
use mimir_data::schema::{encode_row, Column};
use serde_json::Value;

pub struct Question {
    pub fields: HashMap<String, String>,
    pub file: Vec<u8>,
    pub input: Vec<f32>,
    pub output: Vec<f32>,
    pub reason: String,
}

pub struct Fixture {
    pub arch: Architecture,
    pub spec: Spec,
    pub columns: Vec<Column>,
    pub features: Vec<String>,
    pub target: String,
    pub known: Vec<Column>,
    /// The settings and the report of the run.
    pub settings: Value,
    pub report: Value,
    pub history: Value,
    /// The file it was taught from.
    pub data: Vec<u8>,
    pub model: Vec<u8>,
    pub asked: Vec<Question>,
}

impl Fixture {
    pub fn kind_of_file_is_sound(&self) -> bool {
        self.arch.input == registry::input::SOUND
    }
}

impl Fixture {
    /// The table it was taught from: its header and its rows.
    pub fn rows(&self) -> (Vec<String>, Vec<Vec<String>>) {
        let mut all = mimir_data::csv::Reader::new(&self.data)
            .read_all()
            .expect("a table");
        (all.remove(0), all)
    }

    /// The same, as a learner that reads cells gets it.
    pub fn cells(&self) -> Cells {
        let (header, rows) = self.rows();
        let of = |c: &Column| (c.name.clone(), c.kind.clone());
        Cells {
            header,
            rows: rows.into_iter().collect(),
            target: self.target.clone(),
            kinds: self.known.iter().map(of).collect(),
            ..Cells::default()
        }
    }

    /// Its numbers and answers, those of rows with an answer, and what is
    /// learned from them.
    pub fn numbers(&self) -> (Data, Task) {
        let (header, rows) = self.rows();
        let at = |name: &str| header.iter().position(|h| h == name);
        let places: Vec<Option<usize>> = self.columns.iter().map(|c| at(&c.name)).collect();
        let target = at(&self.target).expect("the answers");
        let task = if self.arch.answers == registry::output::NUMBER {
            Task::Regression
        } else {
            Task::Classification(self.spec.labels.len())
        };
        let mut d = Data {
            features: self.columns.iter().map(Column::width).sum(),
            ..Data::default()
        };
        for r in &rows {
            let said = r[target].trim();
            let y = match task {
                Task::Regression => said.parse().ok(),
                _ => self
                    .spec
                    .labels
                    .iter()
                    .position(|l| l == said)
                    .map(|i| i as f32),
            };
            let Some(y) = y else { continue };
            let cells: Vec<String> = places
                .iter()
                .map(|p| p.map_or(String::new(), |p| r[p].clone()))
                .collect();
            encode_row(&mut d.x, &self.columns, &cells, |_| {});
            d.y.push(y);
        }
        (d, task)
    }
}

fn unzip(path: &Path) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    GzDecoder::new(fs::File::open(path).ok()?)
        .read_to_end(&mut out)
        .ok()?;
    Some(out)
}

fn strings(v: &Value) -> Vec<String> {
    serde_json::from_value(v.clone()).unwrap_or_default()
}

fn floats(v: &Value) -> Vec<f32> {
    let all = v.as_array().map(Vec::as_slice).unwrap_or_default();
    all.iter()
        .map(|v| v.as_f64().unwrap_or(f64::NAN) as f32)
        .collect()
}

fn columns(v: &Value) -> Vec<Column> {
    let all = v.as_array().map(Vec::as_slice).unwrap_or_default();
    all.iter().map(Column::from_json).collect()
}

fn read(dir: &Path, name: &str) -> Option<Fixture> {
    let about: Value =
        serde_json::from_slice(&unzip(&dir.join(format!("{name}.json.gz")))?).ok()?;
    let arch = registry::lookup(about["arch"].as_str()?)?.clone();
    let labels = strings(&about["labels"]);
    let spec = Spec {
        input_shape: about["shape"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|d| d.as_u64().unwrap_or(0) as usize)
            .collect(),
        labels,
        ..Spec::default()
    };
    let asked = about["asked"].as_array().cloned().unwrap_or_default();
    Some(Fixture {
        arch,
        spec,
        columns: columns(&about["columns"]),
        features: strings(&about["features"]),
        target: about["target"].as_str().unwrap_or("").to_owned(),
        known: columns(&about["known"]),
        settings: about["settings"].clone(),
        report: about["report"].clone(),
        history: about["history"].clone(),
        data: unzip(&dir.join(about["data"].as_str().unwrap_or(""))).unwrap_or_default(),
        model: unzip(&dir.join(format!("{name}.mim.gz")))?,
        asked: asked
            .iter()
            .map(|q| Question {
                fields: serde_json::from_value(q["fields"].clone()).unwrap_or_default(),
                file: BASE64_STANDARD
                    .decode(q["file"].as_str().unwrap_or(""))
                    .unwrap_or_default(),
                input: floats(&q["input"]),
                output: floats(&q["output"]),
                reason: q["reason"].as_str().unwrap_or("").to_owned(),
            })
            .collect(),
    })
}

/// The models kept with the code, and those MIMIR_FIXTURES holds.
pub fn all() -> Vec<Fixture> {
    let mut dirs = vec![PathBuf::from(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/testdata/models"
    ))];
    dirs.extend(std::env::var_os("MIMIR_FIXTURES").map(PathBuf::from));
    let only = std::env::var("ONLY").unwrap_or_default();
    let mut seen: Vec<String> = Vec::new();
    let mut out = Vec::new();
    for dir in dirs {
        let mut names: Vec<String> = fs::read_dir(&dir)
            .into_iter()
            .flatten()
            .filter_map(|e| {
                let name = e.ok()?.file_name().into_string().ok()?;
                Some(name.strip_suffix(".mim.gz")?.to_owned())
            })
            .collect();
        names.sort();
        for n in names {
            if seen.contains(&n) || !(only.is_empty() || only.split(',').any(|o| o == n)) {
                continue;
            }
            out.push(read(&dir, &n).unwrap_or_else(|| panic!("{n} can't be read")));
            seen.push(n);
        }
    }
    out
}

/// The one called name; None when it isn't here.
pub fn one(name: &str) -> Option<Fixture> {
    all().into_iter().find(|f| f.arch.name == name)
}
