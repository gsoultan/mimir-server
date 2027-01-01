// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The table models.
//!
//! Names and expressions are written as PostgreSQL reports them back, so that
//! a database which matches them is seen to: a check reads as
//! `pg_get_constraintdef` prints it (`BETWEEN` spelled out, `''::text`). After
//! a change here, raise [`SCHEMA_VERSION`](crate::schema::SCHEMA_VERSION) and
//! write `testdata/schema.sql` again (see tests/fresh.rs).

// Clippy reads two foreign keys that both say `on_delete = "cascade"` as one
// attribute given twice; they are separate keys of the same table.
#![allow(clippy::duplicated_attributes)]

use chrono::{DateTime, Utc};
use stormbreaker::Model;

/// A group of people and their things, kept apart from other teams.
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
    /// A UUIDv7 the server makes, kept as text.
    #[storm(primary_key)]
    pub id: String,
    /// What people call the team; unique, 1 to 100 characters.
    pub name: String,
    /// When the team was made.
    pub create_time: DateTime<Utc>,
}

/// An account. Its team is a membership: people move between teams.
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
    ),
    foreign_key(
        name = "fk_users_team_id",
        columns("team_id"),
        references = "teams",
        ref_columns("id")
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
    pub team_id: Option<String>,
}

/// The `architectures` table.
#[derive(Model, Debug, Clone, PartialEq)]
#[storm(
    table = "architectures",
    check(
        name = "ck_architectures_input_in_table_image_tensor",
        expr = "(input = ANY (ARRAY['table'::text, 'image'::text, 'tensor'::text]))"
    ),
    check(
        name = "ck_architectures_items_between_0_and_100",
        expr = "((items >= 0) AND (items <= 100))"
    ),
    check(
        name = "ck_architectures_length_description_500",
        expr = "(length(description) <= 500)"
    ),
    check(
        name = "ck_architectures_length_title_between_1_and_100",
        expr = "((length(title) >= 1) AND (length(title) <= 100))"
    ),
    check(
        name = "ck_architectures_name_a_z0_9_a_z0_9_0_39",
        expr = "(name ~ '^[a-z0-9][a-z0-9-]{0,39}$'::text)"
    ),
    check(
        name = "ck_architectures_output_in_class_number_ranked",
        expr = "(output = ANY (ARRAY['class'::text, 'number'::text, 'ranked'::text]))"
    ),
    index(name = "uq_architectures_name", unique, columns("name"))
)]
pub struct Architecture {
    #[storm(primary_key)]
    pub id: String,
    pub create_time: DateTime<Utc>,
    pub name: String,
    pub title: String,
    #[storm(default = "''::text")]
    pub description: String,
    pub input: String,
    pub output: String,
    #[storm(default = "0")]
    pub items: i32,
    #[storm(default = "''::text")]
    pub created_by: String,
}

/// The `benchmark_scores` table.
#[derive(Model, Debug, Clone, PartialEq)]
#[storm(
    table = "benchmark_scores",
    check(
        name = "ck_benchmark_scores_status_between_1_and_5",
        expr = "((status >= 1) AND (status <= 5))"
    ),
    index(name = "ix_benchmark_scores_model_id", columns("model_id")),
    index(
        name = "uq_benchmark_scores_benchmark_id_model_id",
        unique,
        columns("benchmark_id", "model_id")
    ),
    foreign_key(
        name = "fk_benchmark_scores_benchmark_id",
        columns("benchmark_id"),
        references = "benchmarks",
        ref_columns("id"),
        on_delete = "cascade"
    ),
    foreign_key(
        name = "fk_benchmark_scores_model_id",
        columns("model_id"),
        references = "models",
        ref_columns("id"),
        on_delete = "cascade"
    )
)]
pub struct BenchmarkScore {
    #[storm(primary_key)]
    pub id: String,
    pub create_time: DateTime<Utc>,
    pub benchmark_id: String,
    pub model_id: String,
    #[storm(default = "''::text")]
    pub weights_sha: String,
    pub status: i32,
    #[storm(default = "''::text")]
    pub error: String,
    #[storm(default = "'{}'::jsonb")]
    pub report: serde_json::Value,
    #[storm(default = "0")]
    pub headline: f64,
    pub scored_at: Option<DateTime<Utc>>,
}

/// The `collections` table.
#[derive(Model, Debug, Clone, PartialEq)]
#[storm(
    table = "collections",
    check(
        name = "ck_collections_kind_in_documents_photos",
        expr = "(kind = ANY (ARRAY['documents'::text, 'photos'::text]))"
    ),
    check(
        name = "ck_collections_length_name_between_1_and_100",
        expr = "((length(name) >= 1) AND (length(name) <= 100))"
    ),
    index(
        name = "ix_collections_embedding_model_id",
        columns("embedding_model_id")
    ),
    index(
        name = "ix_collections_team_id_name_id",
        columns("team_id", "name", "id")
    ),
    foreign_key(
        name = "fk_collections_embedding_model_id",
        columns("embedding_model_id"),
        references = "models",
        ref_columns("id"),
        on_delete = "cascade"
    ),
    foreign_key(
        name = "fk_collections_team_id",
        columns("team_id"),
        references = "teams",
        ref_columns("id")
    )
)]
pub struct Collection {
    #[storm(primary_key)]
    pub id: String,
    pub create_time: DateTime<Utc>,
    pub name: String,
    pub team_id: Option<String>,
    pub embedding_model_id: String,
    #[storm(default = "''::text")]
    pub language_model_id: String,
    #[storm(default = "''::text")]
    pub instructions: String,
    #[storm(default = "''::text")]
    pub created_by: String,
    #[storm(default = "'documents'::text")]
    pub kind: String,
    #[storm(default = "''::text")]
    pub speech_model_id: String,
    #[storm(default = "''::text")]
    pub rerank_model_id: String,
}

/// The `connections` table.
#[derive(Model, Debug, Clone, PartialEq)]
#[storm(
    table = "connections",
    check(
        name = "ck_connections_kind_in_postgres_mysql_sqlite_s3_r2_other_webapi",
        expr = "(kind = ANY (ARRAY['postgres'::text, 'mysql'::text, 'sqlite'::text, 's3'::text, 'r2'::text, 'other'::text, 'webapi'::text]))"
    ),
    check(
        name = "ck_connections_length_check_message_1000",
        expr = "(length(check_message) <= 1000)"
    ),
    check(
        name = "ck_connections_length_name_between_1_and_100",
        expr = "((length(name) >= 1) AND (length(name) <= 100))"
    ),
    index(
        name = "uq_connections_team_id_name",
        unique,
        columns("team_id", "name")
    ),
    foreign_key(
        name = "fk_connections_team_id",
        columns("team_id"),
        references = "teams",
        ref_columns("id"),
        on_delete = "cascade"
    )
)]
pub struct Connection {
    #[storm(primary_key)]
    pub id: String,
    pub create_time: DateTime<Utc>,
    pub name: String,
    pub team_id: Option<String>,
    pub kind: String,
    #[storm(default = "'{}'::jsonb")]
    pub settings: serde_json::Value,
    #[storm(default = "''::text")]
    pub secret: String,
    pub check_time: Option<DateTime<Utc>>,
    #[storm(default = "false")]
    pub check_ok: bool,
    #[storm(default = "''::text")]
    pub check_message: String,
    #[storm(default = "''::text")]
    pub created_by: String,
}

/// The `data_checks` table.
#[derive(Model, Debug, Clone, PartialEq)]
#[storm(
    table = "data_checks",
    check(name = "ck_data_checks_questions_0", expr = "(questions >= 0)"),
    foreign_key(
        name = "fk_data_checks_model_id",
        columns("model_id"),
        references = "models",
        ref_columns("id"),
        on_delete = "cascade"
    )
)]
pub struct DataCheck {
    #[storm(primary_key)]
    pub model_id: String,
    #[storm(default = "''::text")]
    pub version_id: String,
    #[storm(default = "'[]'::jsonb")]
    pub baseline: serde_json::Value,
    pub check_time: DateTime<Utc>,
    #[storm(default = "0")]
    pub questions: i64,
    #[storm(default = "'[]'::jsonb")]
    pub changes: serde_json::Value,
    pub alert_time: Option<DateTime<Utc>>,
    #[storm(default = "'{}'::text[]")]
    pub alert_columns: Vec<String>,
}

/// The `known_answers` table.
#[derive(Model, Debug, Clone, PartialEq)]
#[storm(
    table = "known_answers",
    check(name = "ck_known_answers_hits_0", expr = "(hits >= 0)"),
    check(
        name = "ck_known_answers_length_label_200",
        expr = "(length(label) <= 200)"
    ),
    check(
        name = "ck_known_answers_length_note_500",
        expr = "(length(note) <= 500)"
    ),
    index(
        name = "ix_known_answers_model_id_create_time_id",
        columns("model_id", "create_time", "id")
    ),
    foreign_key(
        name = "fk_known_answers_model_id",
        columns("model_id"),
        references = "models",
        ref_columns("id"),
        on_delete = "cascade"
    )
)]
pub struct KnownAnswer {
    #[storm(primary_key)]
    pub id: String,
    pub create_time: DateTime<Utc>,
    pub model_id: String,
    #[storm(column = "match", default = "'{}'::jsonb")]
    pub match_: serde_json::Value,
    #[storm(default = "''::text")]
    pub label: String,
    #[storm(default = "0")]
    pub value: f64,
    #[storm(default = "''::text")]
    pub note: String,
    #[storm(default = "0")]
    pub hits: i64,
    pub last_hit_time: Option<DateTime<Utc>>,
    #[storm(default = "''::text")]
    pub created_by: String,
}

/// The `model_versions` table.
#[derive(Model, Debug, Clone, PartialEq)]
#[storm(
    table = "model_versions",
    check(
        name = "ck_model_versions_length_note_500",
        expr = "(length(note) <= 500)"
    ),
    check(
        name = "ck_model_versions_length_sha256_64",
        expr = "(length(sha256) = 64)"
    ),
    check(name = "ck_model_versions_number_1", expr = "(number >= 1)"),
    check(name = "ck_model_versions_size_bytes_0", expr = "(size_bytes > 0)"),
    check(
        name = "ck_model_versions_source_between_1_and_3",
        expr = "((source >= 1) AND (source <= 3))"
    ),
    index(
        name = "ix_model_versions_model_id_number",
        unique,
        columns("model_id", "number")
    ),
    foreign_key(
        name = "fk_model_versions_model_id",
        columns("model_id"),
        references = "models",
        ref_columns("id"),
        on_delete = "cascade"
    )
)]
pub struct ModelVersion {
    #[storm(primary_key)]
    pub id: String,
    pub create_time: DateTime<Utc>,
    pub model_id: String,
    pub number: i32,
    pub source: i32,
    pub size_bytes: i64,
    pub sha256: String,
    #[storm(default = "'{}'::bigint[]")]
    pub input_shape: Vec<i64>,
    #[storm(default = "'{}'::text[]")]
    pub labels: Vec<String>,
    #[storm(default = "'{}'::text[]")]
    pub features: Vec<String>,
    #[storm(default = "'[]'::jsonb")]
    pub columns: serde_json::Value,
    #[storm(default = "''::text")]
    pub job_id: String,
    #[storm(default = "0")]
    pub accuracy: f64,
    #[storm(default = "''::text")]
    pub note: String,
    /// Above 0, the size of the pieces its photos are cut into (see
    /// `mimir_arch::tensors::PIECE`).
    #[storm(default = "0")]
    pub piece: i64,
    /// How its photos are shown to it: 1 upright, 0 as they were saved, as the
    /// Go server did (see `mimir_arch::media::Shown`).
    #[storm(default = "0")]
    pub shown: i32,
}

/// The `sessions` table.
#[derive(Model, Debug, Clone, PartialEq)]
#[storm(
    table = "sessions",
    index(name = "ix_sessions_expire_time", columns("expire_time")),
    index(name = "ix_sessions_user_id", columns("user_id")),
    index(name = "uq_sessions_token_hash", unique, columns("token_hash")),
    foreign_key(
        name = "fk_sessions_user_id",
        columns("user_id"),
        references = "users",
        ref_columns("id"),
        on_delete = "cascade"
    )
)]
pub struct Session {
    #[storm(primary_key)]
    pub id: String,
    pub token_hash: String,
    pub user_id: String,
    pub agent_hash: String,
    #[storm(default = "''::text")]
    pub device: String,
    #[storm(default = "''::text")]
    pub ip: String,
    #[storm(default = "false")]
    pub pending: bool,
    pub create_time: DateTime<Utc>,
    pub last_seen: DateTime<Utc>,
    pub expire_time: DateTime<Utc>,
}

/// The `settings` table.
#[derive(Model, Debug, Clone, PartialEq)]
#[storm(table = "settings")]
pub struct Setting {
    #[storm(primary_key)]
    pub key: String,
    pub value: String,
}

/// The `sign_in_identities` table.
#[derive(Model, Debug, Clone, PartialEq)]
#[storm(
    table = "sign_in_identities",
    check(
        name = "ck_sign_in_identities_issuer_and_subject",
        expr = "((issuer <> ''::text) AND (subject <> ''::text))"
    ),
    index(name = "ix_sign_in_identities_user_id", columns("user_id")),
    index(
        name = "uq_sign_in_identities_issuer_subject",
        unique,
        columns("issuer", "subject")
    ),
    foreign_key(
        name = "fk_sign_in_identities_user_id",
        columns("user_id"),
        references = "users",
        ref_columns("id"),
        on_delete = "cascade"
    )
)]
pub struct SignInIdentity {
    #[storm(primary_key)]
    pub id: String,
    pub create_time: DateTime<Utc>,
    pub user_id: String,
    pub issuer: String,
    pub subject: String,
    #[storm(default = "''::text")]
    pub email: String,
    pub last_sign_in: DateTime<Utc>,
}

/// The `test_questions` table.
#[derive(Model, Debug, Clone, PartialEq)]
#[storm(
    table = "test_questions",
    check(
        name = "ck_test_questions_length_label_200",
        expr = "(length(label) <= 200)"
    ),
    check(
        name = "ck_test_questions_length_note_500",
        expr = "(length(note) <= 500)"
    ),
    index(
        name = "ix_test_questions_model_id_create_time_id",
        columns("model_id", "create_time", "id")
    ),
    foreign_key(
        name = "fk_test_questions_model_id",
        columns("model_id"),
        references = "models",
        ref_columns("id"),
        on_delete = "cascade"
    )
)]
pub struct TestQuestion {
    #[storm(primary_key)]
    pub id: String,
    pub create_time: DateTime<Utc>,
    pub model_id: String,
    #[storm(default = "'{}'::jsonb")]
    pub fields: serde_json::Value,
    #[storm(default = "''::text")]
    pub label: String,
    #[storm(default = "0")]
    pub value: f64,
    #[storm(default = "''::text")]
    pub note: String,
    #[storm(default = "''::text")]
    pub created_by: String,
}

/// The `user_templates` table.
#[derive(Model, Debug, Clone, PartialEq)]
#[storm(
    table = "user_templates",
    check(
        name = "ck_user_templates_length_name_between_1_and_100",
        expr = "((length(name) >= 1) AND (length(name) <= 100))"
    ),
    index(
        name = "uq_user_templates_team_id_name",
        unique,
        columns("team_id", "name")
    ),
    foreign_key(
        name = "fk_user_templates_team_id",
        columns("team_id"),
        references = "teams",
        ref_columns("id"),
        on_delete = "cascade"
    )
)]
pub struct UserTemplate {
    #[storm(primary_key)]
    pub id: String,
    pub create_time: DateTime<Utc>,
    pub name: String,
    pub team_id: Option<String>,
    #[storm(default = "'{}'::jsonb")]
    pub body: serde_json::Value,
    #[storm(default = "false")]
    pub private: bool,
    #[storm(default = "''::text")]
    pub created_by: String,
    pub update_time: DateTime<Utc>,
}

/// The `visit_plan_salespersons` table.
#[derive(Model, Debug, Clone, PartialEq)]
#[storm(
    table = "visit_plan_salespersons",
    check(
        name = "ck_visit_plan_salespersons_customers_0_and_visits_0_an_fac7ec73",
        expr = "((customers >= 0) AND (visits >= 0) AND (likely_left >= 0))"
    ),
    index(
        name = "ix_visit_plan_salespersons_plan_id_area_name",
        columns("plan_id", "area", "name")
    ),
    index(
        name = "uq_visit_plan_salespersons_plan_id_salesperson_id",
        unique,
        columns("plan_id", "salesperson_id")
    ),
    foreign_key(
        name = "fk_visit_plan_salespersons_plan_id",
        columns("plan_id"),
        references = "visit_plans",
        ref_columns("id"),
        on_delete = "cascade"
    )
)]
pub struct VisitPlanSalesperson {
    #[storm(primary_key)]
    pub id: String,
    pub create_time: DateTime<Utc>,
    pub plan_id: String,
    pub salesperson_id: String,
    #[storm(default = "''::text")]
    pub name: String,
    #[storm(default = "''::text")]
    pub area: String,
    #[storm(default = "''::text")]
    pub search_text: String,
    pub customers: i64,
    pub visits: i64,
    pub km: f64,
    pub covered: f64,
    pub likely_left: i64,
    #[storm(default = "''::text")]
    pub problem: String,
    pub need_look: bool,
    #[storm(default = "'{}'::jsonb")]
    pub detail: serde_json::Value,
    #[storm(default = "0")]
    pub work_days: i64,
    #[storm(default = "'[]'::jsonb")]
    pub days_off: serde_json::Value,
}

/// The `webhooks` table.
#[derive(Model, Debug, Clone, PartialEq)]
#[storm(
    table = "webhooks",
    check(
        name = "ck_webhooks_length_name_between_1_and_100",
        expr = "((length(name) >= 1) AND (length(name) <= 100))"
    ),
    check(
        name = "ck_webhooks_length_url_between_1_and_2048",
        expr = "((length(url) >= 1) AND (length(url) <= 2048))"
    ),
    check(name = "ck_webhooks_secret", expr = "(secret <> ''::text)"),
    index(
        name = "ix_webhooks_team_id_create_time_id",
        columns("team_id", "create_time", "id")
    ),
    foreign_key(
        name = "fk_webhooks_team_id",
        columns("team_id"),
        references = "teams",
        ref_columns("id"),
        on_delete = "cascade"
    )
)]
pub struct Webhook {
    #[storm(primary_key)]
    pub id: String,
    pub name: String,
    pub url: String,
    pub secret: String,
    #[storm(default = "'{}'::text[]")]
    pub events: Vec<String>,
    #[storm(default = "true")]
    pub enabled: bool,
    pub create_time: DateTime<Utc>,
    pub team_id: Option<String>,
}

/// The `workers` table.
#[derive(Model, Debug, Clone, PartialEq)]
#[storm(
    table = "workers",
    check(
        name = "ck_workers_length_name_between_1_and_100",
        expr = "((length(name) >= 1) AND (length(name) <= 100))"
    ),
    index(name = "uq_workers_token_hash", unique, columns("token_hash"))
)]
pub struct Worker {
    #[storm(primary_key)]
    pub id: String,
    pub name: String,
    pub token_hash: String,
    pub created_by: String,
    pub create_time: DateTime<Utc>,
    pub last_seen: Option<DateTime<Utc>>,
    pub public_key: Option<Vec<u8>>,
    #[storm(default = "''::text")]
    pub last_address: String,
    #[storm(default = "''::text")]
    pub tasks: String,
    #[storm(default = "false")]
    pub read_data: bool,
}

/// The `answer_days` table.
#[derive(Model, Debug, Clone, PartialEq)]
#[storm(
    table = "answer_days",
    check(
        name = "ck_answer_days_answers_0_and_feedback_0_and_correct_0",
        expr = "((answers >= 0) AND (feedback >= 0) AND (correct >= 0))"
    ),
    index(name = "ix_answer_days_day", columns("day")),
    foreign_key(
        name = "fk_answer_days_model_id",
        columns("model_id"),
        references = "models",
        ref_columns("id"),
        on_delete = "cascade"
    )
)]
pub struct AnswerDay {
    #[storm(primary_key)]
    pub model_id: String,
    #[storm(primary_key)]
    pub day: DateTime<Utc>,
    #[storm(default = "0")]
    pub answers: i64,
    #[storm(default = "0")]
    pub feedback: i64,
    #[storm(default = "0")]
    pub correct: i64,
}

/// The `answers` table.
#[derive(Model, Debug, Clone, PartialEq)]
#[storm(
    table = "answers",
    check(name = "ck_answers_length_label_200", expr = "(length(label) <= 200)"),
    check(
        name = "ck_answers_length_truth_label_200",
        expr = "(length(truth_label) <= 200)"
    ),
    index(
        name = "ix_answers_create_time",
        columns("create_time"),
        using = "brin"
    ),
    index(
        name = "ix_answers_model_id_create_time",
        columns("model_id", "create_time DESC")
    ),
    index(
        name = "ix_answers_shadow_of",
        columns("shadow_of"),
        predicate = "shadow_of <> ''::text"
    ),
    foreign_key(
        name = "fk_answers_model_id",
        columns("model_id"),
        references = "models",
        ref_columns("id"),
        on_delete = "cascade"
    )
)]
pub struct Answer {
    #[storm(primary_key)]
    pub id: String,
    pub create_time: DateTime<Utc>,
    pub model_id: String,
    #[storm(default = "''::text")]
    pub version_id: String,
    #[storm(default = "''::text")]
    pub label: String,
    #[storm(default = "0")]
    pub value: f64,
    #[storm(default = "0")]
    pub confidence: f64,
    #[storm(default = "'{}'::jsonb")]
    pub fields: serde_json::Value,
    pub feedback_time: Option<DateTime<Utc>>,
    #[storm(default = "''::text")]
    pub truth_label: String,
    #[storm(default = "0")]
    pub truth_value: f64,
    #[storm(default = "false")]
    pub correct: bool,
    #[storm(default = "''::text")]
    pub shadow_of: String,
    #[storm(default = "false")]
    pub agrees: bool,
    /// How the photo or sound that was asked about looked or sounded, in a few
    /// numbers.
    pub looks: Option<serde_json::Value>,
}

/// The `api_key_models` table.
#[derive(Model, Debug, Clone, PartialEq)]
#[storm(
    table = "api_key_models",
    index(name = "ix_api_key_models_model_id", columns("model_id")),
    foreign_key(
        name = "fk_api_key_models_key_id",
        columns("key_id"),
        references = "api_keys",
        ref_columns("id"),
        on_delete = "cascade"
    ),
    foreign_key(
        name = "fk_api_key_models_model_id",
        columns("model_id"),
        references = "models",
        ref_columns("id"),
        on_delete = "cascade"
    )
)]
pub struct ApiKeyModel {
    #[storm(primary_key)]
    pub key_id: String,
    #[storm(primary_key)]
    pub model_id: String,
}

/// The `api_keys` table.
#[derive(Model, Debug, Clone, PartialEq)]
#[storm(
    table = "api_keys",
    check(
        name = "ck_api_keys_length_name_between_1_and_100",
        expr = "((length(name) >= 1) AND (length(name) <= 100))"
    ),
    check(
        name = "ck_api_keys_role_between_1_and_4",
        expr = "((role >= 1) AND (role <= 4))"
    ),
    index(
        name = "ix_api_keys_user_id_create_time_id",
        columns("user_id", "create_time DESC", "id DESC")
    ),
    index(name = "uq_api_keys_secret_hash", unique, columns("secret_hash")),
    foreign_key(
        name = "fk_api_keys_user_id",
        columns("user_id"),
        references = "users",
        ref_columns("id"),
        on_delete = "cascade"
    )
)]
pub struct ApiKey {
    #[storm(primary_key)]
    pub id: String,
    pub user_id: String,
    pub name: String,
    pub prefix: String,
    pub secret_hash: String,
    pub role: i32,
    pub all_models: bool,
    pub create_time: DateTime<Utc>,
    pub last_used: Option<DateTime<Utc>>,
}

/// The `audit_events` table.
#[derive(Model, Debug, Clone, PartialEq)]
#[storm(
    table = "audit_events",
    index(
        name = "ix_audit_events_target_time_id",
        columns("target", "time DESC", "id DESC")
    ),
    index(name = "ix_audit_events_team_id_id", columns("team_id", "id DESC")),
    index(name = "ix_audit_events_time", columns("time"), using = "brin"),
    foreign_key(
        name = "fk_audit_events_team_id",
        columns("team_id"),
        references = "teams",
        ref_columns("id"),
        on_delete = "set null"
    )
)]
pub struct AuditEvent {
    #[storm(primary_key)]
    pub id: String,
    pub time: DateTime<Utc>,
    pub actor: String,
    pub action: String,
    #[storm(default = "''::text")]
    pub target: String,
    #[storm(default = "''::text")]
    pub detail: String,
    pub team_id: Option<String>,
}

/// The `benchmarks` table.
#[derive(Model, Debug, Clone, PartialEq)]
#[storm(
    table = "benchmarks",
    check(
        name = "ck_benchmarks_kind_in_class_number_ranked",
        expr = "(kind = ANY (ARRAY['class'::text, 'number'::text, 'ranked'::text]))"
    ),
    check(
        name = "ck_benchmarks_length_name_between_1_and_100",
        expr = "((length(name) >= 1) AND (length(name) <= 100))"
    ),
    check(name = "ck_benchmarks_rows_1", expr = "(rows >= 1)"),
    index(name = "ix_benchmarks_dataset_id", columns("dataset_id")),
    index(
        name = "ix_benchmarks_team_id_create_time_id",
        columns("team_id", "create_time DESC", "id DESC")
    ),
    foreign_key(
        name = "fk_benchmarks_team_id",
        columns("team_id"),
        references = "teams",
        ref_columns("id")
    )
)]
pub struct Benchmark {
    #[storm(primary_key)]
    pub id: String,
    pub create_time: DateTime<Utc>,
    pub name: String,
    pub team_id: Option<String>,
    #[storm(default = "''::text")]
    pub description: String,
    pub dataset_id: String,
    pub target: String,
    pub kind: String,
    pub rows: i64,
    #[storm(default = "''::text")]
    pub created_by: String,
}

/// The `datasets` table.
#[derive(Model, Debug, Clone, PartialEq)]
#[storm(
    table = "datasets",
    check(
        name = "ck_datasets_kind_between_1_and_7",
        expr = "((kind >= 1) AND (kind <= 7))"
    ),
    check(
        name = "ck_datasets_length_name_between_1_and_100",
        expr = "((length(name) >= 1) AND (length(name) <= 100))"
    ),
    index(name = "ix_datasets_connection_id", columns("connection_id")),
    index(name = "ix_datasets_forecast_id", columns("forecast_id")),
    index(
        name = "ix_datasets_team_id_create_time_id",
        columns("team_id", "create_time DESC", "id DESC")
    ),
    index(name = "ix_datasets_version_of", columns("version_of")),
    foreign_key(
        name = "fk_datasets_team_id",
        columns("team_id"),
        references = "teams",
        ref_columns("id")
    )
)]
pub struct Dataset {
    #[storm(primary_key)]
    pub id: String,
    pub name: String,
    pub kind: i32,
    pub rows: i64,
    #[storm(default = "'{}'::text[]")]
    pub features: Vec<String>,
    #[storm(default = "'{}'::text[]")]
    pub labels: Vec<String>,
    #[storm(default = "'{}'::bigint[]")]
    pub input_shape: Vec<i64>,
    #[storm(default = "''::text")]
    pub target: String,
    #[storm(default = "0")]
    pub size_bytes: i64,
    pub create_time: DateTime<Utc>,
    #[storm(default = "''::text")]
    pub driver: String,
    #[storm(default = "''::text")]
    pub dsn: String,
    #[storm(default = "''::text")]
    pub source_query: String,
    pub refresh_time: Option<DateTime<Utc>>,
    pub team_id: Option<String>,
    #[storm(default = "'[]'::jsonb")]
    pub columns: serde_json::Value,
    #[storm(default = "false")]
    pub number_target: bool,
    #[storm(default = "0")]
    pub skipped: i64,
    #[storm(default = "''::text")]
    pub made_from: String,
    #[storm(default = "''::text")]
    pub connection_id: String,
    #[storm(default = "''::text")]
    pub version_of: String,
    #[storm(default = "''::text")]
    pub forecast_id: String,
    #[storm(default = "'{}'::jsonb")]
    pub sample: serde_json::Value,
    #[storm(default = "'[]'::jsonb")]
    pub fixes: serde_json::Value,
}

/// The `deliveries` table.
#[derive(Model, Debug, Clone, PartialEq)]
#[storm(
    table = "deliveries",
    check(
        name = "ck_deliveries_status_between_1_and_3",
        expr = "((status >= 1) AND (status <= 3))"
    ),
    index(
        name = "ix_deliveries_create_time",
        columns("create_time"),
        using = "brin"
    ),
    index(
        name = "ix_deliveries_next_attempt_id",
        columns("next_attempt", "id"),
        predicate = "status = 1"
    ),
    index(name = "ix_deliveries_webhook_id_id", columns("webhook_id", "id DESC")),
    foreign_key(
        name = "fk_deliveries_webhook_id",
        columns("webhook_id"),
        references = "webhooks",
        ref_columns("id"),
        on_delete = "cascade"
    )
)]
pub struct Delivery {
    #[storm(primary_key)]
    pub id: String,
    pub webhook_id: String,
    pub event_id: String,
    pub event_type: String,
    pub payload: String,
    pub status: i32,
    #[storm(default = "0")]
    pub attempts: i64,
    #[storm(default = "0")]
    pub response_code: i64,
    #[storm(default = "''::text")]
    pub error: String,
    pub create_time: DateTime<Utc>,
    pub last_attempt: Option<DateTime<Utc>>,
    pub next_attempt: Option<DateTime<Utc>>,
}

/// The `documents` table.
#[derive(Model, Debug, Clone, PartialEq)]
#[storm(
    table = "documents",
    check(
        name = "ck_documents_bytes_0_and_passages_0",
        expr = "((bytes >= 0) AND (passages >= 0))"
    ),
    check(
        name = "ck_documents_length_name_between_1_and_100",
        expr = "((length(name) >= 1) AND (length(name) <= 100))"
    ),
    check(
        name = "ck_documents_status_between_1_and_5",
        expr = "((status >= 1) AND (status <= 5))"
    ),
    index(
        name = "ix_documents_collection_id_create_time_id",
        columns("collection_id", "create_time DESC", "id DESC")
    ),
    index(
        name = "ix_documents_status_create_time_id",
        columns("status", "create_time", "id")
    ),
    index(
        name = "ix_documents_team_id_collection_id",
        columns("team_id", "collection_id")
    ),
    foreign_key(
        name = "fk_documents_collection_id",
        columns("collection_id"),
        references = "collections",
        ref_columns("id"),
        on_delete = "cascade"
    ),
    foreign_key(
        name = "fk_documents_team_id",
        columns("team_id"),
        references = "teams",
        ref_columns("id")
    )
)]
pub struct Document {
    #[storm(primary_key)]
    pub id: String,
    pub create_time: DateTime<Utc>,
    pub name: String,
    pub team_id: Option<String>,
    pub collection_id: String,
    pub kind: String,
    #[storm(default = "0")]
    pub bytes: i64,
    pub status: i32,
    #[storm(default = "''::text")]
    pub error: String,
    #[storm(default = "0")]
    pub passages: i64,
    #[storm(default = "''::text")]
    pub created_by: String,
    pub end_time: Option<DateTime<Utc>>,
}

/// The `example_files` table.
#[derive(Model, Debug, Clone, PartialEq)]
#[storm(
    table = "example_files",
    check(
        name = "ck_example_files_length_file_name_255",
        expr = "(length(file_name) <= 255)"
    ),
    check(
        name = "ck_example_files_length_sha256_64",
        expr = "(length(sha256) = 64)"
    ),
    check(
        name = "ck_example_files_rows_0_and_added_rows_0_and_duplicates_0",
        expr = "((rows >= 0) AND (added_rows >= 0) AND (duplicates >= 0))"
    ),
    check(
        name = "ck_example_files_use_between_1_and_2",
        expr = "((use >= 1) AND (use <= 2))"
    ),
    index(
        name = "ix_example_files_model_id_create_time_id",
        columns("model_id", "create_time DESC", "id DESC")
    ),
    foreign_key(
        name = "fk_example_files_model_id",
        columns("model_id"),
        references = "models",
        ref_columns("id"),
        on_delete = "cascade"
    )
)]
pub struct ExampleFile {
    #[storm(primary_key)]
    pub id: String,
    pub create_time: DateTime<Utc>,
    pub model_id: String,
    pub dataset_id: String,
    #[storm(default = "''::text")]
    pub job_id: String,
    #[storm(default = "''::text")]
    pub file_name: String,
    pub sha256: String,
    #[storm(column = "use")]
    pub use_: i32,
    pub rows: i64,
    pub added_rows: i64,
    #[storm(default = "0")]
    pub duplicates: i64,
    #[storm(default = "''::text")]
    pub created_by: String,
}

/// The `models` table.
#[derive(Model, Debug, Clone, PartialEq)]
#[storm(
    table = "models",
    check(name = "ck_models_architecture", expr = "(architecture <> ''::text)"),
    check(
        name = "ck_models_cutoff_label_and_cutoff_percent_0_or_cutoff__3cf15796",
        expr = "(((cutoff_label = ''::text) AND (cutoff_percent = 0)) OR ((cutoff_label <> ''::text) AND (cutoff_percent >= 1) AND (cutoff_percent <= 99)))"
    ),
    check(
        name = "ck_models_length_description_500",
        expr = "(length(description) <= 500)"
    ),
    check(
        name = "ck_models_length_instructions_8000",
        expr = "(length(instructions) <= 8000)"
    ),
    check(
        name = "ck_models_length_name_between_1_and_100",
        expr = "((length(name) >= 1) AND (length(name) <= 100))"
    ),
    check(name = "ck_models_length_sha256_64", expr = "(length(sha256) = 64)"),
    check(
        name = "ck_models_max_tokens_1_and_max_tokens_1024",
        expr = "((max_tokens >= 1) AND (max_tokens <= 1024))"
    ),
    check(
        name = "ck_models_new_version_share_0_and_new_version_share_100",
        expr = "((new_version_share >= 0) AND (new_version_share <= 100))"
    ),
    check(
        name = "ck_models_renew_every_seconds_0_and_renew_every_second_da822642",
        expr = "((renew_every_seconds >= 0) AND (renew_every_seconds <= 31622400))"
    ),
    check(
        name = "ck_models_renew_use_between_0_and_2",
        expr = "((renew_use >= 0) AND (renew_use <= 2))"
    ),
    check(
        name = "ck_models_review_below_0_and_review_below_99",
        expr = "((review_below >= 0) AND (review_below <= 99))"
    ),
    check(name = "ck_models_size_bytes_0", expr = "(size_bytes > 0)"),
    check(
        name = "ck_models_temperature_0_and_temperature_2",
        expr = "((temperature >= (0)::double precision) AND (temperature <= (2)::double precision))"
    ),
    check(
        name = "ck_models_trial_share_0_and_trial_share_100",
        expr = "((trial_share >= 0) AND (trial_share <= 100))"
    ),
    index(
        name = "ix_models_base_model_id_id",
        columns("base_model_id", "id"),
        predicate = "base_model_id <> ''::text"
    ),
    index(
        name = "ix_models_team_id_create_time_id",
        columns("team_id", "create_time DESC", "id DESC")
    ),
    index(name = "ix_models_worker_id", columns("worker_id")),
    foreign_key(
        name = "fk_models_team_id",
        columns("team_id"),
        references = "teams",
        ref_columns("id")
    )
)]
pub struct MlModel {
    #[storm(primary_key)]
    pub id: String,
    pub name: String,
    #[storm(default = "''::text")]
    pub description: String,
    pub architecture: String,
    pub size_bytes: i64,
    pub sha256: String,
    pub create_time: DateTime<Utc>,
    pub update_time: DateTime<Utc>,
    #[storm(default = "'{}'::bigint[]")]
    pub input_shape: Vec<i64>,
    #[storm(default = "'{}'::text[]")]
    pub labels: Vec<String>,
    #[storm(default = "'{}'::text[]")]
    pub features: Vec<String>,
    #[storm(default = "''::text")]
    pub job_id: String,
    #[storm(default = "0")]
    pub accuracy: f64,
    pub team_id: Option<String>,
    #[storm(default = "''::text")]
    pub worker_id: String,
    #[storm(default = "'[]'::jsonb")]
    pub columns: serde_json::Value,
    #[storm(default = "''::text")]
    pub instructions: String,
    #[storm(default = "0.7")]
    pub temperature: f64,
    #[storm(default = "256")]
    pub max_tokens: i32,
    #[storm(default = "false")]
    pub on_device: bool,
    #[storm(default = "''::text")]
    pub version_id: String,
    #[storm(default = "''::text")]
    pub base_model_id: String,
    #[storm(default = "''::text")]
    pub trial_version_id: String,
    #[storm(default = "0")]
    pub trial_share: i32,
    #[storm(default = "false")]
    pub trial_shadow: bool,
    pub trial_start: Option<DateTime<Utc>>,
    #[storm(default = "0")]
    pub new_version_share: i32,
    #[storm(default = "0")]
    pub renew_every_seconds: i64,
    #[storm(default = "0")]
    pub renew_use: i32,
    pub renew_warned_for: Option<DateTime<Utc>>,
    #[storm(default = "''::text")]
    pub cutoff_label: String,
    #[storm(default = "0")]
    pub cutoff_percent: i32,
    #[storm(default = "0")]
    pub review_below: i32,
    #[storm(default = "false")]
    pub retrain_on_alert: bool,
    /// Above 0, the size of the pieces its photos are cut into (see
    /// `mimir_arch::tensors::PIECE`).
    #[storm(default = "0")]
    pub piece: i64,
    /// How its photos are shown to it: 1 upright, 0 as they were saved, as the
    /// Go server did (see `mimir_arch::media::Shown`).
    #[storm(default = "0")]
    pub shown: i32,
}

/// The `passages` table.
#[derive(Model, Debug, Clone, PartialEq)]
#[storm(
    table = "passages",
    check(name = "ck_passages_number_1", expr = "(number >= 1)"),
    check(
        name = "ck_passages_start_seconds_0_and_end_seconds_start_seconds",
        expr = "((start_seconds >= (0)::double precision) AND (end_seconds >= start_seconds))"
    ),
    index(name = "ix_passages_collection_id", columns("collection_id")),
    index(name = "ix_passages_document_id", columns("document_id")),
    index(name = "ix_passages_search", columns("search"), using = "gin"),
    foreign_key(
        name = "fk_passages_collection_id",
        columns("collection_id"),
        references = "collections",
        ref_columns("id"),
        on_delete = "cascade"
    ),
    foreign_key(
        name = "fk_passages_document_id",
        columns("document_id"),
        references = "documents",
        ref_columns("id"),
        on_delete = "cascade"
    )
)]
pub struct Passage {
    #[storm(primary_key)]
    pub id: String,
    pub create_time: DateTime<Utc>,
    pub document_id: String,
    pub collection_id: String,
    pub number: i32,
    pub text: String,
    pub vector: Option<Vec<u8>>,
    #[storm(generated = "to_tsvector('english'::regconfig, text)")]
    pub search: stormbreaker::TsVector,
    #[storm(default = "0")]
    pub start_seconds: f64,
    #[storm(default = "0")]
    pub end_seconds: f64,
}

/// The `recovery_codes` table.
#[derive(Model, Debug, Clone, PartialEq)]
#[storm(
    table = "recovery_codes",
    foreign_key(
        name = "fk_recovery_codes_user_id",
        columns("user_id"),
        references = "users",
        ref_columns("id"),
        on_delete = "cascade"
    )
)]
pub struct RecoveryCode {
    #[storm(primary_key)]
    pub user_id: String,
    #[storm(primary_key)]
    pub code_hash: String,
}

/// The `scorings` table.
#[derive(Model, Debug, Clone, PartialEq)]
#[storm(
    table = "scorings",
    check(
        name = "ck_scorings_length_name_between_1_and_100",
        expr = "((length(name) >= 1) AND (length(name) <= 100))"
    ),
    check(
        name = "ck_scorings_rows_0_and_done_0_and_failed_0_and_repeat_seconds_0",
        expr = "((rows >= 0) AND (done >= 0) AND (failed >= 0) AND (repeat_seconds >= 0))"
    ),
    check(
        name = "ck_scorings_status_between_1_and_5",
        expr = "((status >= 1) AND (status <= 5))"
    ),
    index(name = "ix_scorings_connection_id", columns("connection_id")),
    index(name = "ix_scorings_model_id", columns("model_id")),
    index(
        name = "ix_scorings_next_run_id",
        columns("next_run", "id"),
        predicate = "repeat_seconds > 0"
    ),
    index(
        name = "ix_scorings_status_create_time_id",
        columns("status", "create_time", "id")
    ),
    index(
        name = "ix_scorings_team_id_create_time_id",
        columns("team_id", "create_time DESC", "id DESC")
    ),
    foreign_key(
        name = "fk_scorings_model_id",
        columns("model_id"),
        references = "models",
        ref_columns("id"),
        on_delete = "cascade"
    ),
    foreign_key(
        name = "fk_scorings_team_id",
        columns("team_id"),
        references = "teams",
        ref_columns("id")
    )
)]
pub struct Scoring {
    #[storm(primary_key)]
    pub id: String,
    pub create_time: DateTime<Utc>,
    pub name: String,
    pub team_id: Option<String>,
    pub model_id: String,
    #[storm(default = "''::text")]
    pub dataset_id: String,
    #[storm(default = "''::text")]
    pub driver: String,
    #[storm(default = "''::text")]
    pub dsn: String,
    #[storm(default = "''::text")]
    pub source_query: String,
    pub status: i32,
    #[storm(default = "''::text")]
    pub error: String,
    #[storm(default = "0")]
    pub rows: i64,
    #[storm(default = "0")]
    pub done: i64,
    #[storm(default = "0")]
    pub failed: i64,
    #[storm(default = "'{}'::text[]")]
    pub columns: Vec<String>,
    #[storm(default = "0")]
    pub result_bytes: i64,
    #[storm(default = "''::text")]
    pub version_id: String,
    #[storm(default = "''::text")]
    pub created_by: String,
    pub start_time: Option<DateTime<Utc>>,
    pub end_time: Option<DateTime<Utc>>,
    #[storm(default = "0")]
    pub repeat_seconds: i64,
    pub next_run: Option<DateTime<Utc>>,
    #[storm(default = "0")]
    pub runs: i64,
    #[storm(default = "''::text")]
    pub connection_id: String,
}

/// The `solution_pins` table.
#[derive(Model, Debug, Clone, PartialEq)]
#[storm(
    table = "solution_pins",
    check(
        name = "ck_solution_pins_kind_in_own_forecast_visits_documents_ask",
        expr = "(kind = ANY (ARRAY['own'::text, 'forecast'::text, 'visits'::text, 'documents'::text, 'ask'::text]))"
    ),
    foreign_key(
        name = "fk_solution_pins_user_id",
        columns("user_id"),
        references = "users",
        ref_columns("id"),
        on_delete = "cascade"
    )
)]
pub struct SolutionPin {
    #[storm(primary_key)]
    pub user_id: String,
    #[storm(primary_key)]
    pub kind: String,
    #[storm(primary_key, column = "ref", default = "''::text")]
    pub ref_: String,
    pub position: i32,
}

/// The `solution_runs` table.
#[derive(Model, Debug, Clone, PartialEq)]
#[storm(
    table = "solution_runs",
    check(
        name = "ck_solution_runs_rows_0_and_done_0_and_failed_0_and_re_79429460",
        expr = "((rows >= 0) AND (done >= 0) AND (failed >= 0) AND (results >= 0) AND (keys >= 0))"
    ),
    check(
        name = "ck_solution_runs_source_in_saved_upload",
        expr = "(source = ANY (ARRAY['saved'::text, 'upload'::text]))"
    ),
    check(
        name = "ck_solution_runs_status_between_1_and_5",
        expr = "((status >= 1) AND (status <= 5))"
    ),
    index(
        name = "ix_solution_runs_solution_id_create_time_id",
        columns("solution_id", "create_time DESC", "id DESC")
    ),
    index(
        name = "ix_solution_runs_status_create_time_id",
        columns("status", "create_time", "id")
    ),
    foreign_key(
        name = "fk_solution_runs_solution_id",
        columns("solution_id"),
        references = "solutions",
        ref_columns("id"),
        on_delete = "cascade"
    )
)]
pub struct SolutionRun {
    #[storm(primary_key)]
    pub id: String,
    pub create_time: DateTime<Utc>,
    pub solution_id: String,
    #[storm(default = "'saved'::text")]
    pub source: String,
    pub status: i32,
    #[storm(default = "''::text")]
    pub error: String,
    #[storm(default = "0")]
    pub rows: i64,
    #[storm(default = "0")]
    pub done: i64,
    #[storm(default = "0")]
    pub failed: i64,
    #[storm(default = "'{}'::text[]")]
    pub columns: Vec<String>,
    #[storm(default = "0")]
    pub results: i64,
    #[storm(default = "0")]
    pub keys: i64,
    #[storm(default = "0")]
    pub result_bytes: i64,
    #[storm(default = "'{}'::jsonb")]
    pub notes: serde_json::Value,
    #[storm(default = "''::text")]
    pub created_by: String,
    pub start_time: Option<DateTime<Utc>>,
    pub end_time: Option<DateTime<Utc>>,
}

/// The `solutions` table.
#[derive(Model, Debug, Clone, PartialEq)]
#[storm(
    table = "solutions",
    check(
        name = "ck_solutions_length_name_between_1_and_100",
        expr = "((length(name) >= 1) AND (length(name) <= 100))"
    ),
    index(name = "ix_solutions_connection_id", columns("connection_id")),
    index(
        name = "ix_solutions_team_id_create_time_id",
        columns("team_id", "create_time DESC", "id DESC")
    ),
    foreign_key(
        name = "fk_solutions_team_id",
        columns("team_id"),
        references = "teams",
        ref_columns("id")
    )
)]
pub struct Solution {
    #[storm(primary_key)]
    pub id: String,
    pub create_time: DateTime<Utc>,
    pub name: String,
    pub team_id: Option<String>,
    #[storm(default = "''::text")]
    pub about: String,
    #[storm(default = "''::text")]
    pub dataset_id: String,
    #[storm(default = "'{}'::jsonb")]
    pub steps: serde_json::Value,
    #[storm(default = "''::text")]
    pub created_by: String,
    #[storm(default = "''::text")]
    pub driver: String,
    #[storm(default = "''::text")]
    pub dsn: String,
    #[storm(default = "''::text")]
    pub connection_id: String,
    #[storm(default = "''::text")]
    pub source_query: String,
}

/// The `training_jobs` table.
#[derive(Model, Debug, Clone, PartialEq)]
#[storm(
    table = "training_jobs",
    check(
        name = "ck_training_jobs_groups_0_or_groups_between_2_and_8",
        expr = "((groups = 0) OR ((groups >= 2) AND (groups <= 8)))"
    ),
    check(
        name = "ck_training_jobs_length_also_4000",
        expr = "(length(also) <= 4000)"
    ),
    check(
        name = "ck_training_jobs_length_layers_200",
        expr = "(length(layers) <= 200)"
    ),
    check(
        name = "ck_training_jobs_length_name_between_1_and_100",
        expr = "((length(name) >= 1) AND (length(name) <= 100))"
    ),
    check(
        name = "ck_training_jobs_length_rules_4000",
        expr = "(length(rules) <= 4000)"
    ),
    check(name = "ck_training_jobs_min_new_rows_0", expr = "(min_new_rows >= 0)"),
    check(
        name = "ck_training_jobs_status_between_1_and_5",
        expr = "((status >= 1) AND (status <= 5))"
    ),
    check(
        name = "ck_training_jobs_workers_between_0_and_16",
        expr = "((workers >= 0) AND (workers <= 16))"
    ),
    index(name = "ix_training_jobs_dataset_id", columns("dataset_id")),
    index(
        name = "ix_training_jobs_next_run_id",
        columns("next_run", "id"),
        predicate = "repeat_seconds > 0"
    ),
    index(name = "ix_training_jobs_run_on", columns("run_on")),
    index(
        name = "ix_training_jobs_status_create_time_id",
        columns("status", "create_time", "id")
    ),
    index(
        name = "ix_training_jobs_study_of_create_time_id",
        columns("study_of", "create_time DESC", "id DESC"),
        predicate = "study_of <> ''::text"
    ),
    index(
        name = "ix_training_jobs_team_id_create_time_id",
        columns("team_id", "create_time DESC", "id DESC")
    ),
    index(name = "ix_training_jobs_worker", columns("worker")),
    foreign_key(
        name = "fk_training_jobs_dataset_id",
        columns("dataset_id"),
        references = "datasets",
        ref_columns("id"),
        on_delete = "restrict"
    ),
    foreign_key(
        name = "fk_training_jobs_team_id",
        columns("team_id"),
        references = "teams",
        ref_columns("id")
    )
)]
pub struct TrainingJob {
    #[storm(primary_key)]
    pub id: String,
    pub name: String,
    #[storm(default = "''::text")]
    pub description: String,
    pub architecture: String,
    pub dataset_id: String,
    pub epochs: i64,
    pub batch_size: i64,
    pub learning_rate: f64,
    pub hold_out: f64,
    pub status: i32,
    #[storm(default = "''::text")]
    pub error: String,
    #[storm(default = "0")]
    pub epoch: i64,
    #[storm(default = "0")]
    pub step: i64,
    #[storm(default = "0")]
    pub steps_per_epoch: i64,
    #[storm(default = "'[]'::jsonb")]
    pub history: serde_json::Value,
    #[storm(default = "''::text")]
    pub model_id: String,
    #[storm(default = "''::text")]
    pub worker: String,
    #[storm(default = "''::text")]
    pub created_by: String,
    pub create_time: DateTime<Utc>,
    pub start_time: Option<DateTime<Utc>>,
    pub end_time: Option<DateTime<Utc>>,
    #[storm(default = "0")]
    pub repeat_seconds: i64,
    pub next_run: Option<DateTime<Utc>>,
    #[storm(default = "''::text")]
    pub parent_id: String,
    #[storm(default = "''::text")]
    pub base_model_id: String,
    #[storm(default = "''::text")]
    pub note: String,
    pub team_id: Option<String>,
    #[storm(default = "''::text")]
    pub run_on: String,
    #[storm(default = "''::text")]
    pub layers: String,
    #[storm(default = "0")]
    pub min_new_rows: i64,
    #[storm(default = "0")]
    pub trained_rows: i64,
    pub check_time: Option<DateTime<Utc>>,
    #[storm(default = "''::text")]
    pub check_note: String,
    #[storm(default = "'{}'::jsonb")]
    pub report: serde_json::Value,
    #[storm(default = "''::text")]
    pub start_from: String,
    #[storm(default = "false")]
    pub balance: bool,
    #[storm(default = "''::text")]
    pub rules: String,
    #[storm(default = "0")]
    pub groups: i64,
    #[storm(default = "''::text")]
    pub study_of: String,
    #[storm(default = "''::text")]
    pub also: String,
    #[storm(default = "'[]'::jsonb")]
    pub days_off: serde_json::Value,
    #[storm(default = "0")]
    pub workers: i64,
    #[storm(default = "false")]
    pub fresh: bool,
    #[storm(default = "''::text")]
    pub forecast_id: String,
    #[storm(default = "false")]
    pub learn_all: bool,
    #[storm(default = "0")]
    pub look_closely: i64,
    #[storm(default = "''::text")]
    pub keep_together: String,
    /// The share right of the model a run made, where its passes don't say: a
    /// network keeps the one that did best, and may go on from there.
    pub accuracy: Option<f64>,
}

/// The `usage` table.
#[derive(Model, Debug, Clone, PartialEq)]
#[storm(
    table = "usage",
    check(name = "ck_usage_length_month_7", expr = "(length(month) = 7)"),
    index(name = "ix_usage_user_id", columns("user_id")),
    foreign_key(
        name = "fk_usage_user_id",
        columns("user_id"),
        references = "users",
        ref_columns("id"),
        on_delete = "cascade"
    )
)]
pub struct Usage {
    #[storm(primary_key)]
    pub month: String,
    #[storm(primary_key)]
    pub user_id: String,
    #[storm(primary_key, default = "''::text")]
    pub key_id: String,
    #[storm(default = "''::text")]
    pub key_name: String,
    #[storm(default = "0")]
    pub predictions: i64,
}

/// The `user_models` table.
#[derive(Model, Debug, Clone, PartialEq)]
#[storm(
    table = "user_models",
    index(name = "ix_user_models_model_id", columns("model_id")),
    foreign_key(
        name = "fk_user_models_model_id",
        columns("model_id"),
        references = "models",
        ref_columns("id"),
        on_delete = "cascade"
    ),
    foreign_key(
        name = "fk_user_models_user_id",
        columns("user_id"),
        references = "users",
        ref_columns("id"),
        on_delete = "cascade"
    )
)]
pub struct UserModel {
    #[storm(primary_key)]
    pub user_id: String,
    #[storm(primary_key)]
    pub model_id: String,
}

/// The `visit_forecasts` table.
#[derive(Model, Debug, Clone, PartialEq)]
#[storm(
    table = "visit_forecasts",
    check(
        name = "ck_visit_forecasts_history_months_0",
        expr = "(history_months >= 0)"
    ),
    check(
        name = "ck_visit_forecasts_length_name_between_1_and_100",
        expr = "((length(name) >= 1) AND (length(name) <= 100))"
    ),
    check(
        name = "ck_visit_forecasts_question_in_chance_amount",
        expr = "(question = ANY (ARRAY[''::text, 'chance'::text, 'amount'::text]))"
    ),
    check(
        name = "ck_visit_forecasts_recent_days_0_and_longer_days_0_and_c6c5f6be",
        expr = "((recent_days >= 0) AND (longer_days >= 0) AND (average_days >= 0) AND (ahead_days >= 0))"
    ),
    check(
        name = "ck_visit_forecasts_teaches_0_and_repeat_seconds_0",
        expr = "((teaches >= 0) AND (repeat_seconds >= 0))"
    ),
    index(name = "ix_visit_forecasts_connection_id", columns("connection_id")),
    index(
        name = "ix_visit_forecasts_next_run_id",
        columns("next_run", "id"),
        predicate = "repeat_seconds > 0"
    ),
    index(
        name = "ix_visit_forecasts_team_id_create_time_id",
        columns("team_id", "create_time DESC", "id DESC")
    ),
    foreign_key(
        name = "fk_visit_forecasts_team_id",
        columns("team_id"),
        references = "teams",
        ref_columns("id")
    )
)]
pub struct VisitForecast {
    #[storm(primary_key)]
    pub id: String,
    pub create_time: DateTime<Utc>,
    pub name: String,
    pub team_id: Option<String>,
    #[storm(default = "''::text")]
    pub driver: String,
    #[storm(default = "''::text")]
    pub dsn: String,
    #[storm(default = "''::text")]
    pub orders_query: String,
    #[storm(default = "''::text")]
    pub visits_query: String,
    #[storm(default = "'{}'::jsonb")]
    pub findings: serde_json::Value,
    #[storm(default = "''::text")]
    pub chance_job_id: String,
    #[storm(default = "''::text")]
    pub amount_job_id: String,
    #[storm(default = "''::text")]
    pub chance_model_id: String,
    #[storm(default = "''::text")]
    pub amount_model_id: String,
    #[storm(default = "''::text")]
    pub error: String,
    #[storm(default = "''::text")]
    pub created_by: String,
    pub taught_at: Option<DateTime<Utc>>,
    #[storm(default = "0")]
    pub teaches: i64,
    #[storm(default = "0")]
    pub repeat_seconds: i64,
    pub next_run: Option<DateTime<Utc>>,
    #[storm(default = "0")]
    pub history_months: i64,
    #[storm(default = "'{}'::jsonb")]
    pub proof: serde_json::Value,
    #[storm(default = "''::text")]
    pub connection_id: String,
    #[storm(default = "''::text")]
    pub promos_query: String,
    #[storm(default = "''::text")]
    pub days_off_query: String,
    #[storm(default = "''::text")]
    pub question: String,
    #[storm(default = "0")]
    pub recent_days: i64,
    #[storm(default = "0")]
    pub longer_days: i64,
    #[storm(default = "0")]
    pub average_days: i64,
    #[storm(default = "0")]
    pub ahead_days: i64,
    #[storm(default = "'{}'::jsonb")]
    pub spec: serde_json::Value,
}

/// The `visit_plans` table.
#[derive(Model, Debug, Clone, PartialEq)]
#[storm(
    table = "visit_plans",
    check(
        name = "ck_visit_plans_done_0_and_total_0_and_repeat_seconds_0",
        expr = "((done >= 0) AND (total >= 0) AND (repeat_seconds >= 0))"
    ),
    check(
        name = "ck_visit_plans_length_name_between_1_and_100",
        expr = "((length(name) >= 1) AND (length(name) <= 100))"
    ),
    check(
        name = "ck_visit_plans_status_between_1_and_5",
        expr = "((status >= 1) AND (status <= 5))"
    ),
    index(name = "ix_visit_plans_connection_id", columns("connection_id")),
    index(
        name = "ix_visit_plans_next_run_id",
        columns("next_run", "id"),
        predicate = "repeat_seconds > 0"
    ),
    index(
        name = "ix_visit_plans_status_create_time_id",
        columns("status", "create_time", "id")
    ),
    index(
        name = "ix_visit_plans_team_id_create_time_id",
        columns("team_id", "create_time DESC", "id DESC")
    ),
    foreign_key(
        name = "fk_visit_plans_team_id",
        columns("team_id"),
        references = "teams",
        ref_columns("id")
    )
)]
pub struct VisitPlan {
    #[storm(primary_key)]
    pub id: String,
    pub create_time: DateTime<Utc>,
    pub name: String,
    pub team_id: Option<String>,
    #[storm(default = "''::text")]
    pub model_id: String,
    #[storm(default = "''::text")]
    pub dataset_id: String,
    #[storm(default = "''::text")]
    pub driver: String,
    #[storm(default = "''::text")]
    pub dsn: String,
    #[storm(default = "''::text")]
    pub customers_query: String,
    #[storm(default = "''::text")]
    pub salespeople_query: String,
    #[storm(default = "'{}'::jsonb")]
    pub settings: serde_json::Value,
    pub status: i32,
    #[storm(default = "''::text")]
    pub error: String,
    #[storm(default = "''::text")]
    pub stage: String,
    #[storm(default = "0")]
    pub done: i64,
    #[storm(default = "0")]
    pub total: i64,
    #[storm(default = "''::text")]
    pub start_date: String,
    #[storm(default = "''::text")]
    pub end_date: String,
    #[storm(default = "0")]
    pub customers: i64,
    #[storm(default = "0")]
    pub left_out: i64,
    #[storm(default = "0")]
    pub unassigned: i64,
    #[storm(default = "0")]
    pub unplaced: i64,
    #[storm(default = "0")]
    pub failed: i64,
    #[storm(default = "0")]
    pub salespeople: i64,
    #[storm(default = "0")]
    pub visits: i64,
    #[storm(default = "0")]
    pub km: f64,
    #[storm(default = "0")]
    pub covered: f64,
    #[storm(default = "0")]
    pub need_look: i64,
    #[storm(default = "'{}'::text[]")]
    pub warnings: Vec<String>,
    #[storm(default = "'[]'::jsonb")]
    pub areas: serde_json::Value,
    #[storm(default = "''::text")]
    pub created_by: String,
    pub start_time: Option<DateTime<Utc>>,
    pub end_time: Option<DateTime<Utc>>,
    #[storm(default = "0")]
    pub repeat_seconds: i64,
    #[storm(default = "'{}'::jsonb")]
    pub schedule: serde_json::Value,
    pub next_run: Option<DateTime<Utc>>,
    #[storm(default = "0")]
    pub runs: i64,
    #[storm(default = "''::text")]
    pub connection_id: String,
    #[storm(default = "'[]'::jsonb")]
    pub days_off: serde_json::Value,
    #[storm(default = "0")]
    pub work_days: i64,
}

/// The `worker_samples` table.
#[derive(Model, Debug, Clone, PartialEq)]
#[storm(
    table = "worker_samples",
    index(name = "ix_worker_samples_time", columns("time"), using = "brin"),
    foreign_key(
        name = "fk_worker_samples_worker_id",
        columns("worker_id"),
        references = "workers",
        ref_columns("id"),
        on_delete = "cascade"
    )
)]
pub struct WorkerSample {
    #[storm(primary_key)]
    pub worker_id: String,
    #[storm(primary_key)]
    pub time: DateTime<Utc>,
    pub cpu_percent: f64,
    pub memory_used: i64,
    pub memory_total: i64,
    pub disk_used: i64,
    pub disk_total: i64,
    pub busy: i64,
    pub capacity: i64,
}
