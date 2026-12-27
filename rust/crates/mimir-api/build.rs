// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Generates the API from the same .proto files the Go server and the web
//! app use (../../../proto), so all three speak one API.

use std::path::{Path, PathBuf};

fn main() {
    if let Err(err) = generate() {
        println!("cargo::error={err}");
    }
}

fn generate() -> Result<(), String> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../proto");
    let root = root
        .canonicalize()
        .map_err(|e| format!("{}: {e}", root.display()))?;
    let dir = root.join("mimir/v1");
    let mut protos: Vec<PathBuf> = std::fs::read_dir(&dir)
        .map_err(|e| format!("{}: {e}", dir.display()))?
        .filter_map(|entry| entry.ok().map(|e| e.path()))
        .filter(|path| path.extension().is_some_and(|ext| ext == "proto"))
        .collect();
    protos.sort();
    println!("cargo::rerun-if-changed={}", dir.display());
    kinetio_http_build::Builder::new()
        .include(&root)
        .compile(&protos)
        .map_err(|e| e.to_string())
}
