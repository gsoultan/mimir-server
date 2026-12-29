// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Documents (Go's internal/docread and internal/vecindex): the text of the
//! files people keep their knowledge in, cut into passages a few paragraphs
//! long, and the passages nearest a question.
//!
//! - [`read`]: the text of a file.
//! - [`split`]: from a text to passages.
//! - [`index`]: finding the nearest of many vectors.

mod docx;
mod html;
pub mod index;
pub mod pdf;
mod read;
pub mod split;

pub use read::{read, Kind, MAX_TEXT};
pub use split::{split, split_said, Said};
