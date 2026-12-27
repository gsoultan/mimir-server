// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! mimir-server's records in PostgreSQL, through stormbreaker.
//!
//! Each table here mirrors one in the Go server's `internal/store/tables`,
//! column for column. Until the Rust server owns the schema, the Go server
//! applies it: [`schema_plan`] only reports how the live database differs
//! from these models, and a test checks that it does not.

mod tables;

pub use tables::{Team, User};

use stormbreaker::driver::postgres::PgDb;
use stormbreaker::migrate::{self, AutoOptions, Plan};
use stormbreaker::schema::TableDef;
use stormbreaker::Model;

/// The tables the Rust port knows so far.
pub fn tables() -> [&'static TableDef; 2] {
    [Team::TABLE, User::TABLE]
}

/// How the live database differs from [`tables`]: the steps that would make
/// it match, with tables the port does not know yet left alone. An empty
/// plan means the Rust models and the Go server's schema agree.
pub fn schema_plan(db: &PgDb) -> stormbreaker::Result<Plan> {
    let opts = AutoOptions {
        declared_only: true,
        ..AutoOptions::default()
    };
    migrate::plan(db, &tables(), &opts)
}
