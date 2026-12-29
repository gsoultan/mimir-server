// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Scorings: a model answering every row of a table, once or on a
//! schedule (internal/api's scorings.go). `models` holds what scorings,
//! benchmarks and solutions read of a model.

pub mod calls;
pub mod files;
pub mod models;
pub mod queue;
pub mod runner;
pub mod service;
pub mod store;
