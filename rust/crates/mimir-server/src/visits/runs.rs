// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Training runs put in the queue as rows of `training_jobs`, for
//! whichever server trains: the parts of internal/store's `CreateJob` and
//! internal/training's `SettingsFor` that a run on a table's rows needs.

use std::rc::Rc;

use chrono::Utc;
use kakarot::{Error, Result};
use mimir_store as tables;
use serde_json::{json, Value};
use stormbreaker::aio::AsyncCrud;
use stormbreaker::driver::postgres::AsyncPgDb;
use stormbreaker::prelude::*;
use tables::TrainingJob as Job;

use super::partners::{Later, NewRun, Runs};
use super::store::{db_err, now, JOB_QUEUED, JOB_RUNNING};
use crate::accounts::store::new_id;
use crate::auth::{internal, rate_limited, Principal};
use crate::webhooks::store::DEFAULT_TEAM;

/// Go's `KeyLimits`.
const KEY_LIMITS: &str = "limits";
/// Go's `TableDefaults`, and the largest batch `SettingsFor` picks.
const BATCH: i64 = 32;
const MAX_BATCH: i64 = 512;
const LEARNING_RATE: f64 = 5e-3;

/// Puts runs in the queue and wakes whoever trains them.
pub struct Queue {
    kick: Rc<dyn Fn()>,
}

impl Queue {
    pub fn new(kick: impl Fn() + 'static) -> Queue {
        Queue {
            kick: Rc::new(kick),
        }
    }
}

/// How many rows a step learns from: larger for a large table, which then
/// still takes at least a thousand steps.
fn batch_for(rows: i64) -> i64 {
    let mut batch = BATCH;
    while batch < MAX_BATCH && batch * 2 * 1000 <= rows {
        batch *= 2;
    }
    batch
}

/// The most runs one person may have at once; 0 is no limit.
async fn limit(db: &AsyncPgDb) -> Result<i64> {
    let raw = crate::settings::store::get(db, None, KEY_LIMITS).await?;
    if raw.is_empty() {
        return Ok(0);
    }
    let v: Value = serde_json::from_str(&raw).map_err(|e| internal("limits", e))?;
    Ok(v["training_at_once"].as_i64().unwrap_or(0))
}

/// How many of a person's runs wait or learn, those started with their
/// keys too. Go's `ActiveJobs`.
async fn active(db: &AsyncPgDb, email: &str) -> Result<i64> {
    let mut via_key = String::from("_%");
    for c in format!(" ({email})").chars() {
        if matches!(c, '\\' | '%' | '_') {
            via_key.push('\\');
        }
        via_key.push(c);
    }
    Job::query()
        .filter(Job::STATUS.is_in([JOB_QUEUED, JOB_RUNNING]))
        .filter(
            Job::CREATED_BY
                .eq(email.to_owned())
                .or(Job::CREATED_BY.like(via_key)),
        )
        .count_async(db)
        .await
        .map_err(db_err("active jobs"))
}

fn row(run: NewRun) -> Job {
    let team = if run.team.is_empty() {
        DEFAULT_TEAM.to_owned()
    } else {
        run.team
    };
    Job {
        id: new_id(),
        name: run.name,
        description: run.description,
        architecture: run.architecture,
        dataset_id: run.dataset_id,
        epochs: 1, // boosted trees learn in one go
        batch_size: batch_for(run.rows),
        learning_rate: LEARNING_RATE,
        hold_out: run.hold_out,
        status: JOB_QUEUED,
        error: String::new(),
        epoch: 0,
        step: 0,
        steps_per_epoch: 0,
        history: json!([]),
        model_id: String::new(),
        worker: String::new(),
        created_by: run.created_by,
        create_time: now(),
        start_time: None,
        end_time: None,
        repeat_seconds: 0,
        next_run: None,
        parent_id: String::new(),
        base_model_id: String::new(),
        note: String::new(),
        team_id: Some(team),
        run_on: String::new(),
        layers: String::new(),
        min_new_rows: 0,
        trained_rows: run.rows,
        check_time: None,
        check_note: String::new(),
        report: json!({}),
        start_from: String::new(),
        balance: false,
        rules: String::new(),
        groups: 0,
        study_of: String::new(),
        also: String::new(),
        days_off: json!([]),
        workers: 0,
        fresh: false,
        forecast_id: run.forecast_id,
        learn_all: false,
    }
}

impl Runs for Queue {
    fn room<'a>(&'a self, db: &'a AsyncPgDb, p: &'a Principal) -> Later<'a, Result<()>> {
        Box::pin(async move {
            let most = limit(db).await?;
            if most == 0 {
                return Ok(());
            }
            let n = active(db, &p.user.email).await?;
            if n >= most {
                return Err(Error::new(
                    rate_limited(),
                    format!("You already have {n} training run(s) waiting or learning, the most allowed at once. Wait for one to finish or stop one."),
                ));
            }
            Ok(())
        })
    }

    fn add<'a>(&'a self, db: &'a AsyncPgDb, run: NewRun) -> Later<'a, Result<String>> {
        Box::pin(async move {
            let mut job = row(run);
            job.insert_async(db).await.map_err(db_err("insert job"))?;
            Ok(job.id)
        })
    }

    fn kick(&self) {
        (self.kick)();
    }
}

/// The day a teaching's datasets are named after, such as "2 Jan 2026".
pub fn today_in_words() -> String {
    Utc::now().format("%-d %b %Y").to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn big_tables_take_big_batches() {
        for (rows, batch) in [
            (0, 32),
            (63_999, 32),
            (64_000, 64),
            (500_000, 256),
            (9_000_000, 512),
        ] {
            assert_eq!(batch_for(rows), batch, "{rows}");
        }
    }
}
