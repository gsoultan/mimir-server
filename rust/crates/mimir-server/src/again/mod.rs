// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Teaching a model again: from a newer file of its examples, from its own
//! database or storage, or from its answers that people checked. The path
//! /api/models/{id}/examples that apps send a file to, and what an alert
//! starts on its own.
//!
//! Each puts a run in the queue that goes on from the model. They need the
//! queue in this process, so they are served only where it runs.

mod answers;
mod newer;
mod renew;
mod store;
mod teach;
mod turns;

use std::rc::Rc;
use std::time::Duration;

use kakarot::{grpcx, Code, Error, Result};
use mimir_store as tables;
use mimir_training::jobs::Job;

pub use self::turns::{Turn, Turns};
use crate::accounts::service::actor;
use crate::app::Core;
use crate::auth::Principal;
use crate::datasets::service::{DatasetService, Datasets};
use crate::models::service::ModelService;
use crate::models::Models;
use crate::scorings::models::endpoint;
use crate::training::calls::Training;
use crate::training::rows::job_of;

/// How long a file waits for another one for the same model. Reading one
/// takes seconds; fetching rows from a database can take minutes.
const WAIT: Duration = Duration::from_secs(5 * 60);

/// The most bytes of a copy's name.
const MAX_NAME: usize = 100;

/// The calls that teach a model again.
#[derive(Clone)]
pub struct Again {
    training: Training,
    models: Models,
    datasets: Datasets,
    turns: Turns,
    /// The data folder.
    data: String,
}

impl Again {
    pub fn new(core: &Core) -> Again {
        let (db, record) = (|| core.db.clone(), || core.record.clone());
        let shared = &core.shared;
        Again {
            training: Training::new(core),
            models: Models::new(db(), shared.data.clone(), record()),
            datasets: Datasets::new(db(), shared.secrets.clone(), shared.data.clone(), record())
                .taking(shared.uploads.clone()),
            turns: shared.turns.clone(),
            data: shared.data.clone(),
        }
    }

    /// Adds `TeachAgain` to the model calls, and `RenewExamples` and
    /// `TeachCheckedAnswers` to the dataset calls.
    pub fn add_calls(
        &self,
        models: &grpcx::Service<ModelService>,
        datasets: &grpcx::Service<DatasetService>,
    ) {
        let s = Rc::new(self.clone());
        models.unary("TeachAgain", endpoint(&s, Again::teach_again));
        datasets.unary("RenewExamples", endpoint(&s, Again::renew_examples));
        datasets.unary(
            "TeachCheckedAnswers",
            endpoint(&s, Again::teach_checked_answers),
        );
    }

    /// This model to itself: two files for it are taken one after the
    /// other, so that rows added by one aren't lost to the other.
    async fn turn(&self, m: &tables::MlModel) -> Result<Turn> {
        self.turns.take(&m.id, WAIT).await.ok_or_else(|| {
            let why = format!(
                "{} is still being given other examples. Try again in a moment.",
                m.name
            );
            Error::new(Code::UNAVAILABLE, why)
        })
    }
}

/// The run that goes on from model `m`, set up as `from`, the run that made
/// the version answering now, and learning from `d`.
fn next_pass(
    m: &tables::MlModel,
    from: tables::TrainingJob,
    d: &tables::Dataset,
    p: &Principal,
) -> Job {
    let from = job_of(from);
    let first = |parent: String, id: String| if parent.is_empty() { id } else { parent };
    Job {
        name: m.name.clone(),
        description: from.description,
        architecture: m.architecture.clone(),
        dataset_id: d.id.clone(),
        settings: from.settings,
        created_by: actor(p),
        team_id: m.team_id.clone().unwrap_or_default(),
        run_on: from.run_on,
        parent_id: first(from.parent_id, from.id),
        base_model_id: m.id.clone(),
        trained_rows: d.rows,
        ..Job::default()
    }
}

/// The name of a model's own copy of its examples.
fn copy_name(model: &str) -> String {
    const REST: &str = " examples";
    let mut end = model.len().min(MAX_NAME - REST.len());
    while !model.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}{REST}", model.get(..end).unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copies_are_named() {
        assert_eq!(copy_name("Churn"), "Churn examples");
        let long = copy_name(&"é".repeat(60));
        assert_eq!(long, format!("{} examples", "é".repeat(45)));
        assert_eq!(copy_name(&"x".repeat(200)).len(), 100);
        assert_eq!(copy_name(&"x".repeat(91)).len(), 100);
    }
}
