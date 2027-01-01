// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What the tests share: the tiny models of the Go converter's tests, and
//! the answers the Go server gave.
#![allow(dead_code, clippy::unwrap_used, clippy::panic)]

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use mimir_arch::{registry, Architecture, Spec};
use mimir_runtime::{convert, in_memory, Map};
use serde::Deserialize;
use serde_json::Value;

/// The questions and answers of a file of testdata.
pub fn answers<T: for<'a> Deserialize<'a>>(name: &str) -> T {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("testdata")
        .join(name);
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}

/// Where a file of the Go converter's tests is.
pub fn path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../testdata/models")
        .join(name)
}

/// A file of the Go converter's tests.
pub fn test_file(name: &str) -> Vec<u8> {
    fs::read(path(name)).unwrap()
}

/// One of those files as a Mimir Model file.
pub fn converted(name: &str) -> Vec<u8> {
    let b = test_file(name);
    convert::to_mim(&b).unwrap().0.unwrap_or(b)
}

/// The tiny language model with a cache of the given slots.
pub fn tiny_llama(slots: u64) -> Vec<u8> {
    tiny_llama_of(0, slots)
}

/// The same with a context of so many tokens, or of its own 64 with 0.
pub fn tiny_llama_of(context: u64, slots: u64) -> Vec<u8> {
    let b = test_file("tiny-llama.gguf");
    let mut source = mim::import::parse_gguf(&b).unwrap();
    let options = mim::import::LlamaOptions {
        context,
        a8: true,
        f16_cache: true,
        slots,
    };
    mim::import::build_llama(&mut source, &options).unwrap();
    source.to_vec(true).unwrap()
}

pub fn map(b: &[u8]) -> Map {
    in_memory(b).unwrap()
}

/// A bigger model the Go server taught, from the folder MIMIR_FIXTURES
/// names; `None` without one.
pub fn fixture(name: &str) -> Option<Vec<u8>> {
    let dir = std::env::var_os("MIMIR_FIXTURES")?;
    unzip(&PathBuf::from(dir).join(format!("{name}.mim.gz")))
}

fn unzip(path: &Path) -> Option<Vec<u8>> {
    let packed = fs::read(path).ok()?;
    let mut b = Vec::new();
    flate2::read::GzDecoder::new(&packed[..])
        .read_to_end(&mut b)
        .unwrap();
    Some(b)
}

/// A model the Go server taught that answers rows of numbers.
pub struct Taught {
    pub arch: &'static Architecture,
    pub spec: Spec,
    pub file: Vec<u8>,
    /// What it was asked, and what it answered in Go.
    pub asked: Vec<(Vec<f32>, Vec<f32>)>,
}

/// One of the models kept beside mimir-arch.
pub fn taught(name: &str) -> Taught {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../mimir-arch/testdata/models");
    let read = |end: &str| unzip(&dir.join(format!("{name}.{end}.gz"))).unwrap();
    let about: Value = serde_json::from_slice(&read("json")).unwrap();
    let asked = about["asked"].as_array().unwrap().iter();
    let numbers = |v: &Value| serde_json::from_value::<Vec<f32>>(v.clone()).ok();
    Taught {
        arch: registry::lookup(about["arch"].as_str().unwrap()).unwrap(),
        spec: Spec {
            input_shape: serde_json::from_value(about["shape"].clone()).unwrap(),
            labels: serde_json::from_value(about["labels"].clone()).unwrap(),
            ..Spec::default()
        },
        file: read("mim"),
        asked: asked
            .filter_map(|q| Some((numbers(&q["input"])?, numbers(&q["output"])?)))
            .collect(),
    }
}

/// Checks that got is want within a tolerance.
pub fn close(what: &str, got: &[f32], want: &[f32], within: f32) {
    assert_eq!(got.len(), want.len(), "{what}");
    let far = got.iter().zip(want).map(|(g, w)| (g - w).abs());
    let most = far.fold(0f32, f32::max);
    assert!(most <= within, "{what}: {most} from the Go server's");
}
