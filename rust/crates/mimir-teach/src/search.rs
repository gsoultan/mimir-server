// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Teaching a document search model, or a re-ranker, from a table's text.

use mimir_arch::{Cells, Watch};

use crate::error::{Error, Result};
use crate::report::Taught;

/// Teaches a search model from the passages of the column picked as the
/// answer and the questions in the first text column beside it; without
/// questions, from the passages alone. With rerank set the model reads a
/// question and a passage together and says how well they fit.
pub fn teach(_cells: &Cells, _rerank: bool, _watch: &dyn Watch) -> Result<Taught> {
    Err(Error::Other("not written yet".into()))
}
