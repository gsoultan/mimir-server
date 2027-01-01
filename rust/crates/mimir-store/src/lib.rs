// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! mimir-server's records in PostgreSQL, through stormbreaker.
//!
//! The models here are the schema: [`schema::bring_up`] makes a database
//! match them. There are no migrations beside them.

pub mod batch;
pub mod schema;
mod tables;

pub use tables::{
    Answer, AnswerDay, ApiKey, ApiKeyModel, Architecture, AuditEvent, Benchmark, BenchmarkScore,
    Collection, Connection, DataCheck, Dataset, Delivery, Document, ExampleFile, KnownAnswer,
    MlModel, ModelVersion, Passage, RecoveryCode, Scoring, Session, Setting, SignInIdentity,
    Solution, SolutionPin, SolutionRun, Team, TestQuestion, TrainingJob, Usage, User, UserModel,
    UserTemplate, VisitForecast, VisitPlan, VisitPlanSalesperson, Webhook, Worker, WorkerSample,
};

use stormbreaker::schema::TableDef;
use stormbreaker::Model;

/// Every table of the main database.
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
