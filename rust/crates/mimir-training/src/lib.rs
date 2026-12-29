// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.
//! Teaching mimir-server's models.

pub mod archive;
pub mod balance;
pub mod digits;
pub mod error;
pub mod examples;
pub mod holdout;
pub mod json;
pub mod load;
pub mod memory;
mod paths;
pub mod refresh;
pub mod report;
pub mod score;
pub mod settings;
mod zip;

pub use error::{Error, Result};
