// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Teaching a model to find things in photos, from a ZIP of the photos and
//! a boxes.csv saying where each thing is.

use mimir_arch::Watch;

use crate::error::{Error, Result};
use crate::files::Files;
use crate::report::Scenes;

/// Teaches a model that finds things, keeping the hold_out share of the
/// photos aside to score it on.
pub fn find(_files: &dyn Files, _hold_out: f64, _watch: &dyn Watch) -> Result<Scenes> {
    Err(Error::Other("not written yet".into()))
}
