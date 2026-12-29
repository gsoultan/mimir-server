// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What happens before the console serves: opening its databases, first-run
//! setup, and the commands that work on a stopped server.

mod adopt;
pub mod boot;
pub mod database;
pub mod ops;
pub mod owner;
pub mod setup;
pub mod setup_server;
