// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The queue's jobs, kept in the database, and the folders their
//! checkpoints are in. What the queue asks for once and needs waits for a
//! database that is away ([`Side::insist`]); what it asks for again by
//! itself doesn't.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use mimir_training::jobs::{Job, JobStatus};
use mimir_training::{Epoch, Error, Jobs, Report, Result};

use super::rows;
use super::side::{Side, SOON};
use crate::log;
use crate::models::store::job_dir;

pub struct StoredJobs {
    pub side: Arc<Side>,
    /// The data folder.
    pub data: String,
}

impl Jobs for StoredJobs {
    fn reset_running(&self, but: &[String]) -> Result<()> {
        let but = but.to_vec();
        self.side.ask(SOON, async move |desk| {
            rows::reset_running(&desk.db().await?, but).await
        })
    }

    fn claim(&self, but: &[String]) -> Result<Option<Job>> {
        let but = but.to_vec();
        self.side.ask(SOON, async move |desk| {
            rows::claim(&desk.db().await?, but).await
        })
    }

    fn claim_due(&self, now: SystemTime, lease: Duration, most: usize) -> Result<Vec<Job>> {
        self.side.ask(SOON, async move |desk| {
            rows::claim_due(&desk.db().await?, now, lease, most).await
        })
    }

    fn job(&self, id: &str) -> Result<Job> {
        self.side.insist(|| {
            let id = id.to_owned();
            self.side.ask(SOON, async move |desk| {
                rows::job(&desk.db().await?, &id).await.map(rows::job_of)
            })
        })
    }

    fn set_status(&self, id: &str, status: JobStatus, error: &str, model_id: &str) -> Result<()> {
        self.side.insist(|| {
            let (id, error, model) = (id.to_owned(), error.to_owned(), model_id.to_owned());
            self.side.ask(SOON, async move |desk| {
                rows::set_status(&desk.db().await?, &id, status, error, model).await
            })
        })
    }

    fn move_on(&self, id: &str, from: JobStatus, to: JobStatus) -> Result<bool> {
        self.side.insist(|| {
            let id = id.to_owned();
            self.side.ask(SOON, async move |desk| {
                rows::move_on(&desk.db().await?, &id, &[from], to).await
            })
        })
    }

    fn set_worker(&self, id: &str, worker: &str) -> Result<()> {
        self.side.insist(|| {
            let (id, worker) = (id.to_owned(), worker.to_owned());
            self.side.ask(SOON, async move |desk| {
                rows::set_worker(&desk.db().await?, &id, worker).await
            })
        })
    }

    fn set_note(&self, id: &str, note: &str) -> Result<()> {
        self.side.insist(|| {
            let (id, note) = (id.to_owned(), note.to_owned());
            self.side.ask(SOON, async move |desk| {
                rows::set_note(&desk.db().await?, &id, note).await
            })
        })
    }

    fn set_report(&self, id: &str, report: &Report) -> Result<()> {
        let right = report.right;
        self.side.insist(|| {
            let (id, report) = (id.to_owned(), rows::doc(report));
            self.side.ask(SOON, async move |desk| {
                rows::set_report(&desk.db().await?, &id, report, right).await
            })
        })
    }

    fn report(&self, id: &str) -> Result<Report> {
        self.side.insist(|| {
            let id = id.to_owned();
            self.side.ask(SOON, async move |desk| {
                let row = rows::job(&desk.db().await?, &id).await?;
                Ok(rows::read(row.report))
            })
        })
    }

    fn progress(&self, id: &str, epoch: usize, step: usize, steps: usize, history: &[Epoch]) {
        let (job, history) = (id.to_owned(), rows::doc(&history));
        // Once: the next step says more.
        let kept = self.side.ask(SOON, async move |desk| {
            let at = (epoch, step, steps);
            rows::progress(&desk.db().await?, &job, at, history).await
        });
        if let Err(e) = kept {
            let e = e.to_string();
            log::warn(
                "training: couldn't record progress",
                &[("job_id", id.into()), ("err", e.as_str().into())],
            );
        }
    }

    fn set_check(&self, id: &str, note: &str, next: SystemTime) -> Result<()> {
        self.side.insist(|| {
            let (id, note) = (id.to_owned(), note.to_owned());
            self.side.ask(SOON, async move |desk| {
                rows::set_check(&desk.db().await?, &id, note, next).await
            })
        })
    }

    fn hand_over(&self, from: &Job, next: Job) -> Result<Job> {
        // With one id for every try, it is only queued once.
        let next = rows::row_of(next, "");
        self.side.insist(|| {
            let (from, next) = (from.id.clone(), next.clone());
            self.side.ask(SOON, async move |desk| {
                let row = rows::hand_over(&desk.db().await?, &from, next).await?;
                row.map(rows::job_of).ok_or(Error::NotFound)
            })
        })
    }

    fn folder(&self, id: &str) -> Option<PathBuf> {
        let dir = job_dir(&self.data, id);
        match std::fs::create_dir_all(&dir) {
            Ok(()) => Some(dir),
            Err(e) => {
                let e = e.to_string();
                log::warn(
                    "training: no folder for checkpoints",
                    &[("job_id", id.into()), ("err", e.as_str().into())],
                );
                None
            }
        }
    }

    fn remove_folder(&self, id: &str) {
        // One left behind is only space; there may have been none.
        let _ = std::fs::remove_dir_all(job_dir(&self.data, id));
    }
}
