// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The training runs of forecasts' last teachings, as the forecasts show
//! them: how each goes, and how well its model did.
//!
//! The page of the forecasts asks every few seconds while one is taught, and
//! a run's report can take hundreds of kilobytes. So the runs of all the
//! forecasts asked for are read together, without their reports, and the
//! report of a run that is over once.

use std::collections::{BTreeSet, HashMap};

use chrono::{DateTime, Utc};
use kakarot::Result;
use mimir_store::VisitForecast as Forecast;
use serde_json::Value;
use stormbreaker::driver::postgres::AsyncPgDb;

use super::service::{jf, Visits};
use super::store;
use crate::files;
use crate::models::ended::Run;

/// A training run as a forecast reads it. The parts used.
#[derive(Clone, Debug, Default)]
pub(super) struct Job {
    pub id: String,
    pub status: i32,
    pub model_id: String,
    pub ended: Option<DateTime<Utc>>,
    pub report: Option<Report>,
}

/// The scores a forecast shows.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Report {
    pub accuracy: f64,
    pub baseline: f64,
    pub mae: f64,
    pub base_mae: f64,
}

impl Report {
    /// What a run's report says; None for one without a kind.
    fn of(r: &Value) -> Option<Report> {
        r["kind"].as_str().filter(|kind| !kind.is_empty())?;
        Some(Report {
            accuracy: jf(r, "accuracy"),
            baseline: jf(r, "baseline"),
            mae: jf(r, "mae"),
            base_mae: jf(r, "base_mae"),
        })
    }
}

/// The runs of some forecasts' last teachings, by their ids.
#[derive(Debug, Default)]
pub(super) struct Runs(HashMap<String, Job>);

impl Runs {
    /// The run that taught a forecast's chance model last, and the one that
    /// taught its amount model. One that was deleted, or never was, is the
    /// zero run.
    pub fn of(&self, fc: &Forecast) -> (Job, Job) {
        let get = |id: &str| self.0.get(id).cloned().unwrap_or_default();
        (get(&fc.chance_job_id), get(&fc.amount_job_id))
    }
}

impl Visits {
    /// The runs of the last teachings of these forecasts.
    pub(super) async fn runs_of(&self, db: &AsyncPgDb, forecasts: &[Forecast]) -> Result<Runs> {
        let ids: BTreeSet<&String> = forecasts
            .iter()
            .flat_map(|fc| [&fc.chance_job_id, &fc.amount_job_id])
            .filter(|id| !id.is_empty())
            .collect();
        let ids: Vec<String> = ids.into_iter().cloned().collect();
        let found = store::runs(db, &ids).await?;
        let ends: Vec<Run<'_>> = found.iter().map(|r| (r.0.as_str(), r.3)).collect();
        let told = async |ids: Vec<String>| {
            let read = store::reports(db, ids).await?;
            let each = |(id, report)| (id, Report::of(&report));
            Ok(files::aside(move || read.into_iter().map(each).collect()).await)
        };
        let mut reports = self.scores.of(&ends, told).await?;
        let mut all = HashMap::with_capacity(found.len());
        for (id, status, model_id, ended) in found {
            let job = Job {
                id: id.clone(),
                status,
                model_id,
                ended,
                report: reports.remove(&id).flatten(),
            };
            all.insert(id, job);
        }
        Ok(Runs(all))
    }

    /// The runs of one forecast's last teaching; the zero runs when they
    /// can't be read.
    pub(super) async fn runs_of_one(&self, db: &AsyncPgDb, fc: &Forecast) -> Runs {
        let one = std::slice::from_ref(fc);
        self.runs_of(db, one).await.unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_report_without_a_kind_says_nothing() {
        for r in [json!({}), json!({"kind": ""}), json!([]), Value::Null] {
            assert_eq!(Report::of(&r), None);
        }
        let want = Report {
            accuracy: 0.8,
            baseline: 0.6,
            ..Report::default()
        };
        let r = json!({"kind": "binary", "accuracy": 0.8, "baseline": 0.6, "mae": "?"});
        assert_eq!(Report::of(&r), Some(want));
    }
}
