// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Models the Go server taught, for the tests that ask them.

use std::io::Read as _;

use super::*;

pub fn unzipped(name: &str) -> Vec<u8> {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../mimir-arch/testdata/models");
    let file = std::fs::File::open(format!("{dir}/{name}.gz")).unwrap();
    let mut out = Vec::new();
    flate2::read::GzDecoder::new(file)
        .read_to_end(&mut out)
        .unwrap();
    out
}

/// A model Go taught, stored as the server keeps one, with the questions Go
/// asked it.
pub struct Taught {
    pub model: tables::MlModel,
    pub header: Vec<String>,
    /// Each question's cells and the number or numbers Go answered.
    pub asked: Vec<(Vec<String>, Vec<f32>)>,
}

pub fn taught(db: &PgDb, team: &str, name: &str, kind: &str) -> Taught {
    let about: serde_json::Value =
        serde_json::from_slice(&unzipped(&format!("{kind}.json"))).unwrap();
    let list = |k: &str| serde_json::from_value(about[k].clone()).unwrap();
    let mut m = model(team, name, "", "v7");
    m.architecture = about["arch"].as_str().unwrap().into();
    m.features = list("features");
    m.labels = list("labels");
    m.columns = about["columns"].clone();
    m.input_shape = serde_json::from_value(about["shape"].clone()).unwrap();
    m.insert(db).unwrap();
    let dir = test_data().join("models");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join(format!("{}.mim", m.id)),
        unzipped(&format!("{kind}.mim")),
    )
    .unwrap();
    let columns = about["columns"].as_array().unwrap();
    let header: Vec<String> = columns
        .iter()
        .map(|c| c["name"].as_str().unwrap().to_owned())
        .collect();
    let asked = about["asked"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|q| {
            let cell = |h: &String| q["fields"][h].as_str().unwrap_or("").to_owned();
            let output = serde_json::from_value(q["output"].clone()).ok()?;
            Some((header.iter().map(cell).collect(), output))
        })
        .collect();
    Taught {
        model: m,
        header,
        asked,
    }
}

pub fn csv_of(header: &[String], rows: &[Vec<String>]) -> String {
    mimir_server::csv::write_all(header, rows)
}
