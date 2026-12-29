// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What the database keeps of the examples a model is given.

use chrono::Utc;
use mimir_store as tables;
use mimir_training::jobs::JobStatus;
use stormbreaker::aio::AsyncCrud as _;
use stormbreaker::driver::postgres::AsyncPgDb;
use stormbreaker::prelude::*;
use stormbreaker::Error;
use tables::TrainingJob as Run;

/// Whether a run other than model `m`'s own learned from `dataset`:
/// another model's, or one of no model yet. `first` is the run that taught
/// `m`'s first version.
pub async fn others_use(
    db: &AsyncPgDb,
    dataset: &str,
    m: &tables::MlModel,
    first: &str,
) -> Result<bool, Error> {
    Run::query()
        .filter(Run::DATASET_ID.eq(dataset.to_owned()))
        .filter(Run::MODEL_ID.ne(m.id.clone()))
        .filter(Run::BASE_MODEL_ID.ne(m.id.clone()))
        .filter(Run::ID.not_in(vec![m.job_id.clone(), first.to_owned()]))
        .exists_async(db)
        .await
}

/// Cancels a run that still waits, with a note that says why; false when
/// it has started: that one carries on. Go's `CancelQueued`.
pub async fn cancel_queued(db: &AsyncPgDb, id: &str, why: &str) -> Result<bool, Error> {
    let sets = vec![
        Run::STATUS.set(JobStatus::Cancelled as i32),
        Run::NOTE.set(why.to_owned()),
        Run::END_TIME.set(Some(Utc::now())),
    ];
    let n = Run::query()
        .filter(Run::ID.eq(id.to_owned()))
        .filter(Run::STATUS.eq(JobStatus::Queued as i32))
        .update_async(db, sets)
        .await?;
    Ok(n > 0)
}

/// Keeps what is known of a newer file: Go's `AddExampleFile`.
pub async fn add_file(db: &AsyncPgDb, f: &mut tables::ExampleFile) -> Result<(), Error> {
    f.insert_async(db).await.map(|_| ())
}
