// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Which datasets may hold rows of one another.
//!
//! A model that is given other examples while something else still learns from
//! those it has gets a dataset of its own, and so does one that reads another
//! query from then on. Nothing in such a dataset says where its rows are from,
//! but the model's runs do: it learned from the one, then from the other. A
//! dataset kept as a version of another names that one.

use std::collections::HashSet;

use kakarot::Result;
use mimir_store::{Dataset, TrainingJob as Run};
use mimir_training::jobs::JobStatus;
use serde_json::Value;
use stormbreaker::driver::postgres::AsyncPgDb;
use stormbreaker::prelude::*;

use crate::auth::internal;

/// The most datasets and models that are followed, and how many runs are read
/// at a time.
const MOST: usize = 1000;

/// How often it goes on from what it found. Copies of copies take one step
/// each, and mostly fewer: a model's runs name all it ever learned from.
const STEPS: usize = 20;

/// What is known to belong together.
struct Known {
    datasets: HashSet<String>,
    models: HashSet<String>,
}

/// `dataset`, and the others of its team that may hold rows of it.
///
/// Each step asks the database three things and ends the search when it finds
/// nothing new, so [`STEPS`] and [`MOST`] bound it.
pub async fn of(db: &AsyncPgDb, team: &str, dataset: &str) -> Result<HashSet<String>> {
    let mut known = Known {
        datasets: HashSet::from([dataset.to_owned()]),
        models: HashSet::new(),
    };
    for _ in 0..STEPS {
        let before = known.size();
        let went = known.follow(db, team).await;
        went.map_err(|e| internal("datasets with the same rows", e))?;
        if known.size() == before || known.size() > MOST {
            break;
        }
    }
    Ok(known.datasets)
}

impl Known {
    fn size(&self) -> usize {
        self.datasets.len() + self.models.len()
    }

    /// Adds the models that learned from the datasets, what else these learned
    /// from, and the versions kept of the datasets.
    async fn follow(&mut self, db: &AsyncPgDb, team: &str) -> stormbreaker::Result<()> {
        const AT_ONCE: u64 = MOST as u64;
        let team = Some(team.to_owned());
        let sets: Vec<String> = self.datasets.iter().cloned().collect();
        // A run names the model it made, and the one it went on from. One that
        // made none yet says nothing.
        let mut known: Vec<String> = self.models.iter().cloned().collect();
        known.push(String::new());
        let new = Run::MODEL_ID.not_in(known.clone());
        let taught = Run::query()
            .filter(Run::TEAM_ID.eq(team.clone()))
            .filter(Run::DATASET_ID.is_in(sets.clone()))
            .filter(new.or(Run::BASE_MODEL_ID.not_in(known)))
            .limit(AT_ONCE)
            .project_async(db, (Run::MODEL_ID, Run::BASE_MODEL_ID))
            .await?;
        let named = taught.into_iter().flat_map(|(made, base)| [made, base]);
        self.models.extend(named.filter(|m| !m.is_empty()));

        let models: Vec<String> = self.models.iter().cloned().collect();
        let theirs = Run::MODEL_ID.is_in(models.clone());
        let learned = Run::query()
            .filter(Run::TEAM_ID.eq(team.clone()))
            .filter(theirs.or(Run::BASE_MODEL_ID.is_in(models)))
            .filter(Run::DATASET_ID.not_in(sets.clone()))
            .limit(AT_ONCE)
            .pluck_async(db, Run::DATASET_ID)
            .await?;

        let (one, other) = (Dataset::ID, Dataset::VERSION_OF);
        let versions = Dataset::query()
            .filter(Dataset::TEAM_ID.eq(team))
            .filter(other.ne(String::new()))
            .filter(one.is_in(sets.clone()).or(other.is_in(sets.clone())))
            .filter(one.not_in(sets.clone()).or(other.not_in(sets)))
            .limit(AT_ONCE)
            .project_async(db, (one, other))
            .await?;
        self.datasets.extend(learned);
        let versions = versions.into_iter().flat_map(|(one, other)| [one, other]);
        self.datasets.extend(versions);
        Ok(())
    }
}

/// The benchmarks that the newest finished run on some datasets left out, by
/// id. They stay known this way when the table they were made from was deleted
/// with its runs.
pub async fn left_out(db: &AsyncPgDb, datasets: &HashSet<String>) -> Result<Vec<String>> {
    let newest = Run::query()
        .filter(Run::DATASET_ID.is_in(datasets.iter().cloned()))
        .filter(Run::STATUS.eq(JobStatus::Succeeded as i32))
        .order_by(Run::CREATE_TIME.desc())
        .order_by(Run::ID.desc())
        .limit(1)
        .pluck_async(db, Run::REPORT)
        .await
        .map_err(|e| internal("what a run left out", e))?;
    Ok(newest.first().map(named).unwrap_or_default())
}

/// The benchmarks whose rows a run left out, as its report names them.
pub fn named(report: &Value) -> Vec<String> {
    let ids = report["benchmarks"].as_array().map(Vec::as_slice);
    let ids = ids.unwrap_or_default().iter();
    ids.filter_map(|id| id.as_str().map(str::to_owned))
        .collect()
}
