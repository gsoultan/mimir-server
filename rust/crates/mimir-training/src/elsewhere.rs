// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The kinds of model that are taught in a crate of their own,
//! mimir-teach: language models, the small ones made from a table or a ZIP
//! of folders, and those that find things in photos.
//!
//! This is the one place that calls it. Until it is part of the
//! workspace, each of these says that its kind can't be taught here.

use crate::error::{Error, Result};
use crate::task::{Follow, Outcome, Task};

fn not_yet(t: &Task<'_>) -> Result<Outcome> {
    Err(Error::Other(format!(
        "{} can't be taught here yet",
        t.arch.name
    )))
}

/// Teaches a language model by fine-tuning it on written examples (Go's
/// lora.go).
pub(crate) fn written(t: &Task<'_>, _follow: &dyn Follow) -> Result<Outcome> {
    not_yet(t)
}

/// Makes a search model or a reranker from a table of passages (Go's
/// `arch.Teach`, scratchlm.go).
pub(crate) fn file(t: &Task<'_>, _follow: &dyn Follow) -> Result<Outcome> {
    not_yet(t)
}

/// Makes a model from a ZIP of folders of photos or sounds (Go's
/// scratchmedia.go).
pub(crate) fn folders(t: &Task<'_>, _follow: &dyn Follow) -> Result<Outcome> {
    not_yet(t)
}

/// Teaches a kind that finds or outlines things in photos (Go's boxes.go,
/// boxreport.go and masks.go).
pub(crate) fn boxes(t: &Task<'_>, _follow: &dyn Follow) -> Result<Outcome> {
    not_yet(t)
}
