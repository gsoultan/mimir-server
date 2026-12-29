// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! How models do in use: the answers kept for feedback, how often they
//! were right, whether the questions still look like the examples, and
//! the answers waiting for a person's check. internal/api's quality.go,
//! drift.go and reviews.go, internal/drift, and the store behind them.

pub mod answers;
pub mod check;
pub mod drift;
pub mod service;
pub mod store;
