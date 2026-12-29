// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Rows go in and come back out through the models. Needs
//! MIMIR_TEST_DATABASE_URL, set to a database with the schema in it
//! (`mimir-server migrate`); without it the tests say so and pass.

use chrono::{SubsecRound, Utc};
use mimir_store::*;
use stormbreaker::driver::postgres::PgDb;
use stormbreaker::shard::Unsharded;
use stormbreaker::{Crud, Model};

fn database() -> stormbreaker::Result<Option<PgDb>> {
    let Ok(url) = std::env::var("MIMIR_TEST_DATABASE_URL") else {
        eprintln!("MIMIR_TEST_DATABASE_URL is not set; skipping");
        return Ok(None);
    };
    PgDb::connect(&url).map(Some)
}

/// Reads one row, if there is one: every column a model names must exist, and
/// a row there must decode into the fields' types.
fn read<M: Model<Shard = Unsharded>>(db: &PgDb) -> stormbreaker::Result<()> {
    M::query().first(db).map(|_| ())
}

#[test]
fn every_model_reads_its_table() -> stormbreaker::Result<()> {
    let Some(db) = database()? else {
        return Ok(());
    };
    read::<Answer>(&db)?;
    read::<AnswerDay>(&db)?;
    read::<ApiKey>(&db)?;
    read::<ApiKeyModel>(&db)?;
    read::<Architecture>(&db)?;
    read::<AuditEvent>(&db)?;
    read::<Benchmark>(&db)?;
    read::<BenchmarkScore>(&db)?;
    read::<Collection>(&db)?;
    read::<Connection>(&db)?;
    read::<DataCheck>(&db)?;
    read::<Dataset>(&db)?;
    read::<Delivery>(&db)?;
    read::<Document>(&db)?;
    read::<ExampleFile>(&db)?;
    read::<KnownAnswer>(&db)?;
    read::<MlModel>(&db)?;
    read::<ModelVersion>(&db)?;
    read::<Passage>(&db)?;
    read::<RecoveryCode>(&db)?;
    read::<Scoring>(&db)?;
    read::<Session>(&db)?;
    read::<Setting>(&db)?;
    read::<SignInIdentity>(&db)?;
    read::<Solution>(&db)?;
    read::<SolutionPin>(&db)?;
    read::<SolutionRun>(&db)?;
    read::<Team>(&db)?;
    read::<TestQuestion>(&db)?;
    read::<TrainingJob>(&db)?;
    read::<Usage>(&db)?;
    read::<User>(&db)?;
    read::<UserModel>(&db)?;
    read::<UserTemplate>(&db)?;
    read::<VisitForecast>(&db)?;
    read::<VisitPlan>(&db)?;
    read::<VisitPlanSalesperson>(&db)?;
    read::<Webhook>(&db)?;
    read::<Worker>(&db)?;
    read::<WorkerSample>(&db)?;
    Ok(())
}

#[test]
fn a_team_goes_in_and_comes_back() -> stormbreaker::Result<()> {
    let Some(db) = database()? else {
        return Ok(());
    };
    let id = format!("test-team-{}", std::process::id());
    let mut team = Team {
        id: id.clone(),
        name: id.clone(),
        create_time: Utc::now().trunc_subsecs(6),
    };
    team.insert(&db)?;
    let got = Team::find(&db, id.clone())?;
    team.delete(&db)?;
    assert_eq!(got, Some(team));
    assert_eq!(Team::find(&db, id)?, None);
    Ok(())
}
