// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Accounts: sign-in and sessions, users, teams, API keys and the audit
//! log, on beerus. `store` is the repository, `service` the endpoints and
//! their gRPC, gRPC-Web and Connect bindings. A method not served here yet
//! goes on to the Go server (see `front`).

pub mod service;
pub mod store;
