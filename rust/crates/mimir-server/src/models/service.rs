// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! `ModelService`: listing and reading models and their versions, renaming
//! them, trying a version, cut-offs, test questions and what they ask for
//! review.

use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;
use std::sync::Arc;

use chrono::{DateTime, Utc};
use kakarot::grpcx::{self, Named};
use kakarot::{Code, Ctx, Endpoint, Error, Result};
use mimir_api::mimir::v1 as pb;
use mimir_arch::Architecture;
use mimir_store as tables;
use stormbreaker::driver::postgres::AsyncPgDb;

use super::archs::{self, Registry};
use super::ended::Ended;
use super::event::{self, Json};
use super::gofmt::sprint_float;
use super::passes::Passes;
use super::proto::{self, model_proto};
use super::store::{self, CaseWrite, VersionDelete};
use crate::accounts::service::{actor, clean_name, timestamp, valid_id, Recorder};
use crate::auth::{self, internal, Guard, Principal};
use crate::csv;
use crate::datasets::archives::rows_in;
use crate::datasets::archs::{PHOTO_TABLE, TABLE};
use crate::db::Database;
use crate::files;
use crate::text::go_quote;

kakarot::grpc_service!(pub ModelService = "mimir.v1.ModelService");

/// What the model and training calls read from.
#[derive(Clone)]
pub struct Models {
    db: Database,
    /// The data folder (`-data`): models/ holds the
    /// weights, datasets/ the examples, training/ what runs keep.
    pub(super) data: String,
    pub(crate) record: Recorder,
    /// What the histories of the runs that are over say.
    pub(super) ended: Rc<Ended<Passes>>,
}

/// How many models are read whole at a time for a list of them. The values
/// a model's columns may have can take a hundred kilobytes.
const WHOLE_AT_ONCE: usize = 20;

// Go's limits on what a language model's settings may be.
const MAX_INSTRUCTIONS: usize = 8000;
const MAX_TEMPERATURE: f64 = 2.0;
const MAX_TOKENS: i32 = 1024;

const MAX_DESCRIPTION: usize = 500;

/// The largest model a browser takes.
const MAX_DEVICE_BYTES: i64 = 50 << 20;

pub(crate) const QUALITY_MIN_FEEDBACK: i64 = 20;
const QUALITY_DROP: f64 = 0.10;
const QUALITY_WEEK_DAYS: i64 = 7;

const MAX_CASE_NOTE: usize = 500;
const MAX_CASE_VALUE: usize = 1000;

impl Models {
    pub fn new(db: Database, data: String, record: Recorder) -> Models {
        Models {
            db,
            data,
            record,
            ended: Rc::default(),
        }
    }

    /// The folder with the models and their examples.
    pub(crate) fn data(&self) -> &str {
        &self.data
    }

    pub(crate) async fn db(&self) -> Result<AsyncPgDb> {
        self.db.get().await.map_err(|e| internal("database", e))
    }

    pub(crate) fn database(&self) -> &Database {
        &self.db
    }

    /// `ModelService`, behind `guard`.
    pub fn service(&self, guard: &Guard) -> grpcx::Service<ModelService> {
        let s = Rc::new(self.clone());
        let svc = grpcx::Service::<ModelService>::new(&[]);
        svc.intercept(guard.interceptor());
        svc.unary(
            "ListArchitectures",
            endpoint(&s, Models::list_architectures),
        );
        svc.unary("ListModels", endpoint(&s, Models::list_models));
        svc.unary("GetModel", endpoint(&s, Models::get_model));
        svc.unary("UpdateModel", endpoint(&s, Models::update_model));
        svc.unary(
            "ListModelVersions",
            endpoint(&s, Models::list_model_versions),
        );
        svc.unary(
            "DeleteModelVersion",
            endpoint(&s, Models::delete_model_version),
        );
        svc.unary("GetModelQuality", endpoint(&s, Models::get_model_quality));
        svc.unary("GetModelExample", endpoint(&s, Models::get_model_example));
        svc.unary("StartModelTrial", endpoint(&s, Models::start_model_trial));
        svc.unary("GetModelTrial", endpoint(&s, Models::get_model_trial));
        svc.unary(
            "SetNewVersionShare",
            endpoint(&s, Models::set_new_version_share),
        );
        svc.unary("SetModelCutoff", endpoint(&s, Models::set_model_cutoff));
        svc.unary("ListKnownAnswers", endpoint(&s, Models::list_known_answers));
        svc.unary(
            "ListTestQuestions",
            endpoint(&s, Models::list_test_questions),
        );
        svc.unary("SaveTestQuestion", endpoint(&s, Models::save_test_question));
        svc.unary(
            "DeleteTestQuestion",
            endpoint(&s, Models::delete_test_question),
        );
        svc.unary("SetReviewBelow", endpoint(&s, Models::set_review_below));
        svc.unary(
            "SetRetrainOnAlert",
            endpoint(&s, Models::set_retrain_on_alert),
        );
        svc
    }

    /// One of the caller's team's models that the caller may reach; any other
    /// reads as missing, so the ids don't leak.
    pub(crate) async fn get(
        &self,
        db: &AsyncPgDb,
        p: &Principal,
        id: &str,
    ) -> Result<tables::MlModel> {
        if !valid_id(id) {
            return Err(not_found(id));
        }
        match store::model(db, id).await? {
            Some(m) if m.team_id.as_deref().unwrap_or("") == p.team() && p.access.allows(&m.id) => {
                Ok(m)
            }
            _ => Err(not_found(id)),
        }
    }

    async fn list_architectures(
        &self,
        _ctx: Ctx,
        _req: pb::ListArchitecturesRequest,
    ) -> Result<pb::ListArchitecturesResponse> {
        let db = self.db().await?;
        let reg = store::registry(&db).await?;
        Ok(pb::ListArchitecturesResponse {
            architectures: reg.every().map(archs::proto).collect(),
        })
    }

    /// The team's models the caller may reach, newest first, each fine-tune
    /// with the name of the model it started from.
    async fn list_models(
        &self,
        ctx: Ctx,
        req: pb::ListModelsRequest,
    ) -> Result<pb::ListModelsResponse> {
        let p = caller(&ctx)?;
        let models = if req.brief {
            self.in_brief(p).await?
        } else {
            self.listed(p).await?.0
        };
        Ok(pb::ListModelsResponse { models })
    }

    /// Those models without their columns and features, which stay in the
    /// database.
    async fn in_brief(&self, p: &Principal) -> Result<Vec<pb::Model>> {
        let db = self.db().await?;
        let ms = store::models_in_brief(&db, p.team()).await?;
        let reg = store::registry(&db).await?;
        let names = ms.iter().map(|m| (m.id.as_str(), m.name.as_str()));
        let names: HashMap<&str, &str> = names.collect();
        let mine = ms.iter().filter(|m| p.access.allows(&m.id));
        let mut models: Vec<pb::Model> = mine.map(|m| model_proto(m, &reg)).collect();
        name_bases(&mut models, &names);
        Ok(models)
    }

    /// Those models whole, and the model types there are. No more than
    /// [`WHOLE_AT_ONCE`] of their rows are held at a time.
    pub(crate) async fn listed(&self, p: &Principal) -> Result<(Vec<pb::Model>, Arc<Registry>)> {
        let db = self.db().await?;
        let all = store::named(&db, p.team()).await?;
        let reg = Arc::new(store::registry(&db).await?);
        let mine = all.iter().filter(|m| p.access.allows(&m.id));
        let mine: Vec<String> = mine.map(|m| m.id.clone()).collect();
        let mut models = Vec::with_capacity(mine.len());
        for ids in mine.chunks(WHOLE_AT_ONCE) {
            let rows = store::models_by_id(&db, ids).await?;
            let (ids, reg) = (ids.to_vec(), reg.clone());
            models.extend(files::aside(move || told(&ids, &rows, &reg)).await);
        }
        let names = all.iter().map(|m| (m.id.as_str(), m.name.as_str()));
        name_bases(&mut models, &names.collect());
        Ok((models, reg))
    }

    async fn get_model(&self, ctx: Ctx, req: pb::GetModelRequest) -> Result<pb::GetModelResponse> {
        let p = caller(&ctx)?;
        let db = self.db().await?;
        let m = self.get(&db, p, &req.id).await?;
        let reg = store::registry(&db).await?;
        let mut out = model_proto(&m, &reg);
        if !m.base_model_id.is_empty() {
            if let Some(base) = store::model(&db, &m.base_model_id).await? {
                out.base_model_name = base.name;
            }
        }
        Ok(pb::GetModelResponse { model: Some(out) })
    }

    /// A new name and description, a language model's default settings, and
    /// whether it may run on devices.
    async fn update_model(
        &self,
        ctx: Ctx,
        req: pb::UpdateModelRequest,
    ) -> Result<pb::UpdateModelResponse> {
        let p = caller(&ctx)?;
        let db = self.db().await?;
        let id = req.id.as_str();
        let old = self.get(&db, p, id).await?;
        let reg = store::registry(&db).await?;
        // A request that only says where the model runs keeps its name.
        let only_where = req.on_device.is_some()
            && req.name.is_empty()
            && req.description.is_empty()
            && req.language.is_none();
        let (mut name, mut desc) = (old.name.clone(), old.description.clone());
        if !only_where {
            name = clean_name("model", &req.name)?;
            desc = clean_description(&req.description)?;
        }
        let mut lang = None;
        if let Some(l) = &req.language {
            if !proto::is_language(&old, &reg) {
                return Err(invalid("Only a language model has answer settings."));
            }
            lang = Some(check_language(l)?);
        }
        if req.on_device == Some(true) && !old.on_device {
            if let Some(why) = device_refusal(&old, &reg) {
                return Err(precondition(&why));
            }
        }
        if let Some(on) = req.on_device.filter(|on| *on != old.on_device) {
            if store::set_model(&db, id, vec![tables::MlModel::ON_DEVICE.set(on)])
                .await?
                .is_none()
            {
                return Err(not_found(id));
            }
            let how = if on {
                "may run on devices"
            } else {
                "runs on the server only"
            };
            self.record
                .audit(p, "model.on_device", &old.name, how)
                .await;
        }
        if let Some((instructions, temperature, max_tokens)) = lang {
            let sets = vec![
                tables::MlModel::INSTRUCTIONS.set(instructions),
                tables::MlModel::TEMPERATURE.set(temperature),
                tables::MlModel::MAX_TOKENS.set(max_tokens),
            ];
            if store::set_model(&db, id, sets).await?.is_none() {
                return Err(not_found(id));
            }
        }
        if only_where {
            let m = self.get(&db, p, id).await?;
            return Ok(pb::UpdateModelResponse {
                model: Some(model_proto(&m, &reg)),
            });
        }
        let sets = vec![
            tables::MlModel::NAME.set(name),
            tables::MlModel::DESCRIPTION.set(desc),
            tables::MlModel::UPDATE_TIME.set(store::now()),
        ];
        let Some(m) = store::set_model(&db, id, sets).await? else {
            return Err(not_found(id));
        };
        self.record.audit(p, "model.update", &m.name, "").await;
        event::emit(&db, p, "model.updated", event::model_event(&m, p)).await;
        Ok(pb::UpdateModelResponse {
            model: Some(model_proto(&m, &reg)),
        })
    }

    /// After `ensureVersion` keeps an older model's weights as its first
    /// version.
    pub(super) async fn versions_of(
        &self,
        db: &AsyncPgDb,
        m: &tables::MlModel,
    ) -> Result<(tables::MlModel, Vec<tables::ModelVersion>)> {
        let Some(fresh) = store::model(db, &m.id).await? else {
            return Err(not_found(&m.id));
        };
        let Some(fresh) = store::ensure_version(db, &self.data, fresh).await? else {
            return Err(not_found(&m.id));
        };
        let vs = store::versions(db, &m.id).await?;
        Ok((fresh, vs))
    }

    async fn list_model_versions(
        &self,
        ctx: Ctx,
        req: pb::ListModelVersionsRequest,
    ) -> Result<pb::ListModelVersionsResponse> {
        let p = caller(&ctx)?;
        let db = self.db().await?;
        let m = self.get(&db, p, &req.model_id).await?;
        let (m, vs) = self.versions_of(&db, &m).await?;
        Ok(pb::ListModelVersionsResponse {
            versions: vs
                .iter()
                .map(|v| proto::version_proto(v, v.id == m.version_id))
                .collect(),
        })
    }

    /// A version the model neither answers with nor tries.
    async fn delete_model_version(
        &self,
        ctx: Ctx,
        req: pb::DeleteModelVersionRequest,
    ) -> Result<pb::DeleteModelVersionResponse> {
        let p = caller(&ctx)?;
        let db = self.db().await?;
        let m = self.get(&db, p, &req.model_id).await?;
        let vid = req.version_id.as_str();
        if !valid_id(vid) {
            return Err(version_not_found(vid));
        }
        let Some(v) = store::version(&db, &m.id, vid).await? else {
            return Err(version_not_found(vid));
        };
        let (data, model, version) = (self.data.clone(), m.id.clone(), v.id.clone());
        let done = files::to_its_end(0, async move {
            store::delete_version(&db, &data, &model, &version).await
        });
        match done.await? {
            VersionDelete::Done => {}
            VersionDelete::NoVersion => return Err(version_not_found(vid)),
            VersionDelete::NoModel => return Err(not_found(&m.id)),
            VersionDelete::InUse => {
                return Err(precondition(
                    "The model answers with this version now, or is trying it on part of its questions. Put another version live, or stop the trial, before deleting it.",
                ));
            }
        }
        self.record
            .audit(
                p,
                "model.version_delete",
                &m.name,
                &format!("deleted version {}", v.number),
            )
            .await;
        Ok(pb::DeleteModelVersionResponse::default())
    }

    /// Answers and feedback per day, the last week's accuracy against the
    /// trained one, and the latest data check.
    async fn get_model_quality(
        &self,
        ctx: Ctx,
        req: pb::GetModelQualityRequest,
    ) -> Result<pb::GetModelQualityResponse> {
        let p = caller(&ctx)?;
        let db = self.db().await?;
        let m = self.get(&db, p, &req.model_id).await?;
        let days = match req.days {
            0 => 30,
            d if !(1..=365).contains(&d) => {
                return Err(invalid("days must be between 1 and 365."));
            }
            d => d,
        };
        let now = Utc::now();
        let rows = store::answer_days(
            &db,
            &m.id,
            now - chrono::Duration::days(i64::from(days) - 1),
        )
        .await?;
        let mut res = pb::GetModelQualityResponse {
            days: rows
                .iter()
                .map(|d| pb::QualityDay {
                    day: Some(timestamp(d.day)),
                    answers: d.answers,
                    feedback: d.feedback,
                    correct: d.correct,
                })
                .collect(),
            ..pb::GetModelQualityResponse::default()
        };
        let q = week(&rows, now);
        res.week_answers = q.answers;
        res.week_feedback = q.feedback;
        res.week_accuracy = q.accuracy();
        res.dropped = q.dropped(m.accuracy);
        if let Some(d) = store::data_check(&db, &m.id).await? {
            let baseline = d.baseline.as_array().is_some_and(|a| !a.is_empty());
            if d.version_id == m.version_id && baseline {
                res.data_checked = true;
                res.data_questions = d.questions;
                res.data_check_time = Some(timestamp(d.check_time));
                for c in d.changes.as_array().map(Vec::as_slice).unwrap_or(&[]) {
                    let a_lot = c["a_lot"].as_bool().unwrap_or(false);
                    res.data_changes.push(pb::DataChange {
                        column: c["column"].as_str().unwrap_or("").to_owned(),
                        a_lot,
                        score: c["score"].as_f64().unwrap_or(0.0),
                        summary: c["summary"].as_str().unwrap_or("").to_owned(),
                        of: c["of"].as_str().unwrap_or("").to_owned(),
                        way: c["way"].as_str().unwrap_or("").to_owned(),
                        was: c["was"].as_f64().unwrap_or(0.0),
                        now: c["now"].as_f64().unwrap_or(0.0),
                    });
                    res.data_changed = res.data_changed || a_lot;
                }
            }
        }
        Ok(res)
    }

    /// One row of the examples the model learned from, by the columns it asks
    /// for.
    async fn get_model_example(
        &self,
        ctx: Ctx,
        req: pb::GetModelExampleRequest,
    ) -> Result<pb::GetModelExampleResponse> {
        let p = caller(&ctx)?;
        let db = self.db().await?;
        let m = self.get(&db, p, &req.model_id).await?;
        let mut res = pb::GetModelExampleResponse::default();
        let Some(d) = self.examples_of(&db, &m).await? else {
            return Ok(res);
        };
        let Ok(b) = files::dataset(&self.data, &d.id).await else {
            return Ok(res);
        };
        let b = rows_in(d.kind, b).await?;
        let target = d.target.clone();
        let (header, row) =
            files::work(b.len(), move || random_row(&b, &target, &mut Pick::new())).await;
        let Some(row) = row else {
            return Ok(res);
        };
        let columns = proto::columns_of(&m.columns);
        let reads: Vec<&str> = if columns.is_empty() {
            m.features.iter().map(String::as_str).collect()
        } else {
            columns
                .iter()
                .filter(|c| c.kind != "photo")
                .map(|c| c.name.as_str())
                .collect()
        };
        for (i, name) in header.iter().enumerate() {
            let Some(v) = row.get(i) else {
                break;
            };
            if *name == d.target {
                res.answer = v.clone();
            } else if reads.contains(&name.as_str()) {
                res.fields.insert(name.clone(), v.clone());
            }
        }
        Ok(res)
    }

    /// The table the model learned from last, by its newest file or else its
    /// run, when that is the team's table.
    async fn examples_of(
        &self,
        db: &AsyncPgDb,
        m: &tables::MlModel,
    ) -> Result<Option<tables::Dataset>> {
        if m.job_id.is_empty() {
            return Ok(None);
        }
        let Some(j) = store::job(db, &m.job_id).await? else {
            return Ok(None);
        };
        let mut ids = vec![j.dataset_id.clone()];
        if let Ok(files) = store::example_files(db, &m.id, 1).await {
            if let Some(f) = files.first().filter(|f| f.dataset_id != j.dataset_id) {
                ids.insert(0, f.dataset_id.clone());
            }
        }
        for id in ids {
            if id.is_empty() {
                continue;
            }
            let Some(d) = crate::datasets::store::get(db, &id).await? else {
                continue;
            };
            if d.team_id != m.team_id {
                continue;
            }
            if d.kind == TABLE || d.kind == PHOTO_TABLE {
                return Ok(Some(d));
            }
            return Ok(None);
        }
        Ok(None)
    }

    /// A version answers part of the questions, or a copy of each, beside the
    /// live one.
    async fn start_model_trial(
        &self,
        ctx: Ctx,
        req: pb::StartModelTrialRequest,
    ) -> Result<pb::StartModelTrialResponse> {
        let p = caller(&ctx)?;
        let db = self.db().await?;
        let m = self.get(&db, p, &req.model_id).await?;
        let reg = store::registry(&db).await?;
        let Some(a) = reg.lookup(&m.architecture) else {
            return Err(precondition(&format!(
                "This model's type ({}) isn't available on this server anymore.",
                m.architecture
            )));
        };
        if let Some(why) = trialable(&m, a) {
            return Err(precondition(why));
        }
        let vid = req.version_id.as_str();
        if !valid_id(vid) {
            return Err(version_not_found(vid));
        }
        let Some(v) = store::version(&db, &m.id, vid).await? else {
            return Err(version_not_found(vid));
        };
        if v.id == m.version_id {
            return Err(invalid(&format!(
                "Version {} already answers every question. Pick another version to try.",
                v.number
            )));
        }
        let share = req.share;
        if !req.shadow && !(1..=99).contains(&share) {
            return Err(invalid(
                "Send the share of questions to try it on, from 1 to 99 percent.",
            ));
        }
        let Some(m) = store::start_trial(&db, &self.data, &m.id, &v, share, req.shadow).await?
        else {
            return Err(not_found(&req.model_id));
        };
        let how = if req.shadow {
            format!("trying version {} on a copy of every question", v.number)
        } else {
            format!("trying version {} on {share}% of questions", v.number)
        };
        self.trial_changed(&db, p, &m, &how).await;
        Ok(pb::StartModelTrialResponse {
            model: Some(model_proto(&m, &reg)),
        })
    }

    /// The audit log and a `model.updated` event.
    pub(crate) async fn trial_changed(
        &self,
        db: &AsyncPgDb,
        p: &Principal,
        m: &tables::MlModel,
        how: &str,
    ) {
        self.record.audit(p, "model.trial", &m.name, how).await;
        let mut ev = event::model_event(m, p);
        if proto::trial_on(m) {
            ev.push((
                "trial",
                Json::map(vec![
                    ("version_id", Json::str(&m.trial_version_id)),
                    ("share", Json::Int(i64::from(m.trial_share))),
                    ("shadow", Json::Bool(m.trial_shadow)),
                ]),
            ));
        }
        event::emit(db, p, "model.updated", ev).await;
    }

    /// How the live and the tried version did since the trial began.
    async fn get_model_trial(
        &self,
        ctx: Ctx,
        req: pb::GetModelTrialRequest,
    ) -> Result<pb::GetModelTrialResponse> {
        let p = caller(&ctx)?;
        let db = self.db().await?;
        let m = self.get(&db, p, &req.model_id).await?;
        if !proto::trial_on(&m) {
            return Ok(pb::GetModelTrialResponse::default());
        }
        let since = m.trial_start.unwrap_or_else(go_zero_time);
        let tallies = store::tallies(&db, &m.id, since).await?;
        let side = async |version_id: &str| -> Result<(pb::TrialSide, store::Tally)> {
            let mut out = pb::TrialSide {
                version_id: version_id.to_owned(),
                ..pb::TrialSide::default()
            };
            if let Some(v) = store::version(&db, &m.id, version_id).await? {
                out.version_number = v.number;
                out.held_out_accuracy = v.accuracy;
            }
            let n = tallies.get(version_id).copied().unwrap_or_default();
            out.answers = n.answers;
            out.feedback = n.feedback;
            out.correct = n.correct;
            if n.feedback > 0 {
                out.accuracy = n.correct as f64 / n.feedback as f64;
            }
            Ok((out, n))
        };
        let (live, ln) = side(&m.version_id).await?;
        let (tried, tn) = side(&m.trial_version_id).await?;
        let reg = store::registry(&db).await?;
        let mut res = pb::GetModelTrialResponse {
            trial: model_proto(&m, &reg).trial,
            live: Some(live),
            tried: Some(tried),
            enough_feedback: ln.feedback >= QUALITY_MIN_FEEDBACK
                && tn.feedback >= QUALITY_MIN_FEEDBACK,
            ..pb::GetModelTrialResponse::default()
        };
        if m.trial_shadow {
            res.agree = tn.agree;
            if tn.shadow > 0 {
                res.agree_share = tn.agree as f64 / tn.shadow as f64;
            }
        }
        Ok(res)
    }

    /// How much of the questions a better version is tried on before it goes
    /// live.
    async fn set_new_version_share(
        &self,
        ctx: Ctx,
        req: pb::SetNewVersionShareRequest,
    ) -> Result<pb::SetNewVersionShareResponse> {
        let p = caller(&ctx)?;
        let db = self.db().await?;
        let m = self.get(&db, p, &req.model_id).await?;
        let share = req.share;
        if !(0..=99).contains(&share) {
            return Err(invalid(
                "Send 0 to put better versions live at once, or the share of questions to try them on first, from 1 to 99 percent.",
            ));
        }
        let reg = store::registry(&db).await?;
        if share > 0 {
            if let Some(why) = reg.lookup(&m.architecture).and_then(|a| trialable(&m, a)) {
                return Err(precondition(why));
            }
        }
        let sets = vec![tables::MlModel::NEW_VERSION_SHARE.set(share)];
        let Some(m) = store::set_model(&db, &m.id, sets).await? else {
            return Err(not_found(&req.model_id));
        };
        let how = if share > 0 {
            format!("new versions are tried on {share}% of questions first")
        } else {
            "new versions go live at once".to_owned()
        };
        self.record.audit(p, "model.update", &m.name, &how).await;
        Ok(pb::SetNewVersionShareResponse {
            model: Some(model_proto(&m, &reg)),
        })
    }

    /// A model with two answers says one from a chance of it on, or whichever
    /// is likelier.
    async fn set_model_cutoff(
        &self,
        ctx: Ctx,
        req: pb::SetModelCutoffRequest,
    ) -> Result<pb::SetModelCutoffResponse> {
        let p = caller(&ctx)?;
        let db = self.db().await?;
        let m = self.get(&db, p, &req.model_id).await?;
        let (percent, label) = (req.percent, req.label.clone());
        if !(0..=99).contains(&percent) {
            return Err(invalid(
                "Send a percent from 1 to 99, or 0 to have it say whichever answer is likelier.",
            ));
        }
        let reg = store::registry(&db).await?;
        let c = if percent > 0 {
            let Some(a) = reg.lookup(&m.architecture) else {
                return Err(precondition(
                    "This model's type isn't known to this server.",
                ));
            };
            let (_, labels) = archs::resolve(Some(a), &m.input_shape, &m.labels);
            if a.answers != archs::CLASS {
                return Err(precondition(
                    "Only a model that picks one of two answers, such as yes or no, can answer by a cut-off.",
                ));
            }
            if labels.len() != 2 {
                return Err(precondition(&format!(
                    "{} picks one of {} answers; a cut-off needs exactly two, such as yes or no.",
                    m.name,
                    labels.len()
                )));
            }
            if !labels.contains(&label) {
                return Err(invalid(&format!(
                    "{} answers {} or {}; say which one the cut-off is for.",
                    m.name,
                    labels.first().map_or("", String::as_str),
                    labels.get(1).map_or("", String::as_str)
                )));
            }
            (label, percent)
        } else {
            (String::new(), 0)
        };
        if c.0 == m.cutoff_label && c.1 == m.cutoff_percent {
            return Ok(pb::SetModelCutoffResponse {
                model: Some(model_proto(&m, &reg)),
            });
        }
        let sets = vec![
            tables::MlModel::CUTOFF_LABEL.set(if c.1 == 0 { String::new() } else { c.0.clone() }),
            tables::MlModel::CUTOFF_PERCENT.set(c.1),
        ];
        let Some(m) = store::set_model(&db, &m.id, sets).await? else {
            return Err(not_found(&req.model_id));
        };
        let how = if c.1 > 0 {
            format!("says {} from a {}% chance", c.0, c.1)
        } else {
            "says whichever answer is likelier".to_owned()
        };
        self.record.audit(p, "model.update", &m.name, &how).await;
        event::emit(&db, p, "model.updated", event::model_event(&m, p)).await;
        Ok(pb::SetModelCutoffResponse {
            model: Some(model_proto(&m, &reg)),
        })
    }

    /// A model that known answers and test questions suit, and its type.
    pub(crate) async fn case_model(
        &self,
        db: &AsyncPgDb,
        p: &Principal,
        id: &str,
    ) -> Result<(tables::MlModel, Architecture)> {
        let m = self.get(db, p, id).await?;
        let reg = store::registry(db).await?;
        let Some(a) = reg.lookup(&m.architecture).cloned() else {
            return Err(precondition(&format!(
                "This model's type ({}) isn't available on this server anymore.",
                m.architecture
            )));
        };
        if a.answers != archs::CLASS && a.answers != archs::NUMBER {
            return Err(precondition(
                "Known answers and test questions are for models that pick an answer or give a number.",
            ));
        }
        if proto::columns_of(&m.columns).is_empty() {
            return Err(precondition(
                "Known answers and test questions are for models asked by column name, such as models taught from a table.",
            ));
        }
        Ok((m, a))
    }

    async fn list_known_answers(
        &self,
        ctx: Ctx,
        req: pb::ListKnownAnswersRequest,
    ) -> Result<pb::ListKnownAnswersResponse> {
        let p = caller(&ctx)?;
        let db = self.db().await?;
        let (m, _) = self.case_model(&db, p, &req.model_id).await?;
        let ks = store::known_answers(&db, &m.id).await?;
        Ok(pb::ListKnownAnswersResponse {
            known_answers: ks.iter().map(known_proto).collect(),
        })
    }

    async fn list_test_questions(
        &self,
        ctx: Ctx,
        req: pb::ListTestQuestionsRequest,
    ) -> Result<pb::ListTestQuestionsResponse> {
        let p = caller(&ctx)?;
        let db = self.db().await?;
        let (m, _) = self.case_model(&db, p, &req.model_id).await?;
        let qs = store::test_questions(&db, &m.id).await?;
        Ok(pb::ListTestQuestionsResponse {
            test_questions: qs.iter().map(test_proto).collect(),
        })
    }

    /// A new question, or a change to one.
    async fn save_test_question(
        &self,
        ctx: Ctx,
        req: pb::SaveTestQuestionRequest,
    ) -> Result<pb::SaveTestQuestionResponse> {
        let p = caller(&ctx)?;
        let db = self.db().await?;
        let (m, a) = self.case_model(&db, p, &req.model_id).await?;
        let q = req.test_question.unwrap_or_default();
        let fields = case_fields(&m, &q.fields, "to ask")?;
        let (label, value) = case_answer(&m, &a, &q.label, q.value)?;
        let note = clean_note(&q.note)?;
        let who = actor(p);
        let saved = store::save_test_question(
            &db,
            store::NewCase {
                id: &q.id,
                model_id: &m.id,
                fields: &fields,
                label: &label,
                value,
                note: &note,
                created_by: &who,
            },
        )
        .await?;
        let q = match saved {
            CaseWrite::Done(q) => q,
            CaseWrite::NoModel => return Err(not_found(&m.id)),
            CaseWrite::NotFound => return Err(case_not_found("test question")),
            CaseWrite::TooMany => {
                return Err(Error::new(
                    auth::rate_limited(),
                    "This model has as many test questions as it can keep. Delete some first.",
                ));
            }
        };
        let detail = format!(
            "saved a test question: {}",
            describe_case(&fields, &label, value, &a)
        );
        self.record.audit(p, "model.update", &m.name, &detail).await;
        Ok(pb::SaveTestQuestionResponse {
            test_question: Some(test_proto(&q)),
        })
    }

    async fn delete_test_question(
        &self,
        ctx: Ctx,
        req: pb::DeleteTestQuestionRequest,
    ) -> Result<pb::DeleteTestQuestionResponse> {
        let p = caller(&ctx)?;
        let db = self.db().await?;
        let m = self.get(&db, p, &req.model_id).await?;
        if !store::delete_test_question(&db, &m.id, &req.id).await? {
            return Err(case_not_found("test question"));
        }
        self.record
            .audit(p, "model.update", &m.name, "deleted a test question")
            .await;
        Ok(pb::DeleteTestQuestionResponse::default())
    }

    /// Answers less sure than this go for review.
    async fn set_review_below(
        &self,
        ctx: Ctx,
        req: pb::SetReviewBelowRequest,
    ) -> Result<pb::SetReviewBelowResponse> {
        let p = caller(&ctx)?;
        let db = self.db().await?;
        let m = self.get(&db, p, &req.model_id).await?;
        let percent = req.percent;
        if !(0..=99).contains(&percent) {
            return Err(invalid(
                "Send a percent from 1 to 99, or 0 to send no answers for review.",
            ));
        }
        let reg = store::registry(&db).await?;
        if percent > 0 {
            if let Some(why) = reviewable(&m, &reg) {
                return Err(precondition(&why));
            }
        }
        if percent == m.review_below {
            return Ok(pb::SetReviewBelowResponse {
                model: Some(model_proto(&m, &reg)),
            });
        }
        let sets = vec![tables::MlModel::REVIEW_BELOW.set(percent)];
        let Some(m) = store::set_model(&db, &m.id, sets).await? else {
            return Err(not_found(&req.model_id));
        };
        let how = if percent > 0 {
            format!("sends answers under {percent}% sure for review")
        } else {
            "sends no answers for review".to_owned()
        };
        self.record.audit(p, "model.update", &m.name, &how).await;
        event::emit(&db, p, "model.updated", event::model_event(&m, p)).await;
        Ok(pb::SetReviewBelowResponse {
            model: Some(model_proto(&m, &reg)),
        })
    }

    /// The model is taught again on its own when an alert about it fires.
    async fn set_retrain_on_alert(
        &self,
        ctx: Ctx,
        req: pb::SetRetrainOnAlertRequest,
    ) -> Result<pb::SetRetrainOnAlertResponse> {
        let p = caller(&ctx)?;
        let db = self.db().await?;
        let m = self.get(&db, p, &req.model_id).await?;
        let reg = store::registry(&db).await?;
        let on = req.on;
        if on == m.retrain_on_alert {
            return Ok(pb::SetRetrainOnAlertResponse {
                model: Some(model_proto(&m, &reg)),
            });
        }
        if on {
            if let Some(why) = self.retrainable(&db, &m, &reg).await {
                return Err(precondition(&why));
            }
        }
        let sets = vec![tables::MlModel::RETRAIN_ON_ALERT.set(on)];
        let Some(m) = store::set_model(&db, &m.id, sets).await? else {
            return Err(not_found(&req.model_id));
        };
        let how = if on {
            "is taught again on its own when an alert fires"
        } else {
            "is no longer taught again on its own when an alert fires"
        };
        self.record.audit(p, "model.update", &m.name, how).await;
        event::emit(&db, p, "model.updated", event::model_event(&m, p)).await;
        Ok(pb::SetRetrainOnAlertResponse {
            model: Some(model_proto(&m, &reg)),
        })
    }
}

/// The models with these ids, in this order, but for those that have gone
/// since.
fn told(ids: &[String], rows: &[tables::MlModel], reg: &Registry) -> Vec<pb::Model> {
    let row = |id: &String| rows.iter().find(|m| m.id == *id);
    let told = ids.iter().filter_map(row).map(|m| model_proto(m, reg));
    told.collect()
}

/// Gives each fine-tune among `models` the name of the model it started
/// from. `names` has the team's, by id.
fn name_bases(models: &mut [pb::Model], names: &HashMap<&str, &str>) {
    for m in models {
        if let Some(name) = names.get(m.base_model_id.as_str()) {
            m.base_model_name = (*name).to_owned();
        }
    }
}

/// Go's `time.Time{}`, which a trial with no start time counts from.
fn go_zero_time() -> DateTime<Utc> {
    DateTime::from_timestamp(-62_135_596_800, 0).unwrap_or(DateTime::<Utc>::MIN_UTC)
}

/// A stretch of days' answers.
#[derive(Default)]
pub(crate) struct Week {
    pub(crate) answers: i64,
    pub(crate) feedback: i64,
    pub(crate) correct: i64,
}

impl Week {
    pub(crate) fn accuracy(&self) -> f64 {
        if self.feedback == 0 {
            return 0.0;
        }
        self.correct as f64 / self.feedback as f64
    }

    /// Enough feedback says the model does clearly worse than when it was
    /// trained.
    pub(crate) fn dropped(&self, trained: f64) -> bool {
        trained > 0.0
            && self.feedback >= QUALITY_MIN_FEEDBACK
            && self.accuracy() + 1e-9 < trained - QUALITY_DROP
    }
}

/// The last seven days', today's included.
pub(crate) fn week(days: &[tables::AnswerDay], now: DateTime<Utc>) -> Week {
    let from =
        store::day(now - chrono::Duration::days(QUALITY_WEEK_DAYS) + chrono::Duration::days(1));
    let mut t = Week::default();
    for d in days.iter().filter(|d| d.day >= from) {
        t.answers += d.answers;
        t.feedback += d.feedback;
        t.correct += d.correct;
    }
    t
}

/// Why a model can't try a version on part of its questions.
fn trialable(m: &tables::MlModel, a: &Architecture) -> Option<&'static str> {
    if !m.base_model_id.is_empty() || a.answers == archs::WRITTEN {
        return Some("Language models can't be tried on part of their questions.");
    }
    match a.answers.as_str() {
        archs::DETAILS => Some(
            "Models that pull details out of text can't be tried on part of their questions yet.",
        ),
        archs::OUTLINE => Some(
            "Models that outline things in photos can't be tried on part of their questions yet.",
        ),
        archs::BOXES => {
            Some("Models that find things in photos can't be tried on part of their questions yet.")
        }
        _ => None,
    }
}

/// Why none of a model's answers can go for review.
fn reviewable(m: &tables::MlModel, reg: &Registry) -> Option<String> {
    match reg.lookup(&m.architecture) {
        None => Some("This model's type isn't known to this server.".to_owned()),
        Some(a) if a.answers != archs::CLASS && a.answers != archs::RANKED => Some(format!(
            "{} doesn't pick a label, so it doesn't say how sure it is, and none of its answers can be sent for review.",
            m.name
        )),
        _ => None,
    }
}

/// Why a model may not run in a browser.
pub(crate) fn device_refusal(m: &tables::MlModel, reg: &Registry) -> Option<String> {
    let Some(a) = reg.lookup(&m.architecture) else {
        return Some(format!(
            "This model's type ({}) isn't available on this server anymore.",
            m.architecture
        ));
    };
    Some(match a.answers.as_str() {
        archs::WRITTEN => "Language models run on the server only for now.".to_owned(),
        archs::OUTLINE => {
            "Models that outline things in photos run on the server only for now.".to_owned()
        }
        archs::DETAILS => {
            "Models that pull details out of text run on the server only for now.".to_owned()
        }
        _ if a.on_console => format!("{} models run on the server only for now.", a.title),
        _ if a.custom => {
            "Models in your own code run on the workers that have it, not in a browser.".to_owned()
        }
        _ if m.size_bytes > MAX_DEVICE_BYTES => format!(
            "This model is {} MB; a browser takes models of up to {} MB.",
            m.size_bytes >> 20,
            MAX_DEVICE_BYTES >> 20
        ),
        _ => return None,
    })
}

/// A language model's new default settings.
fn check_language(l: &pb::LanguageSettings) -> Result<(String, f64, i32)> {
    let instructions = l.instructions.trim().to_owned();
    let temperature = f64::from(l.temperature);
    if instructions.chars().count() > MAX_INSTRUCTIONS {
        return Err(invalid(&format!(
            "Instructions can be at most {MAX_INSTRUCTIONS} characters."
        )));
    }
    if temperature.is_nan() || !(0.0..=MAX_TEMPERATURE).contains(&temperature) {
        return Err(invalid("Temperature must be between 0 and 2."));
    }
    if !(1..=MAX_TOKENS).contains(&l.max_tokens) {
        return Err(invalid(&format!(
            "The longest answer must be between 1 and {MAX_TOKENS} tokens."
        )));
    }
    Ok((instructions, temperature, l.max_tokens))
}

pub(crate) fn clean_description(d: &str) -> Result<String> {
    let d = d.trim();
    if d.chars().count() > MAX_DESCRIPTION {
        return Err(invalid(&format!(
            "Descriptions can be at most {MAX_DESCRIPTION} characters of text."
        )));
    }
    Ok(d.to_owned())
}

/// Go's `strings.EqualFold`, near enough for column names and labels.
fn equal_fold(a: &str, b: &str) -> bool {
    a == b || a.to_lowercase() == b.to_lowercase()
}

/// The fields of a case by the model's own column names, each trimmed, the
/// empty ones left out.
pub(crate) fn case_fields(
    m: &tables::MlModel,
    fields: &HashMap<String, String>,
    what: &str,
) -> Result<BTreeMap<String, String>> {
    let columns = proto::columns(&m.columns, &m.features);
    let mut out = BTreeMap::new();
    let sorted: BTreeMap<&String, &String> = fields.iter().collect();
    for (name, v) in sorted {
        let Some(c) = columns.iter().find(|c| equal_fold(&c.name, name.trim())) else {
            return Err(invalid(&format!(
                "{} has no column {}.",
                m.name,
                go_quote(name)
            )));
        };
        let v = v.trim();
        if v.chars().count() > MAX_CASE_VALUE {
            return Err(invalid(&format!(
                "The value for {} is too long: at most {MAX_CASE_VALUE} characters.",
                c.name
            )));
        }
        if !v.is_empty() {
            out.insert(c.name.clone(), v.to_owned());
        }
    }
    if out.is_empty() {
        return Err(invalid(&format!("Fill in at least one column {what}.")));
    }
    Ok(out)
}

/// At most ten, then how many more.
pub(super) fn join_labels(labels: &[String]) -> String {
    const MOST: usize = 10;
    if labels.len() > MOST {
        return format!(
            "{} and {} more",
            join_labels(labels.get(..MOST).unwrap_or(&[])),
            labels.len() - MOST
        );
    }
    labels.join(", ")
}

/// The answer of a case as the model gives it.
pub(crate) fn case_answer(
    m: &tables::MlModel,
    a: &Architecture,
    label: &str,
    value: f64,
) -> Result<(String, f64)> {
    if a.answers == archs::NUMBER {
        if !value.is_finite() {
            return Err(invalid("Send the answer as a number."));
        }
        return Ok((String::new(), value));
    }
    let (_, labels) = archs::resolve(Some(a), &m.input_shape, &m.labels);
    match labels.iter().find(|l| equal_fold(l, label.trim())) {
        Some(l) => Ok((l.clone(), 0.0)),
        None => Err(invalid(&format!(
            "{} answers {}; say one of them.",
            m.name,
            join_labels(labels)
        ))),
    }
}

pub(crate) fn clean_note(note: &str) -> Result<String> {
    let note = note.trim();
    if note.chars().count() > MAX_CASE_NOTE {
        return Err(invalid(&format!(
            "The note is too long: at most {MAX_CASE_NOTE} characters."
        )));
    }
    Ok(note.to_owned())
}

/// Go's `describeCase`, for the audit log.
pub(crate) fn describe_case(
    fields: &BTreeMap<String, String>,
    label: &str,
    value: f64,
    a: &Architecture,
) -> String {
    let parts: Vec<String> = fields.iter().map(|(k, v)| format!("{k} = {v}")).collect();
    let answer = if a.answers == archs::NUMBER {
        sprint_float(value)
    } else {
        label.to_owned()
    };
    format!("{} → {answer}", parts.join(", "))
}

/// A case's fields, none when they don't read as text.
pub(crate) fn fields_of(v: &serde_json::Value) -> HashMap<String, String> {
    let Some(o) = v.as_object() else {
        return HashMap::new();
    };
    if o.values().any(|x| !x.is_string()) {
        return HashMap::new();
    }
    o.iter()
        .map(|(k, x)| (k.clone(), x.as_str().unwrap_or("").to_owned()))
        .collect()
}

pub(crate) fn known_proto(k: &tables::KnownAnswer) -> pb::KnownAnswer {
    pb::KnownAnswer {
        id: k.id.clone(),
        r#match: fields_of(&k.match_),
        label: k.label.clone(),
        value: k.value,
        note: k.note.clone(),
        hits: k.hits,
        last_hit_time: k.last_hit_time.map(timestamp),
        create_time: Some(timestamp(k.create_time)),
    }
}

fn test_proto(q: &tables::TestQuestion) -> pb::TestQuestion {
    pb::TestQuestion {
        id: q.id.clone(),
        fields: fields_of(&q.fields),
        label: q.label.clone(),
        value: q.value,
        note: q.note.clone(),
        create_time: Some(timestamp(q.create_time)),
    }
}

/// Random picks for [`random_row`]: splitmix64 from a random seed.
pub(super) struct Pick(u64);

impl Pick {
    pub(super) fn new() -> Pick {
        let mut b = [0u8; 8];
        let _ = getrandom::fill(&mut b);
        Pick(u64::from_le_bytes(b))
    }

    /// A number from 0 to n-1.
    pub(super) fn below(&mut self, n: u64) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        (z ^ (z >> 31)) % n.max(1)
    }
}

/// The header and one row picked at random among those with an answer, each
/// cell trimmed; a broken line is skipped.
pub(super) fn random_row(
    b: &[u8],
    target: &str,
    pick: &mut Pick,
) -> (Vec<String>, Option<Vec<String>>) {
    let mut r = csv::Reader::new(b);
    r.trim_leading_space = true;
    let mut header: Option<Vec<String>> = None;
    let mut at: Option<usize> = None;
    let mut row = None;
    let mut seen: u64 = 0;
    loop {
        let rec = match r.read() {
            csv::Read::Record(rec) => rec,
            csv::Read::Broken(_) => continue,
            csv::Read::End => break,
        };
        if header.is_none() {
            let h: Vec<String> = rec.iter().map(|c| c.trim().to_owned()).collect();
            at = h.iter().position(|c| c == target);
            header = Some(h);
            continue;
        }
        if let Some(at) = at {
            if rec
                .get(at)
                .is_none_or(|c| c.chars().all(|c| c == ' ' || c == '\t'))
            {
                continue;
            }
        }
        seen += 1;
        if pick.below(seen) == 0 {
            row = Some(rec.iter().map(|c| c.trim().to_owned()).collect());
        }
    }
    (header.unwrap_or_default(), row)
}

pub(crate) fn not_found(id: &str) -> Error {
    Error::new(
        Code::NOT_FOUND,
        format!("No model with id {}.", go_quote(id)),
    )
}

pub(super) fn version_not_found(id: &str) -> Error {
    Error::new(
        Code::NOT_FOUND,
        format!("No version with id {}.", go_quote(id)),
    )
}

pub(crate) fn case_not_found(what: &str) -> Error {
    Error::new(Code::NOT_FOUND, format!("No such {what} on this model."))
}

pub(crate) fn invalid(msg: &str) -> Error {
    Error::new(Code::INVALID, msg)
}

pub(crate) fn precondition(msg: &str) -> Error {
    Error::new(auth::failed_precondition(), msg)
}

/// The paths of the methods served, for the front.
pub fn paths(svc: &grpcx::Service<ModelService>) -> Vec<String> {
    svc.methods()
        .into_iter()
        .map(|m| format!("/{}/{m}", ModelService::NAME))
        .collect()
}

pub(crate) fn endpoint<Req, Resp, F>(s: &Rc<Models>, f: F) -> Endpoint<Req, Resp>
where
    Req: 'static,
    Resp: 'static,
    F: AsyncFn(&Models, Ctx, Req) -> Result<Resp> + 'static,
{
    let s = s.clone();
    let f = Rc::new(f);
    Endpoint::new(async move |ctx: Ctx, req: Req| f(&s, ctx, req).await)
}

pub(crate) fn caller(ctx: &Ctx) -> Result<&Principal> {
    auth::principal(ctx).ok_or_else(|| Error::new(Code::UNAUTHORIZED, "Sign in to continue."))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;

    fn model(columns: serde_json::Value, labels: &[&str]) -> tables::MlModel {
        tables::MlModel {
            id: "m".into(),
            name: "Churn".into(),
            description: String::new(),
            architecture: "table-forest".into(),
            size_bytes: 10,
            sha256: String::new(),
            create_time: Utc::now(),
            update_time: Utc::now(),
            input_shape: vec![2],
            labels: labels.iter().map(|l| (*l).to_owned()).collect(),
            features: vec!["age".into(), "plan".into()],
            job_id: String::new(),
            accuracy: 0.0,
            team_id: None,
            worker_id: String::new(),
            columns,
            instructions: String::new(),
            temperature: 0.0,
            max_tokens: 0,
            on_device: false,
            version_id: String::new(),
            base_model_id: String::new(),
            trial_version_id: String::new(),
            trial_share: 0,
            trial_shadow: false,
            trial_start: None,
            new_version_share: 0,
            renew_every_seconds: 0,
            renew_use: 0,
            renew_warned_for: None,
            cutoff_label: String::new(),
            cutoff_percent: 0,
            review_below: 0,
            retrain_on_alert: false,
            piece: 0,
            shown: 0,
        }
    }

    #[test]
    fn cases_are_checked() {
        let m = model(
            serde_json::json!([{"name":"Age","kind":"number"},{"name":"plan","kind":"category"}]),
            &["no", "yes"],
        );
        let reg = Registry::default();
        let a = reg.lookup("table-forest").unwrap().clone();
        let f = HashMap::from([
            (" age ".to_owned(), " 31 ".to_owned()),
            ("plan".to_owned(), "  ".to_owned()),
        ]);
        let out = case_fields(&m, &f, "to ask").unwrap();
        assert_eq!(out, BTreeMap::from([("Age".to_owned(), "31".to_owned())]));
        let e =
            case_fields(&m, &HashMap::from([("x\"".into(), "1".into())]), "to ask").unwrap_err();
        assert_eq!(e.message, r#"Churn has no column "x\""."#);
        let e =
            case_fields(&m, &HashMap::from([("plan".into(), "".into())]), "to match").unwrap_err();
        assert_eq!(e.message, "Fill in at least one column to match.");
        assert_eq!(case_answer(&m, &a, " YES", 0.0).unwrap().0, "yes");
        let e = case_answer(&m, &a, "maybe", 0.0).unwrap_err();
        assert_eq!(e.message, "Churn answers no, yes; say one of them.");
        assert_eq!(describe_case(&out, "yes", 0.0, &a), "Age = 31 → yes");
        let many: Vec<String> = (0..12).map(|i| i.to_string()).collect();
        assert_eq!(
            join_labels(&many),
            "0, 1, 2, 3, 4, 5, 6, 7, 8, 9 and 2 more"
        );
    }

    #[test]
    fn rows_are_picked_among_those_with_an_answer() {
        let b = b"age, churned\n31, yes\n40,\n\"broken\n";
        let (h, row) = random_row(b, "churned", &mut Pick::new());
        assert_eq!(h, vec!["age", "churned"]);
        assert_eq!(row.unwrap(), vec!["31", "yes"]);
        let (_, row) = random_row(b"a,b\n", "b", &mut Pick::new());
        assert!(row.is_none());
        let mut p = Pick::new();
        let mut seen = [0u32; 3];
        for _ in 0..3000 {
            let (_, row) = random_row(b"x\n1\n2\n3\n", "", &mut p);
            seen[row.unwrap()[0].parse::<usize>().unwrap() - 1] += 1;
        }
        assert!(seen.iter().all(|&n| n > 800), "{seen:?}");
    }

    #[test]
    fn quality_weeks_count_today_and_six_days_before() {
        let now = DateTime::parse_from_rfc3339("2026-03-10T12:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let d = |day: &str, feedback, correct| tables::AnswerDay {
            model_id: "m".into(),
            day: DateTime::parse_from_rfc3339(day)
                .unwrap()
                .with_timezone(&Utc),
            answers: feedback,
            feedback,
            correct,
        };
        let w = week(
            &[
                d("2026-03-03T00:00:00Z", 100, 0),
                d("2026-03-04T00:00:00Z", 10, 5),
                d("2026-03-10T00:00:00Z", 10, 5),
            ],
            now,
        );
        assert_eq!(w.feedback, 20);
        assert!((w.accuracy() - 0.5).abs() < 1e-12);
        assert!(w.dropped(0.9));
        assert!(!w.dropped(0.6));
        assert!(!w.dropped(0.0));
    }

    #[test]
    fn language_settings_are_bounded() {
        let l = |t: f32, n: i32| pb::LanguageSettings {
            instructions: " Be brief. ".into(),
            temperature: t,
            max_tokens: n,
            api_name: String::new(),
        };
        assert_eq!(check_language(&l(0.5, 10)).unwrap().0, "Be brief.");
        assert!(check_language(&l(2.5, 10)).is_err());
        assert!(check_language(&l(f32::NAN, 10)).is_err());
        assert_eq!(
            check_language(&l(1.0, 0)).unwrap_err().message,
            "The longest answer must be between 1 and 1024 tokens."
        );
    }
}
