// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! How many times the server went down while it read a document, counted in
//! a small file beside the document's own, `<document>.tries`. One it went
//! down with too often is left out.

use std::path::PathBuf;

use super::store::document_dir;
pub use crate::background::tries::{begin, end, so_far, take_back, MOST};

/// Said of a document it went down with so often.
pub const LEFT_OUT: &str = "The server stopped three times while reading it. Make it smaller or save it in another format, then add it again.";

/// Where a document's number is kept.
pub fn path(data: &str, collection: &str, id: &str) -> PathBuf {
    document_dir(data, collection).join(format!("{id}.tries"))
}
