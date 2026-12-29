// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What happens once a run is over: the audit log, the webhooks, the new
//! model where it answers, its scores on the benchmarks, and the alerts.
//! Go's `TrainingDone`.

use mimir_store as tables;
use mimir_training::jobs::JobStatus;
use mimir_training::{Error, Result};

use super::datasets::from_api;
use super::rows::{self, status_of};
use super::side::Desk;
use crate::benchmarks::scoring::Scoring;
use crate::datasets::store as datasets;
use crate::log;
use crate::models::event::{emit_in, model_event_by, Json};
use crate::models::proto::accuracy;
use crate::models::store;

/// Who does what the queue did, in the audit log.
const SERVER: &str = "server";

/// Go's `JobStatus.String`.
pub fn status_name(s: JobStatus) -> &'static str {
    match s {
        JobStatus::Queued => "queued",
        JobStatus::Running => "running",
        JobStatus::Succeeded => "succeeded",
        JobStatus::Failed => "failed",
        JobStatus::Cancelled => "cancelled",
    }
}

/// What a webhook hears of a run. Go's `jobEvent`.
pub fn job_event(j: &tables::TrainingJob, dataset: &str) -> Vec<(&'static str, Json)> {
    vec![
        ("id", Json::str(&j.id)),
        ("name", Json::str(&j.name)),
        ("architecture", Json::str(&j.architecture)),
        ("dataset", Json::str(dataset)),
        ("status", Json::str(status_name(status_of(j.status)))),
        ("epoch", Json::Int(j.epoch)),
        ("epochs", Json::Int(j.epochs)),
        ("accuracy", Json::Float(accuracy(j))),
        ("model_id", Json::str(&j.model_id)),
        ("error", Json::str(&j.error)),
    ]
}

/// Tells everyone who wants to know that the run with this id is over.
pub async fn tell(desk: &Desk, id: &str) -> Result<()> {
    let db = desk.db().await?;
    let j = rows::job(&db, id).await?;
    let team = j.team_id.as_deref().unwrap_or_default();
    let of = datasets::get(&db, &j.dataset_id).await.map_err(from_api)?;
    let dataset = of.map(|d| d.name).unwrap_or_default();
    let record = &desk.core.record;
    match status_of(j.status) {
        JobStatus::Succeeded => {
            let right = format!("{:.1}%", accuracy(&j) * 100.0);
            let detail = format!("{right} right");
            record
                .audit_in(team, SERVER, "training.succeeded", &j.name, &detail)
                .await;
            emit_in(&db, team, "training.finished", job_event(&j, &dataset)).await;
            let made = store::model(&db, &j.model_id).await.map_err(from_api)?;
            if let Some(m) = &made {
                let event = model_event_by(m, String::new());
                emit_in(&db, team, "model.created", event).await;
                // So the first question is answered as quickly as the rest.
                desk.workers.warm_model(&m.id);
                if let Err(e) = Scoring::of(&desk.core).after(&db, &j, m).await {
                    let of = [
                        ("model_id", m.id.as_str().into()),
                        ("error", e.message.as_str().into()),
                    ];
                    log::warn("benchmark: couldn't score a new model", &of);
                }
            }
            let body = format!(
                "{} learned from {dataset} and gets {right} of held-out examples right. It's ready to try.",
                j.name
            );
            let subject = format!("Training finished: {}", j.name);
            desk.notifier.notify(&subject, &body).await;
        }
        JobStatus::Failed => {
            record
                .audit_in(team, SERVER, "training.failed", &j.name, &j.error)
                .await;
            emit_in(&db, team, "training.failed", job_event(&j, &dataset)).await;
            let subject = format!("Training failed: {}", j.name);
            desk.notifier.notify(&subject, &j.error).await;
        }
        JobStatus::Queued | JobStatus::Running | JobStatus::Cancelled => {}
    }
    Ok::<(), Error>(())
}
