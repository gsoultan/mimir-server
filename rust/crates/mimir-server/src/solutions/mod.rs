// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Solutions: steps people put together over their models, run on lists of
//! rows (internal/api's solutions*.go).

pub mod answer;
pub mod calc;
pub mod calls;
pub mod check;
pub mod cond;
pub mod excel;
pub mod input;
pub mod join;
pub mod lists;
pub mod lookup;
pub mod making;
pub mod math;
pub mod plan;
pub mod queue;
pub mod runner;
pub mod schedule;
pub mod service;
pub mod shape;
pub mod sources;
pub mod step;
pub mod steps;
pub mod store;

pub use lists::{List, Lists};
