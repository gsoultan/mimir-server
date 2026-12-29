// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The calls that add, replace and delete whole models, and describe model
//! types, answered as internal/api's api.go, versions.go and
//! architectures.go answer them. They change what the process that answers
//! with the models has loaded, so they are for the server that does.

use std::rc::Rc;
use std::sync::Arc;

use kakarot::grpcx;
use kakarot::{Ctx, Endpoint, Result};
use mimir_api::mimir::v1 as pb;

use super::archs;
use super::create::{self, Intake, Source};
use super::event::{self, Json};
use super::keep::{self, NewModel};
use super::proto::{self, model_proto};
use super::service::{
    caller, clean_description, invalid, not_found, precondition, version_not_found, ModelService,
    Models,
};
use super::weights::Spare;
use super::{architectures, store};
use crate::accounts::service::{clean_name, valid_id};
use crate::asking::{self, Engine};
use crate::downloads::upload::{uploader, Uploads};
use crate::files::aside;
use crate::text::go_quote;
use crate::workers::Workers;

/// What these calls work with.
#[derive(Clone)]
pub struct Upkeep {
    pub models: Models,
    pub engine: Engine,
    pub workers: Workers,
    pub uploads: Arc<Uploads>,
    pub intake: Arc<Intake>,
}

/// What the caches know a model's version on trial by. Go's `trialKey`.
pub fn trial_key(id: &str) -> String {
    format!("{id}/trial")
}

fn endpoint<Req, Resp, F>(s: &Rc<Upkeep>, f: F) -> Endpoint<Req, Resp>
where
    Req: 'static,
    Resp: 'static,
    F: AsyncFn(&Upkeep, Ctx, Req) -> Result<Resp> + 'static,
{
    let s = s.clone();
    let f = Rc::new(f);
    Endpoint::new(async move |ctx: Ctx, req: Req| f(&s, ctx, req).await)
}

/// A shape as a row keeps it.
fn stored(shape: &[usize]) -> Vec<i64> {
    let size = |&d| i64::try_from(d).unwrap_or(i64::MAX);
    shape.iter().map(size).collect()
}

impl Upkeep {
    /// Adds the calls to `svc`.
    pub fn add_calls(&self, svc: &grpcx::Service<ModelService>) {
        let s = Rc::new(self.clone());
        svc.unary("CreateModel", endpoint(&s, Upkeep::create_model));
        svc.unary("DeleteModel", endpoint(&s, Upkeep::delete_model));
        svc.unary("UseModelVersion", endpoint(&s, Upkeep::use_model_version));
        svc.unary("SaveArchitecture", endpoint(&s, Upkeep::save_architecture));
        svc.unary(
            "DeleteArchitecture",
            endpoint(&s, Upkeep::delete_architecture),
        );
    }

    /// Lets go of a model whose weights are going: the copies loaded here
    /// and on workers, and those of the version it tries.
    fn forget(&self, id: &str) {
        self.engine.forget(id);
        self.engine.forget(&trial_key(id));
    }

    /// The file a request brings, inside it or sent ahead.
    fn source(&self, owner: &str, req: &mut pb::CreateModelRequest) -> Result<Source> {
        let weights = std::mem::take(&mut req.weights);
        if req.upload.is_empty() {
            if weights.is_empty() {
                return Err(invalid("The model file is empty."));
            }
            return Ok(Source::Sent(weights));
        }
        if !weights.is_empty() {
            return Err(invalid("Send the model file or an upload, not both."));
        }
        match self.uploads.take(&req.upload, owner) {
            Some(mut u) => Ok(Source::Ahead(Spare::at(std::mem::take(&mut u.path)))),
            None => Err(invalid("That upload isn't here any more: an upload can be used once, within an hour of sending it. Send the file again.")),
        }
    }

    /// Go's `CreateModel`: a model from a file, once it is known to run.
    async fn create_model(
        &self,
        ctx: Ctx,
        mut req: pb::CreateModelRequest,
    ) -> Result<pb::CreateModelResponse> {
        let p = caller(&ctx)?;
        let name = clean_name("model", &req.name)?;
        let description = clean_description(&req.description)?;
        let db = self.models.db().await?;
        let Some(kind) = asking::kind(&db, &req.architecture).await? else {
            return Err(invalid(&format!(
                "Unknown model type {}. Pick one from the list of model types.",
                go_quote(&req.architecture)
            )));
        };
        if !kind.fixed() && !kind.file && !kind.custom {
            return Err(invalid(&format!(
                "{} models are taught from a dataset here rather than uploaded. Choose Teach a new model.",
                kind.title
            )));
        }
        let source = self.source(&uploader(p), &mut req)?;
        let taken = {
            let _turn = self.intake.turn.take().await;
            let (data, intake) = (self.models.data.clone(), self.intake.clone());
            aside(move || create::take(&data, &intake.rules, &kind, source)).await?
        };
        let mut new = NewModel {
            name,
            description,
            architecture: taken.kind.name.clone(),
            team_id: p.team().to_owned(),
            input_shape: stored(&taken.spec.input_shape),
            labels: taken.spec.labels,
            ..NewModel::default()
        };
        if taken.kind.custom {
            // Only its own code can read the weights: whoever uploads them
            // says what the model reads and answers.
            architectures::fill(&mut new, &taken.kind, req.input_shape, req.labels)?;
        }
        let m = keep::create(&db, &self.models.data, new, taken.weights).await?;
        self.models
            .record
            .audit(p, "model.create", &m.name, &taken.detail)
            .await;
        event::emit(&db, p, "model.created", event::model_event(&m, p)).await;
        self.workers.warm_model(&m.id);
        let reg = store::registry(&db).await?;
        Ok(pb::CreateModelResponse {
            model: Some(model_proto(&m, &reg)),
        })
    }

    /// Go's `DeleteModel`: a model with its versions and everything that
    /// is only about it.
    async fn delete_model(
        &self,
        ctx: Ctx,
        req: pb::DeleteModelRequest,
    ) -> Result<pb::DeleteModelResponse> {
        let p = caller(&ctx)?;
        let db = self.models.db().await?;
        let m = self.models.get(&db, p, &req.id).await?;
        // A fine-tune runs on its base model, so the base stays while it
        // has any.
        if let Some(tune) = keep::fine_tunes(&db, &m.id).await?.first() {
            return Err(precondition(&format!(
                "{} has fine-tunes that run on it, such as {}. Delete them first.",
                m.name, tune.name
            )));
        }
        self.drop_model(&db, &m.id).await?;
        self.models
            .record
            .audit(p, "model.delete", &m.name, "")
            .await;
        event::emit(&db, p, "model.deleted", event::model_event(&m, p)).await;
        Ok(pb::DeleteModelResponse::default())
    }

    /// Deletes a model and lets every copy of it go, for calls that delete
    /// a model with something else, such as a forecast's.
    pub async fn drop_model(
        &self,
        db: &stormbreaker::driver::postgres::AsyncPgDb,
        id: &str,
    ) -> Result<()> {
        let gone = keep::delete(db, &self.models.data, id).await;
        // After it is gone, so that a question asked meanwhile can't load
        // it again; and also when deleting failed half way.
        self.forget(id);
        if gone? {
            Ok(())
        } else {
            Err(not_found(id))
        }
    }

    /// Go's `UseModelVersion`: the model answers with another of its
    /// versions.
    async fn use_model_version(
        &self,
        ctx: Ctx,
        req: pb::UseModelVersionRequest,
    ) -> Result<pb::UseModelVersionResponse> {
        let p = caller(&ctx)?;
        let db = self.models.db().await?;
        let old = self.models.get(&db, p, &req.model_id).await?;
        let vid = req.version_id.as_str();
        if !valid_id(vid) {
            return Err(version_not_found(vid));
        }
        let Some(v) = store::version(&db, &old.id, vid).await? else {
            return Err(version_not_found(vid));
        };
        let reg = store::registry(&db).await?;
        if v.id == old.version_id {
            return Ok(pb::UseModelVersionResponse {
                model: Some(model_proto(&old, &reg)),
            });
        }
        let Some(m) = keep::use_version(&db, &self.models.data, &v).await? else {
            return Err(not_found(&old.id));
        };
        if proto::trial_on(&old) {
            // Putting a version live ended the trial.
            self.engine.forget(&trial_key(&old.id));
        }
        // Workers and the cache load weights by version, so the next
        // question gets these; warming them now spares it the wait.
        self.workers.warm_model(&m.id);
        let detail = format!("now answers with version {}", v.number);
        self.models
            .record
            .audit(p, "model.version", &m.name, &detail)
            .await;
        let mut data = event::model_event(&m, p);
        data.push((
            "version",
            Json::map(vec![
                ("id", Json::str(&v.id)),
                ("number", Json::Int(i64::from(v.number))),
            ]),
        ));
        event::emit(&db, p, "model.updated", data).await;
        Ok(pb::UseModelVersionResponse {
            model: Some(model_proto(&m, &reg)),
        })
    }

    /// Go's `SaveArchitecture`: describes a model type written in
    /// someone's own code, or changes how it is described.
    async fn save_architecture(
        &self,
        ctx: Ctx,
        req: pb::SaveArchitectureRequest,
    ) -> Result<pb::SaveArchitectureResponse> {
        let p = caller(&ctx)?;
        let db = self.models.db().await?;
        let a = architectures::save(&db, p, &req).await?;
        let detail = format!("reads {}, answers {}", a.input, a.output);
        self.models
            .record
            .audit(p, "architecture.save", &a.name, &detail)
            .await;
        Ok(pb::SaveArchitectureResponse {
            architecture: Some(archs::proto(&archs::custom(&a))),
        })
    }

    /// Go's `DeleteArchitecture`: a described model type no model has.
    async fn delete_architecture(
        &self,
        ctx: Ctx,
        req: pb::DeleteArchitectureRequest,
    ) -> Result<pb::DeleteArchitectureResponse> {
        let p = caller(&ctx)?;
        let db = self.models.db().await?;
        let a = architectures::delete(&db, p, &req.name).await?;
        self.models
            .record
            .audit(p, "architecture.delete", &a.name, "")
            .await;
        Ok(pb::DeleteArchitectureResponse::default())
    }
}
