// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Teaching a model to outline things in photos, from a ZIP of the photos,
//! a mask painted over each and a labels.csv naming the colours.

use mimir_arch::Watch;

use crate::error::{Error, Result};
use crate::files::Files;
use crate::report::Scenes;

/// Whether the ZIP holds masks, so it teaches outlines rather than boxes.
pub fn has_masks(_files: &dyn Files) -> bool {
    false
}

/// Teaches a model that outlines things, keeping the hold_out share of the
/// photos aside to score it on.
pub fn outline(_files: &dyn Files, _hold_out: f64, _watch: &dyn Watch) -> Result<Scenes> {
    Err(Error::Other("not written yet".into()))
}
