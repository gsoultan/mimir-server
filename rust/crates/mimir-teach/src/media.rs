// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Teaching speech to text and photo search from nothing, from a ZIP of
//! folders each named by what its recordings say or its photos show.

use mimir_arch::Watch;

use crate::error::{Error, Result};
use crate::files::{Files, Folders};
use crate::report::Taught;

/// Teaches a model that finds photos by words. seed is 42 for the runs of
/// the server.
pub fn photo_search(
    _files: &dyn Files,
    _folders: &Folders,
    _seed: u64,
    _watch: &dyn Watch,
) -> Result<Taught> {
    Err(Error::Other("not written yet".into()))
}

/// Teaches a model that writes down what recordings say.
pub fn speech(
    _files: &dyn Files,
    _folders: &Folders,
    _seed: u64,
    _watch: &dyn Watch,
) -> Result<Taught> {
    Err(Error::Other("not written yet".into()))
}
