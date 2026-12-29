// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Teaching a small language model from nothing.

use mimir_arch::Watch;

use crate::error::{Error, Result};
use crate::report::Written;
use crate::writing::Writing;

/// Teaches a language model from writing alone (Go's `teachLanguage`).
/// Each of the epochs is ten passes over it, up to 1,500 steps. With a
/// hold_out above 0 and enough examples, a tenth of them score it.
pub fn teach(
    _writing: &Writing,
    _epochs: usize,
    _hold_out: f64,
    _watch: &dyn Watch,
) -> Result<Written> {
    Err(Error::Other("not written yet".into()))
}
