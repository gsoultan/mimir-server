// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What a sales team's orders, visits and other records say, and what
//! comes of them: who to visit next and why, the examples models learn
//! from, how well a forecast did, routes for the visits, rows sampled
//! from big tables, rows made up like a table's, and how a table's values
//! have drifted. It works on tables in memory only, with no database and
//! no network, and answers as the Go server does (internal/forecast,
//! internal/history, internal/visit, internal/sample, internal/synth and
//! internal/drift).

pub mod daysoff;
pub mod drift;
pub mod example;
pub mod forecast;
pub mod gosort;
pub mod history;
pub mod offers;
pub mod plan;
pub mod proof;
pub mod reasons;
pub mod records;
pub mod route;
pub mod sample;
pub mod synth;
mod table;
pub mod teach;
