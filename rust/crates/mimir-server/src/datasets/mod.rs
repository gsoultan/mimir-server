// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Datasets: the examples models learn from.

mod adding;
mod alike;
pub mod archives;
pub mod archs;
pub mod check;
mod create;
pub mod fetching;
pub mod fixes;
mod framing;
pub mod keep;
mod makerows;
mod media;
mod misplaced;
pub mod pictures;
pub mod profile;
mod profiles;
pub mod reads;
pub mod sample;
pub mod scenes;
pub mod service;
mod sights;
mod sorting;
pub mod sources;
pub mod store;
mod texts;

pub use keep::blank;
pub use mimir_data::{cleanup, dates, gosort, gotime, schema, table, tidy};
