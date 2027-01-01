// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Solutions: steps people put together over their models, run on lists of
//! rows.

pub mod answer;
pub mod calc;
pub mod calls;
pub mod check;
pub mod cond;
pub mod excel;
mod header;
mod heads;
pub mod input;
pub mod join;
pub mod lists;
pub mod lookup;
pub mod making;
pub mod math;
mod names;
pub mod plan;
pub mod queue;
mod room;
pub mod runner;
pub mod schedule;
pub mod service;
pub mod shape;
pub mod shared;
pub mod sources;
pub mod step;
pub mod steps;
pub mod store;
pub mod table;

pub use lists::{List, Lists};
