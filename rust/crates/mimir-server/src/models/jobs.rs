// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! `TrainingService`: listing and reading runs, comparing them, their studies,
//! how often they learn again, and deleting them. Starting, stopping,
//! resuming, studying, estimating and trying runs need the queue and the
//! workers: [`crate::training::calls`] has those.

use std::rc::Rc;

use kakarot::grpcx::{self, Named};
use kakarot::{Code, Ctx, Error, Result};
use mimir_api::mimir::v1 as pb;
use mimir_store as tables;
use stormbreaker::driver::postgres::AsyncPgDb;

use super::ended::Run;
use super::gofmt::duration_secs;
use super::proto::{self, job_proto, report_proto, tell_report};
use super::service::{caller, endpoint, invalid, precondition, Models};
use super::store::{self, JOB_RUNNING, JOB_SUCCEEDED};
use crate::accounts::service::valid_id;
use crate::auth::{internal, Guard, Principal};
use crate::datasets::archs::TABLE;
use crate::datasets::store::names as dataset_names;
use crate::files;

kakarot::grpc_service!(pub TrainingService = "mimir.v1.TrainingService");

const MAX_COMPARE: usize = 6;

const MAX_MIN_NEW_ROWS: i64 = 1_000_000_000;

const STUDY_MIN_ROWS: i64 = 25;

pub(crate) fn no_run() -> Error {
    Error::new(Code::NOT_FOUND, "No such training run.")
}

impl Models {
    /// `TrainingService`, behind `guard`.
    pub fn training_service(&self, guard: &Guard) -> grpcx::Service<TrainingService> {
        let s = Rc::new(self.clone());
        let svc = grpcx::Service::<TrainingService>::new(&[]);
        svc.intercept(guard.interceptor());
        svc.unary("ListJobs", endpoint(&s, Models::list_jobs));
        svc.unary("GetJob", endpoint(&s, Models::get_job));
        svc.unary("DeleteJob", endpoint(&s, Models::delete_job));
        svc.unary("SetRepeat", endpoint(&s, Models::set_repeat));
        svc.unary("CompareJobs", endpoint(&s, Models::compare_jobs));
        svc.unary("GetStudy", endpoint(&s, Models::get_study));
        svc
    }

    /// One of the caller's team's runs.
    pub(crate) async fn job(
        &self,
        db: &AsyncPgDb,
        p: &Principal,
        id: &str,
    ) -> Result<tables::TrainingJob> {
        if !valid_id(id) {
            return Err(no_run());
        }
        match store::job(db, id).await? {
            Some(j) if j.team_id.as_deref().unwrap_or("") == p.team() => Ok(j),
            _ => Err(no_run()),
        }
    }

    pub(crate) async fn with_dataset(
        &self,
        db: &AsyncPgDb,
        j: &tables::TrainingJob,
    ) -> Result<pb::Job> {
        let name = crate::datasets::store::name(db, &j.dataset_id).await;
        Ok(job_proto(j, &name.ok().flatten().unwrap_or_default()))
    }

    /// The team's runs, newest first, without studies.
    async fn list_jobs(&self, ctx: Ctx, req: pb::ListJobsRequest) -> Result<pb::ListJobsResponse> {
        let p = caller(&ctx)?;
        let db = self.db().await?;
        let js = if req.brief {
            store::jobs_in_brief(&db, p.team()).await?
        } else {
            store::jobs(&db, p.team()).await?
        };
        let names = dataset_names(&db, p.team()).await?;
        let mut jobs: Vec<pb::Job> = js
            .iter()
            .map(|j| job_proto(j, names.get(&j.dataset_id).map_or("", String::as_str)))
            .collect();
        if req.brief {
            // Those whose passes say how well they did.
            let by_passes = || js.iter().filter(|j| j.accuracy.is_none());
            let runs: Vec<Run<'_>> = by_passes().map(|j| (j.id.as_str(), j.end_time)).collect();
            let passes = self.passes(&db, &runs).await?;
            for (j, row) in jobs.iter_mut().zip(&js) {
                if row.accuracy.is_none() {
                    j.accuracy = passes.get(&j.id).map_or(0.0, |p| p.accuracy);
                }
            }
        }
        // The histories of a thousand runs are a million small pieces.
        files::let_go(js);
        Ok(pb::ListJobsResponse { jobs })
    }

    /// One run with its report, and the file a pass learned from.
    async fn get_job(&self, ctx: Ctx, req: pb::GetJobRequest) -> Result<pb::GetJobResponse> {
        let p = caller(&ctx)?;
        let db = self.db().await?;
        let j = self.job(&db, p, &req.id).await?;
        let mut jp = self.with_dataset(&db, &j).await?;
        tell_report(&mut jp, &j.report);
        if let Ok(Some(f)) = store::example_file_of(&db, &j.base_model_id, &j.id).await {
            jp.file = Some(proto::file_proto(&f, None, ""));
        }
        Ok(pb::GetJobResponse { job: Some(jp) })
    }

    /// A run that isn't running, and its studies.
    async fn delete_job(
        &self,
        ctx: Ctx,
        req: pb::DeleteJobRequest,
    ) -> Result<pb::DeleteJobResponse> {
        let p = caller(&ctx)?;
        let db = self.db().await?;
        let j = self.job(&db, p, &req.id).await?;
        if j.status == JOB_RUNNING {
            return Err(precondition("Stop the run before deleting it."));
        }
        let (data, id) = (self.data.clone(), j.id.clone());
        let deleted = files::to_its_end(0, async move { store::delete_job(&db, &data, &id).await });
        if !deleted.await? {
            // It started running, or went, since it was read: Go reports
            // its store's ErrNotFound as a failure of its own.
            return Err(internal("delete job", "not found"));
        }
        self.record.audit(p, "training.delete", &j.name, "").await;
        Ok(pb::DeleteJobResponse::default())
    }

    /// A run that reads a database learns again on a schedule, once enough new
    /// rows are in.
    async fn set_repeat(
        &self,
        ctx: Ctx,
        req: pb::SetRepeatRequest,
    ) -> Result<pb::SetRepeatResponse> {
        let p = caller(&ctx)?;
        let db = self.db().await?;
        let j = self.job(&db, p, &req.id).await?;
        let (seconds, mut min_rows) = (req.repeat_seconds, req.min_new_rows);
        check_repeat(seconds, min_rows)?;
        if seconds > 0 {
            if let Ok(Some(d)) = crate::datasets::store::get(&db, &j.dataset_id).await {
                if d.driver.is_empty() {
                    return Err(upload_schedule());
                }
            }
        }
        if seconds == 0 {
            min_rows = 0;
        }
        if min_rows > 0 && j.trained_rows == 0 {
            // A run from before rows were counted: count from what its
            // examples hold now, rather than starting a pass at once.
            if let Ok(Some(d)) = crate::datasets::store::get(&db, &j.dataset_id).await {
                store::set_trained_rows(&db, &j.id, d.rows).await?;
            }
        }
        store::set_repeat(&db, &j.id, seconds, min_rows).await?;
        let mut detail = "stopped".to_owned();
        if seconds > 0 {
            detail = format!("every {}", duration_secs(seconds));
            if min_rows > 0 {
                detail.push_str(&format!(" once {min_rows} new rows are in"));
            }
        }
        self.record
            .audit(p, "training.repeat", &j.name, &detail)
            .await;
        let Some(j) = store::job(&db, &j.id).await? else {
            return Err(internal("get job", "gone"));
        };
        let names = dataset_names(&db, p.team()).await.unwrap_or_default();
        Ok(pb::SetRepeatResponse {
            job: Some(job_proto(
                &j,
                names.get(&j.dataset_id).map_or("", String::as_str),
            )),
        })
    }

    /// Two to six runs side by side, what differs in how they were set up, and
    /// the best that finished.
    async fn compare_jobs(
        &self,
        ctx: Ctx,
        req: pb::CompareJobsRequest,
    ) -> Result<pb::CompareJobsResponse> {
        let p = caller(&ctx)?;
        let mut ids: Vec<&str> = Vec::new();
        for id in &req.ids {
            if !ids.contains(&id.as_str()) {
                ids.push(id);
            }
        }
        if ids.len() < 2 {
            return Err(invalid("Pick at least two runs to compare."));
        }
        if ids.len() > MAX_COMPARE {
            return Err(invalid("Compare at most 6 runs at a time."));
        }
        let db = self.db().await?;
        let mut js = Vec::with_capacity(ids.len());
        for id in ids {
            js.push(self.job(&db, p, id).await?);
        }
        let names = dataset_names(&db, p.team()).await?;
        Ok(pb::CompareJobsResponse {
            differs: differs(&js),
            best_id: best(&js),
            jobs: js
                .iter()
                .map(|j| {
                    let mut jp = job_proto(j, names.get(&j.dataset_id).map_or("", String::as_str));
                    tell_report(&mut jp, &j.report);
                    jp
                })
                .collect(),
        })
    }

    /// Whether a run can be studied, and its latest study.
    async fn get_study(&self, ctx: Ctx, req: pb::GetStudyRequest) -> Result<pb::GetStudyResponse> {
        let p = caller(&ctx)?;
        let db = self.db().await?;
        let j = self.job(&db, p, &req.job_id).await?;
        let reg = store::registry(&db).await?;
        let (name, why) = self.studyable(&db, &j, &reg).await?;
        let mut out = pb::GetStudyResponse {
            can_study: why.is_empty(),
            why_not: why.to_owned(),
            ..pb::GetStudyResponse::default()
        };
        if let Some(a) = reg.lookup(&j.architecture) {
            out.fits = a.study_fits;
        }
        if let Some(st) = store::latest_study(&db, &j.id).await? {
            let mut sp = job_proto(&st, &name);
            sp.report = report_proto(&st.report);
            out.study = Some(sp);
        }
        Ok(out)
    }

    /// The name of the dataset the run learned from, and why it can't be
    /// studied ("" when it can).
    pub(crate) async fn studyable(
        &self,
        db: &AsyncPgDb,
        j: &tables::TrainingJob,
        reg: &super::archs::Registry,
    ) -> Result<(String, &'static str)> {
        if !j.study_of.is_empty() {
            return Ok((String::new(), "This is already a study of a run."));
        }
        if j.status != JOB_SUCCEEDED {
            return Ok((String::new(), "Only a run that finished can be studied."));
        }
        let Some(a) = reg.lookup(&j.architecture) else {
            return Ok((
                String::new(),
                "This model type isn't on the server any more.",
            ));
        };
        let Ok(Some(d)) = crate::datasets::store::get(db, &j.dataset_id).await else {
            return Ok((
                String::new(),
                "The examples this run learned from are gone.",
            ));
        };
        if !a.studyable.contains(&d.kind) {
            return Ok((
                d.name,
                "This kind of model can't be taught on part of its examples.",
            ));
        }
        if d.kind == TABLE && d.rows > 0 && d.rows < STUDY_MIN_ROWS {
            return Ok((d.name, "Finding out needs at least 25 examples."));
        }
        Ok((d.name, ""))
    }
}

/// The paths of the methods served, for the front.
pub fn paths(svc: &grpcx::Service<TrainingService>) -> Vec<String> {
    svc.methods()
        .into_iter()
        .map(|m| format!("/{}/{m}", TrainingService::NAME))
        .collect()
}

/// Refuses a keep-learning schedule on uploaded examples, which change only
/// when someone gives a newer file.
pub(crate) fn upload_schedule() -> Error {
    invalid("A file you upload only changes when you upload a newer one, so it can't keep learning on a schedule. Upload newer files from the model's page instead.")
}

/// Off, or between an hour (a quarter of an hour when it waits for new rows)
/// and 90 days.
pub(crate) fn check_repeat(seconds: i64, min_new_rows: i64) -> Result<()> {
    if !(0..=MAX_MIN_NEW_ROWS).contains(&min_new_rows) {
        return Err(invalid(&format!(
            "New rows to wait for must be between 0 and {MAX_MIN_NEW_ROWS}."
        )));
    }
    let (least, word) = if min_new_rows > 0 {
        (900, "every 15 minutes")
    } else {
        (3600, "every hour")
    };
    if seconds != 0 && (seconds < least || seconds > 90 * 24 * 3600) {
        return Err(invalid(&format!(
            "Keep learning {word} at most often, and at least every 90 days."
        )));
    }
    Ok(())
}

/// One setting of a run.
#[derive(PartialEq)]
enum Setting<'a> {
    Text(&'a str),
    Int(i64),
    Float(f64),
    Bool(bool),
}

/// The settings that are not the same in every run.
fn differs(js: &[tables::TrainingJob]) -> Vec<String> {
    type Of = fn(&tables::TrainingJob) -> Setting<'_>;
    let fields: [(&str, Of); 15] = [
        ("architecture", |j| Setting::Text(&j.architecture)),
        ("dataset", |j| Setting::Text(&j.dataset_id)),
        ("epochs", |j| Setting::Int(j.epochs)),
        ("batch_size", |j| Setting::Int(j.batch_size)),
        ("learning_rate", |j| Setting::Float(j.learning_rate)),
        ("hold_out", |j| Setting::Float(j.hold_out)),
        ("layers", |j| Setting::Text(&j.layers)),
        ("balance", |j| Setting::Bool(j.balance)),
        ("keep_together", |j| Setting::Text(&j.keep_together)),
        ("rules", |j| Setting::Text(&j.rules)),
        ("also", |j| Setting::Text(&j.also)),
        ("groups", |j| Setting::Int(j.groups)),
        ("workers", |j| Setting::Int(j.workers)),
        ("look_closely", |j| Setting::Int(j.look_closely)),
        ("worker", |j| Setting::Text(&j.worker)),
    ];
    let Some((first, rest)) = js.split_first() else {
        return Vec::new();
    };
    fields
        .iter()
        .filter(|(_, of)| rest.iter().any(|j| of(j) != of(first)))
        .map(|(name, _)| (*name).to_owned())
        .collect()
}

/// The finished run with the highest accuracy, the first of equals.
fn best(js: &[tables::TrainingJob]) -> String {
    let (mut id, mut top) = (String::new(), -1.0);
    for j in js {
        let a = proto::accuracy(j);
        if j.status == JOB_SUCCEEDED && a > top {
            id = j.id.clone();
            top = a;
        }
    }
    id
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;
    use serde_json::json;

    fn run(id: &str, status: i32, accuracy: f64) -> tables::TrainingJob {
        tables::TrainingJob {
            id: id.into(),
            name: "r".into(),
            description: String::new(),
            architecture: "table-forest".into(),
            dataset_id: "d".into(),
            epochs: 1,
            batch_size: 32,
            learning_rate: 0.005,
            hold_out: 0.2,
            status,
            error: String::new(),
            epoch: 0,
            step: 0,
            steps_per_epoch: 0,
            history: json!([{"epoch":1,"loss":0.5,"accuracy":accuracy,"val_loss":0.6,"millis":10}]),
            model_id: String::new(),
            worker: String::new(),
            created_by: String::new(),
            create_time: chrono::Utc::now(),
            start_time: None,
            end_time: None,
            repeat_seconds: 0,
            next_run: None,
            parent_id: String::new(),
            base_model_id: String::new(),
            note: String::new(),
            team_id: None,
            run_on: String::new(),
            layers: String::new(),
            min_new_rows: 0,
            trained_rows: 0,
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
            forecast_id: String::new(),
            learn_all: false,
            look_closely: 0,
            keep_together: String::new(),
            accuracy: None,
        }
    }

    #[test]
    fn runs_compare() {
        let a = run("a", JOB_SUCCEEDED, 0.8);
        let mut b = run("b", JOB_SUCCEEDED, 0.9);
        b.epochs = 5;
        b.layers = "dense:8".into();
        let c = run("c", 4, 0.95);
        assert_eq!(
            differs(&[a.clone(), b.clone(), c.clone()]),
            ["epochs", "layers"]
        );
        assert!(differs(&[a.clone(), a.clone()]).is_empty());
        assert_eq!(best(&[a.clone(), b.clone(), c.clone()]), "b");
        assert_eq!(best(&[c]), "");
        let mut d = run("d", JOB_SUCCEEDED, 0.0);
        d.history = json!([]);
        assert_eq!(best(&[d]), "d");
        // The model it made did better than its last pass.
        let mut e = run("e", JOB_SUCCEEDED, 0.7);
        e.accuracy = Some(0.95);
        assert_eq!(best(&[a, b, e]), "e");
    }

    #[test]
    fn schedules_are_bounded() {
        assert!(check_repeat(0, 0).is_ok());
        assert!(check_repeat(3600, 0).is_ok());
        assert_eq!(
            check_repeat(900, 0).unwrap_err().message,
            "Keep learning every hour at most often, and at least every 90 days."
        );
        assert!(check_repeat(900, 10).is_ok());
        assert!(check_repeat(91 * 86400, 10).is_err());
        assert_eq!(
            check_repeat(0, -1).unwrap_err().message,
            "New rows to wait for must be between 0 and 1000000000."
        );
    }
}
