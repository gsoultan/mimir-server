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

pub mod schema;
mod tables;

pub use tables::{
    Answer, AnswerDay, ApiKey, ApiKeyModel, Architecture, AuditEvent, Benchmark, BenchmarkScore,
    Collection, Connection, DataCheck, Dataset, Delivery, Document, ExampleFile, KnownAnswer,
    MlModel, ModelVersion, Passage, RecoveryCode, Scoring, Session, Setting, SignInIdentity,
    Solution, SolutionPin, SolutionRun, Team, TestQuestion, TrainingJob, Usage, User, UserModel,
    UserTemplate, VisitForecast, VisitPlan, VisitPlanSalesperson, Webhook, Worker, WorkerSample,
};

use stormbreaker::driver::postgres::PgDb;
use stormbreaker::migrate::{self, AutoOptions, Plan};
use stormbreaker::schema::TableDef;
use stormbreaker::Model;

/// Every table of the Go server's store.
pub fn tables() -> [&'static TableDef; 40] {
    [
        Team::TABLE,
        User::TABLE,
        Answer::TABLE,
        AnswerDay::TABLE,
        ApiKey::TABLE,
        ApiKeyModel::TABLE,
        Architecture::TABLE,
        AuditEvent::TABLE,
        Benchmark::TABLE,
        BenchmarkScore::TABLE,
        Collection::TABLE,
        Connection::TABLE,
        DataCheck::TABLE,
        Dataset::TABLE,
        Delivery::TABLE,
        Document::TABLE,
        ExampleFile::TABLE,
        KnownAnswer::TABLE,
        MlModel::TABLE,
        ModelVersion::TABLE,
        Passage::TABLE,
        RecoveryCode::TABLE,
        Scoring::TABLE,
        Session::TABLE,
        Setting::TABLE,
        SignInIdentity::TABLE,
        Solution::TABLE,
        SolutionPin::TABLE,
        SolutionRun::TABLE,
        TestQuestion::TABLE,
        TrainingJob::TABLE,
        Usage::TABLE,
        UserModel::TABLE,
        UserTemplate::TABLE,
        VisitForecast::TABLE,
        VisitPlan::TABLE,
        VisitPlanSalesperson::TABLE,
        Webhook::TABLE,
        Worker::TABLE,
        WorkerSample::TABLE,
    ]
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
