// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The table models, one per table of the Go server's `internal/store/tables`.
//!
//! Names and expressions are written as PostgreSQL reports them back, so the
//! schema check compares like with like: storm's `uq_<table>_<column>`
//! unique constraints are named indexes here, and a check reads as
//! `pg_get_constraintdef` prints it (`BETWEEN` spelled out, `''::text`).

use chrono::{DateTime, Utc};
use stormbreaker::Model;

/// A group of people and their things, kept apart from other teams.
/// Go: `tables.Team`.
#[derive(Model, Debug, Clone, PartialEq)]
#[storm(
    table = "teams",
    check(
        name = "ck_teams_length_name_between_1_and_100",
        expr = "(length(name) >= 1) AND (length(name) <= 100)"
    ),
    index(name = "uq_teams_name", unique, columns("name"))
)]
pub struct Team {
    /// A UUIDv7 the server makes, kept as text as the Go server does.
    #[storm(primary_key)]
    pub id: String,
    /// What people call the team; unique, 1 to 100 characters.
    pub name: String,
    /// When the team was made.
    pub create_time: DateTime<Utc>,
}

/// An account. Its team is a membership: people move between teams.
/// Go: `tables.User`.
#[derive(Model, Debug, Clone, PartialEq)]
#[storm(
    table = "users",
    check(
        name = "ck_users_length_email_between_3_and_254",
        expr = "(length(email) >= 3) AND (length(email) <= 254)"
    ),
    check(
        name = "ck_users_length_name_between_1_and_100",
        expr = "(length(name) >= 1) AND (length(name) <= 100)"
    ),
    check(name = "ck_users_password_hash", expr = "password_hash <> ''::text"),
    check(
        name = "ck_users_role_between_1_and_4",
        expr = "(role >= 1) AND (role <= 4)"
    ),
    index(name = "uq_users_email", unique, columns("email")),
    index(
        name = "ix_users_team_id_create_time_id",
        columns("team_id", "create_time", "id")
    )
)]
pub struct User {
    /// A UUIDv7 the server makes.
    #[storm(primary_key)]
    pub id: String,
    /// The sign-in address; unique.
    pub email: String,
    /// The display name, 1 to 100 characters.
    pub name: String,
    /// The password's hash; never empty.
    pub password_hash: String,
    /// 1 viewer to 4 owner.
    pub role: i32,
    /// Whether the person sees every model, not only those granted.
    pub all_models: bool,
    /// A disabled account cannot sign in.
    #[storm(default = "false")]
    pub disabled: bool,
    /// When the account was made.
    pub create_time: DateTime<Utc>,
    /// The last successful sign-in.
    pub last_sign_in: Option<DateTime<Utc>>,
    /// The confirmed authenticator key.
    #[storm(default = "''")]
    pub totp_secret: String,
    /// A key shown but not yet confirmed.
    #[storm(default = "''")]
    pub totp_pending: String,
    /// The last code step used, so no code is used twice.
    #[storm(default = "0")]
    pub totp_last_step: i64,
    /// The person's team, if any.
    #[storm(references = "teams(id)")]
    pub team_id: Option<String>,
}
