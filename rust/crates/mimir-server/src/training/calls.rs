// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The calls that start runs, stop them and take them up again. They need the
//! queue in this process, so they are served only where it runs.

use std::rc::Rc;

use kakarot::{grpcx, Ctx, Error, Result};
use mimir_api::mimir::v1 as pb;
use mimir_arch::gpu::learns_on_gpu;
use mimir_arch::Architecture;
use mimir_store as tables;
use mimir_training::archive::Archive;
use mimir_training::jobs::{Job, JobStatus};
use stormbreaker::driver::postgres::AsyncPgDb;

use super::checks;
use super::done::job_event;
use super::rows;
use crate::accounts::service::{actor, clean_name};
use crate::app::{Core, Shared};
use crate::auth::{internal, Principal};
use crate::datasets::archs::{PHOTO_TABLE, TABLE};
use crate::datasets::keep;
use crate::datasets::profile::{self, Options};
use crate::datasets::service::{learners, Datasets};
use crate::datasets::store as datasets;
use crate::files;
use crate::log;
use crate::models::archs::{Registry, WRITTEN};
use crate::models::event::emit;
use crate::models::jobs::{check_repeat, no_run, upload_schedule, TrainingService};
use crate::models::proto::{is_language, job_proto};
use crate::models::service::{caller, clean_description, invalid, precondition};
use crate::models::{store, Models};
use crate::scorings::models::endpoint;
use crate::workers::Workers;

/// How often a run is looked at to stop it. Once will do, unless the queue
/// begins it or ends it just then.
const LOOKS: usize = 5;

/// The calls beside the queue of runs.
#[derive(Clone)]
pub struct Training {
    pub(super) shared: Shared,
    pub(super) models: Models,
    pub(super) datasets: Datasets,
    pub(super) fleet: Workers,
}

impl Training {
    pub fn new(core: &Core) -> Training {
        let (db, record) = (|| core.db.clone(), || core.record.clone());
        let shared = core.shared.clone();
        Training {
            models: Models::new(db(), shared.data.clone(), record()),
            datasets: Datasets::new(db(), shared.secrets.clone(), shared.data.clone(), record()),
            fleet: core.workers(),
            shared,
        }
    }

    /// Adds the calls that need the queue.
    pub fn add_calls(&self, svc: &grpcx::Service<TrainingService>) {
        let s = Rc::new(self.clone());
        svc.unary("CreateJob", endpoint(&s, Training::create_job));
        svc.unary("CancelJob", endpoint(&s, Training::cancel_job));
        svc.unary("ResumeJob", endpoint(&s, Training::resume_job));
        svc.unary("StartStudy", endpoint(&s, Training::start_study));
        svc.unary("AdviseKind", endpoint(&s, Training::advise_kind));
        svc.unary("EstimateJob", endpoint(&s, Training::estimate_job));
        svc.unary("QuickTest", endpoint(&s, Training::quick_test));
    }

    /// Refuses a person who has as many runs waiting or learning as they may.
    pub async fn check_limit(&self, db: &AsyncPgDb, p: &Principal) -> Result<()> {
        self.shared.meter.check_training(db, p).await
    }

    /// Puts a run in the queue as it is, and wakes the queue. `forecast_id`
    /// is the visit forecast it teaches, "" for any other. Whoever calls it
    /// has checked the run, and tells of it.
    pub async fn add(
        &self,
        db: &AsyncPgDb,
        j: Job,
        forecast_id: &str,
    ) -> Result<tables::TrainingJob> {
        let row = rows::create(db, j, forecast_id).await;
        self.shared.machines.kick();
        row.map_err(|e| internal("queue a run", e))
    }

    /// Puts the next pass of run `from` in the queue in its place: `from` no
    /// longer keeps learning, `next` does. Refused when `from` just made way
    /// for another pass.
    pub async fn add_after(
        &self,
        db: &AsyncPgDb,
        from: &str,
        next: Job,
    ) -> Result<tables::TrainingJob> {
        let next = rows::row_of(next, "");
        let busy = format!(
            "{} is learning already. Wait for that pass to finish, then teach it again if you need to.",
            next.name
        );
        let row = rows::hand_over(db, from, next).await;
        self.shared.machines.kick();
        let row = row.map_err(|e| internal("queue the next pass of a run", e))?;
        row.ok_or_else(|| precondition(&busy))
    }

    /// Checks the run a person asks for and puts it in the queue. It gives the
    /// run as it is stored, and the name of the examples it learns from.
    pub async fn queue(
        &self,
        p: &Principal,
        req: pb::CreateJobRequest,
    ) -> Result<(tables::TrainingJob, String)> {
        let name = clean_name("run", &req.name)?;
        let description = clean_description(&req.description)?;
        let db = self.models.db().await?;
        let mut d = self.datasets.owned(&db, p, &req.dataset_id).await?;
        let reg = store::registry(&db).await?;
        let a = self.learner(&db, &reg, &d, &req.architecture).await?;
        let base = self.fine_tuned(&db, p, &reg, a, &req.base_model_id).await?;
        let asked = req.settings.unwrap_or_default();
        // Its days off may be a file.
        let settings = files::work(asked.days_off_csv.len(), {
            let (a, d) = (a.clone(), d.clone());
            move || checks::settings(&a, &d, &asked)
        })
        .await?;
        self.check_limit(&db, p).await?;
        let (every, min_rows) = schedule(&d, &base, req.repeat_seconds, req.min_new_rows)?;
        if !req.worker_id.is_empty() {
            self.fleet.worker(&db, &req.worker_id).await?;
            let idles = !learns_on_gpu(&a.name, !base.is_empty());
            if idles && self.fleet.is_rented(&db, &req.worker_id).await? {
                return Err(invalid("A rented GPU only teaches what learns on one: boosted trees and fine-tunes of language models. Pick Automatic or another worker under Train on."));
            }
        }
        self.check_start(&db, p, a, &req.start_from_model_id)
            .await?;
        self.check_data(&d).await?;
        if !d.forecast_id.is_empty() && d.version_of.is_empty() {
            // The run learns from the rows as they are now, kept as a
            // version, so the dataset can be built again without changing
            // them.
            d = keep::new_version(&db, &self.shared.data, &d).await?;
        }

        let epochs = settings.epochs;
        let job = Job {
            name,
            description,
            architecture: a.name.clone(),
            dataset_id: d.id.clone(),
            settings,
            created_by: actor(p),
            repeat_seconds: every,
            team_id: p.team().to_owned(),
            run_on: req.worker_id,
            min_new_rows: min_rows,
            trained_rows: d.rows,
            base_model_id: base,
            start_from: req.start_from_model_id,
            ..Job::default()
        };
        let j = self.add(&db, job, "").await?;
        let detail = format!("{} on {}, {epochs} epochs", a.title, d.name);
        self.audit(p, "training.create", &j.name, &detail).await;
        emit(&db, p, "training.queued", job_event(&j, &d.name)).await;
        Ok((j, d.name))
    }

    async fn audit(&self, p: &Principal, action: &str, name: &str, detail: &str) {
        self.models.record.audit(p, action, name, detail).await;
    }

    /// The model type called `name`, when it can learn from `d`.
    async fn learner<'a>(
        &self,
        db: &AsyncPgDb,
        reg: &'a Registry,
        d: &tables::Dataset,
        name: &str,
    ) -> Result<&'a Architecture> {
        let Some(a) = reg.lookup(name).filter(|a| a.trainable) else {
            return Err(invalid(&format!(
                "Unknown model type {}. Pick one from the list.",
                crate::text::go_quote(name)
            )));
        };
        let customs = datasets::customs(db).await?;
        if !learners(d, &customs).contains(&a.name) {
            return Err(invalid(&format!(
                "{} can't learn from {}. Pick a model type that fits these examples.",
                a.title, d.name
            )));
        }
        Ok(a)
    }

    /// The language model a run of `a` starts from, whose id was given; ""
    /// teaches one from scratch. Any other kind must leave it out.
    async fn fine_tuned(
        &self,
        db: &AsyncPgDb,
        p: &Principal,
        reg: &Registry,
        a: &Architecture,
        base: &str,
    ) -> Result<String> {
        if base.is_empty() {
            return Ok(String::new());
        }
        if a.answers != WRITTEN {
            return Err(invalid(
                "Only a language model is fine-tuned from another model.",
            ));
        }
        let m = self.models.get(db, p, base).await?;
        if !is_language(&m, reg) {
            return Err(invalid(&format!(
                "{} isn't a language model, so it can't be fine-tuned on writing.",
                m.name
            )));
        }
        Ok(m.id)
    }

    /// A run that goes on from what a model knows needs one of its own
    /// kind.
    async fn check_start(
        &self,
        db: &AsyncPgDb,
        p: &Principal,
        a: &Architecture,
        id: &str,
    ) -> Result<()> {
        if id.is_empty() {
            return Ok(());
        }
        let m = self.models.get(db, p, id).await?;
        if m.architecture != a.name {
            return Err(invalid(&format!(
                "{0} can only start from another {0} model.",
                a.title
            )));
        }
        Ok(())
    }

    /// Refuses a run on a table with something serious to fix first, when
    /// the setting says so.
    pub async fn check_data(&self, d: &tables::Dataset) -> Result<()> {
        let found = self.bad_data(d).await;
        if found.is_empty() {
            return Ok(());
        }
        Err(precondition(&format!(
            "Teaching didn't start, because {} has something serious to fix first: {} Fix it on the dataset's Profile tab, or turn off \"Stop teaching when the data has a serious problem\" in Settings.",
            d.name,
            found.join(" ")
        )))
    }

    /// What the profile of a table finds serious, as sentences, when the
    /// setting says that stops a run. Nothing when it doesn't, or the rows
    /// can't be profiled: the run then says itself what is wrong.
    async fn bad_data(&self, d: &tables::Dataset) -> Vec<String> {
        let stops = self.shared.teacher.setting().now().stop_on_bad_data;
        if !stops || !matches!(d.kind, TABLE | PHOTO_TABLE) {
            return Vec::new();
        }
        let Some(b) = self.datasets.read(&d.id).await else {
            let of = [("dataset_id", d.id.as_str().into())];
            log::warn("bad data check: the rows are missing", &of);
            return Vec::new();
        };
        let (photos, answer) = (d.kind == PHOTO_TABLE, d.target.clone());
        files::work(b.len(), move || serious(b, photos, &answer)).await
    }

    async fn create_job(
        &self,
        ctx: Ctx,
        req: pb::CreateJobRequest,
    ) -> Result<pb::CreateJobResponse> {
        let (j, dataset) = self.queue(caller(&ctx)?, req).await?;
        Ok(pb::CreateJobResponse {
            job: Some(job_proto(&j, &dataset)),
        })
    }

    /// Stops a run for a person: one that waits is over at once, one that runs
    /// stops at its next step. `j` is what its row said. The queue may have
    /// begun or ended it since, so the row is only written while it still says
    /// so, and else read again.
    pub async fn stop(&self, db: &AsyncPgDb, j: &tables::TrainingJob) -> Result<()> {
        let teacher = &self.shared.teacher;
        let mut status = rows::status_of(j.status);
        for _ in 0..LOOKS {
            if rows::is_over(status) {
                return Err(precondition("This run is already over."));
            }
            if status == JobStatus::Running && teacher.cancel(&j.id) {
                return Ok(());
            }
            // It waits, or was interrupted: it is marked running and isn't.
            let read = [status];
            let stopped = rows::move_on(db, &j.id, &read, JobStatus::Cancelled);
            if stopped.await.map_err(broke("cancel a run"))? {
                // Or it has begun just now, before it could see that.
                teacher.cancel(&j.id);
                return Ok(());
            }
            let now = store::job(db, &j.id).await?.ok_or_else(no_run)?;
            status = rows::status_of(now.status);
        }
        Err(precondition(
            "This run is just starting or ending. Try again in a moment.",
        ))
    }

    async fn cancel_job(
        &self,
        ctx: Ctx,
        req: pb::CancelJobRequest,
    ) -> Result<pb::CancelJobResponse> {
        let p = caller(&ctx)?;
        let db = self.models.db().await?;
        let j = self.models.job(&db, p, &req.id).await?;
        self.stop(&db, &j).await?;
        self.audit(p, "training.cancel", &j.name, "").await;
        Ok(pb::CancelJobResponse {
            job: Some(self.now(&db, &j.id).await?),
        })
    }

    /// A run that was stopped or failed goes on from its last checkpoint.
    async fn resume_job(
        &self,
        ctx: Ctx,
        req: pb::ResumeJobRequest,
    ) -> Result<pb::ResumeJobResponse> {
        let p = caller(&ctx)?;
        let db = self.models.db().await?;
        let j = self.models.job(&db, p, &req.id).await?;
        let waits = rows::requeue(&db, &j.id).await.map_err(broke("resume"))?;
        if !waits {
            return Err(precondition("Only a stopped or failed run can be resumed."));
        }
        self.audit(p, "training.resume", &j.name, "").await;
        self.shared.machines.kick();
        Ok(pb::ResumeJobResponse {
            job: Some(self.now(&db, &j.id).await?),
        })
    }

    /// A run as it is now, with the name of its examples.
    async fn now(&self, db: &AsyncPgDb, id: &str) -> Result<pb::Job> {
        let j = rows::job(db, id).await.map_err(broke("get job"))?;
        self.models.with_dataset(db, &j).await
    }

    /// Queues a study of a finished run, or gives the one already waiting or
    /// running.
    async fn start_study(
        &self,
        ctx: Ctx,
        req: pb::StartStudyRequest,
    ) -> Result<pb::StartStudyResponse> {
        let p = caller(&ctx)?;
        let db = self.models.db().await?;
        let j = self.models.job(&db, p, &req.job_id).await?;
        let reg = store::registry(&db).await?;
        let (dataset, why) = self.models.studyable(&db, &j, &reg).await?;
        if !why.is_empty() {
            return Err(precondition(why));
        }
        let answer = |st: &tables::TrainingJob| pb::StartStudyResponse {
            study: Some(job_proto(st, &dataset)),
        };
        if let Some(st) = store::latest_study(&db, &j.id).await? {
            if !rows::is_over(rows::status_of(st.status)) {
                return Ok(answer(&st));
            }
        }
        self.check_limit(&db, p).await?;
        let of = rows::job_of(j);
        let study = Job {
            name: of.name,
            architecture: of.architecture,
            dataset_id: of.dataset_id,
            settings: of.settings,
            created_by: actor(p),
            team_id: p.team().to_owned(),
            run_on: of.run_on,
            study_of: of.id,
            ..Job::default()
        };
        let st = self.add(&db, study, "").await?;
        self.audit(
            p,
            "training.study",
            &st.name,
            "whether more examples would help",
        )
        .await;
        Ok(answer(&st))
    }
}

fn broke(what: &'static str) -> impl Fn(mimir_training::Error) -> Error {
    move |e| internal(what, e)
}

/// How often a new run learns again, and how many new rows that waits for,
/// checked.
fn schedule(d: &tables::Dataset, base: &str, every: i64, min_rows: i64) -> Result<(i64, i64)> {
    check_repeat(every, min_rows)?;
    if every == 0 {
        return Ok((0, 0));
    }
    if !base.is_empty() {
        return Err(invalid(
            "A fine-tune runs once; it doesn't keep learning on a schedule.",
        ));
    }
    if d.driver.is_empty() {
        return Err(upload_schedule());
    }
    Ok((every, min_rows))
}

/// What the profile of a table, or of the one beside photos in a ZIP,
/// finds serious.
fn serious(file: Vec<u8>, photos: bool, answer: &str) -> Vec<String> {
    let table = match photos {
        false => file,
        true => match Archive::open(&file).and_then(|zip| zip.table()) {
            Ok((_, table)) => table,
            Err(_) => return Vec::new(),
        },
    };
    let options = Options {
        answer,
        now: chrono::Utc::now().timestamp(),
        read: &[],
    };
    let Ok(found) = profile::of(&table, &options) else {
        return Vec::new();
    };
    let bad = found.findings.iter().filter(|f| f.level == "bad");
    bad.map(|f| profile::says(f, &found)).collect()
}
