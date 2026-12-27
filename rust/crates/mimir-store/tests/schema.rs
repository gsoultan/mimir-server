// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The Rust models must match the schema the Go server makes. Run with
//! MIMIR_TEST_DATABASE_URL set to a database the Go server (or its
//! migrations) has set up; without it the test says so and passes.

use stormbreaker::driver::postgres::PgDb;

#[test]
fn models_match_the_go_schema() -> stormbreaker::Result<()> {
    let Ok(url) = std::env::var("MIMIR_TEST_DATABASE_URL") else {
        eprintln!("MIMIR_TEST_DATABASE_URL is not set; skipping");
        return Ok(());
    };
    let db = PgDb::connect(&url)?;
    let plan = mimir_store::schema_plan(&db)?;
    assert!(
        plan.is_empty(),
        "the Rust models differ from the Go schema:\n{}",
        plan.sql()
    );
    Ok(())
}
