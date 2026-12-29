// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Asking trained models questions: what `Predict`, scorings, solutions,
//! benchmarks and forecasts share (Go's `Service.run` and `Service.answer`
//! in internal/api).
//!
//! There is one [`Engine`] for the whole server. It holds the loaded models
//! and the workers' pool, and every core asks through it. Asking never
//! blocks the core: a loaded model answers on the runtime's own threads,
//! and one that isn't loaded yet is loaded on a blocking thread while the
//! core goes on.

mod engine;
mod model;
mod pullers;
mod rows;
mod shelf;
#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests;

pub use engine::{Engine, Fault, Options, Stopping, DEFAULT_CACHE_BYTES, DEFAULT_TIMEOUT};
pub use model::Ready;
pub use pullers::{pull, Unreadable};
pub use rows::{problem, reason, unfit, Cells, RowAsker, MAX_TOP_K};
pub use shelf::{custom, kind, Shelf, Shelved};
