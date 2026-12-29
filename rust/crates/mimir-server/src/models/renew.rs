// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Newer example files for a model, as internal/api's renew.go answers
//! for them: `DatasetService`'s ListExampleFiles and SetRenewal, and what
//! SetRetrainOnAlert asks of a model. [`crate::again`] teaches a model from
//! a newer file.

use std::collections::HashMap;
use std::rc::Rc;

use chrono::Utc;
use kakarot::grpcx;
use kakarot::{Ctx, Result};
use mimir_api::mimir::v1 as pb;
use mimir_store as tables;
use stormbreaker::driver::postgres::AsyncPgDb;

use super::archs::{self, Registry};
use super::gofmt::duration_secs;
use super::proto::{self, model_proto};
use super::service::{caller, endpoint, invalid, not_found, precondition, Models};
use super::store;
use crate::auth::{DATABASE_QUERY, MODELS_WRITE};
use crate::datasets::archs::{BOXES, MNIST, PHOTOS, PHOTO_TABLE, SOUNDS, TABLE, TEXT};
use crate::datasets::service::DatasetService;
use crate::datasets::store::FORECAST_TAUGHT;

/// Go's `historyTaught`: the description of a model a history taught.
const HISTORY_TAUGHT: &str = "Taught from a history; a solution asks it by id.";

/// Go's `fromOrdersTaught`.
const FROM_ORDERS_TAUGHT: &str = "Taught from orders; a solution asks it by customer_id.";

/// Go's `s3source.Driver`.
const STORAGE: &str = "s3";

/// Go's `MinRenewEvery` and `store.MaxRenewEvery`, in seconds.
const MIN_RENEW_EVERY: i64 = 24 * 3600;
const MAX_RENEW_EVERY: i64 = 366 * 24 * 3600;

/// Go's `fileUseNames`.
const FILE_USES: [&str; 3] = ["ask", "replace", "add"];

/// Go's `renewSource`: where a model's examples come from.
pub(crate) struct Source {
    /// The run that made the version answering now.
    pub(crate) job: tables::TrainingJob,
    /// The run that taught the model's first version.
    pub(crate) root: tables::TrainingJob,
    pub(crate) data: tables::Dataset,
}

/// Go's `source`: how a model's examples arrive.
fn source(d: &tables::Dataset) -> &'static str {
    if d.driver == STORAGE {
        "storage"
    } else if !d.driver.is_empty() {
        "database"
    } else {
        "upload"
    }
}

/// Go's `kindWord`.
pub(crate) fn kind_word(k: i32) -> &'static str {
    match k {
        PHOTOS | PHOTO_TABLE | BOXES => "photos",
        SOUNDS => "sounds",
        _ => "a table",
    }
}

fn dataset_kind(k: i32) -> pb::DatasetKind {
    pb::DatasetKind::from_number(k).unwrap_or_default()
}

impl Models {
    /// Go's `renewable`: where a model's examples come from, and why a
    /// newer file can't renew them (Go's FailedPrecondition), when it
    /// can't. A server failure is the error.
    pub(crate) async fn renewable(
        &self,
        db: &AsyncPgDb,
        m: &tables::MlModel,
        reg: &Registry,
    ) -> Result<(Option<Source>, Option<String>)> {
        let no = |why: &str| Ok((None, Some(why.to_owned())));
        let a = reg.lookup(&m.architecture);
        if m.job_id.is_empty() {
            return no(
                "This model was uploaded as a file, not taught here, so it has no examples to renew. Teach a model from your file instead.",
            );
        }
        let Some(a) = a else {
            return no("This model's type isn't available on this server.");
        };
        if a.answers == archs::WRITTEN {
            return no(
                "A language model keeps learning when you fine-tune it again. Use Fine-tune it on the model's page.",
            );
        }
        if m.description == HISTORY_TAUGHT {
            return no(
                "This model was taught from a history. It learns again through its own page: teach it again there, or let it read its database every week.",
            );
        }
        if m.description.starts_with(FORECAST_TAUGHT) || m.description == FROM_ORDERS_TAUGHT {
            return no(
                "A sales forecast taught this model from its orders and visits. It learns again through the forecast: give the forecast newer orders, or let it read them from its database every week.",
            );
        }
        let Some(j) = store::job(db, &m.job_id).await? else {
            return no(
                "The run that taught this model was deleted, so the examples it learned from are unknown. Teach a new model from the file instead.",
            );
        };
        let mut root = j.clone();
        if !j.parent_id.is_empty() {
            if let Ok(Some(p)) = store::job(db, &j.parent_id).await {
                root = p;
            }
        }
        let mut id = j.dataset_id.clone();
        if let Ok(files) = store::example_files(db, &m.id, 1).await {
            if let Some(f) = files.first() {
                id = f.dataset_id.clone();
            }
        }
        let mut d = crate::datasets::store::get(db, &id).await?;
        if d.is_none() && id != j.dataset_id {
            d = crate::datasets::store::get(db, &j.dataset_id).await?;
        }
        if let Some(cur) = d.as_ref().filter(|d| !d.driver.is_empty()) {
            if let Ok(passes) = store::passes_of(db, &m.id).await {
                if let Some(p) = passes.first().filter(|p| p.dataset_id != cur.id) {
                    if let Ok(Some(nd)) = crate::datasets::store::get(db, &p.dataset_id).await {
                        if !nd.driver.is_empty() {
                            d = Some(nd);
                        }
                    }
                }
            }
        }
        let Some(d) = d else {
            return no(
                "The examples this model learned from were deleted. Teach a new model from the file instead.",
            );
        };
        let (driver, kind) = (d.driver.clone(), d.kind);
        let src = Some(Source {
            job: j,
            root,
            data: d,
        });
        if driver == STORAGE {
            return Ok((
                src,
                Some("This model reads its examples from storage and fetches them again by itself. Change how often on its run page.".to_owned()),
            ));
        }
        if !driver.is_empty() {
            return Ok((
                src,
                Some("This model reads its examples from a database and fetches new rows by itself. Change how often on its run page.".to_owned()),
            ));
        }
        if kind == MNIST {
            return no(
                "This model learned from the built-in handwritten digits, which don't change.",
            );
        }
        if kind == TEXT {
            return no(
                "A language model keeps learning when you fine-tune it again. Use Fine-tune it on the model's page.",
            );
        }
        Ok((src, None))
    }

    /// Go's `retrainable`: why a model can't be taught again on its own
    /// when an alert fires.
    pub(super) async fn retrainable(
        &self,
        db: &AsyncPgDb,
        m: &tables::MlModel,
        reg: &Registry,
    ) -> Option<String> {
        match self.renewable(db, m, reg).await {
            Ok((src, None)) => {
                let kind = src.map_or(0, |src| src.data.kind);
                if kind == TABLE {
                    None
                } else {
                    Some(format!(
                        "{} learned from {}, so only a newer file can teach it again. Upload one when it's ready.",
                        m.name,
                        kind_word(kind)
                    ))
                }
            }
            Ok((Some(src), Some(_))) if !src.data.driver.is_empty() => None,
            Ok((_, Some(why))) => Some(why),
            Err(e) => Some(e.message),
        }
    }

    /// Go's `ListExampleFiles`: the files a model learned from, newest
    /// first, its first run's examples last, and when a newer one is due.
    async fn list_example_files(
        &self,
        ctx: Ctx,
        req: pb::ListExampleFilesRequest,
    ) -> Result<pb::ListExampleFilesResponse> {
        let p = caller(&ctx)?;
        let db = self.db().await?;
        let m = self.get(&db, p, &req.model_id).await?;
        let reg = store::registry(&db).await?;
        let mut res = pb::ListExampleFilesResponse {
            renewable: true,
            ..pb::ListExampleFilesResponse::default()
        };
        let (src, why) = self.renewable(&db, &m, &reg).await?;
        if let Some(why) = why {
            res.renewable = false;
            res.reason = why;
        }
        if let Some(d) = src.as_ref().map(|src| &src.data) {
            res.source = source(d).to_owned();
            res.kind = dataset_kind(d.kind);
            if !d.driver.is_empty() && p.can(DATABASE_QUERY) && p.can(MODELS_WRITE) {
                res.query = d.source_query.clone();
                res.connection_id = d.connection_id.clone();
                res.answer_column = d.target.clone();
            }
        }
        let Some(Source { root, .. }) = src else {
            return Ok(res);
        };
        let files = store::example_files(&db, &m.id, 50).await?;
        // Go reads which version is live from the model as it was before
        // listing its versions kept an older model's first one.
        let (_, versions) = self.versions_of(&db, &m).await?;
        let mut by_job: HashMap<&str, &tables::ModelVersion> = HashMap::new();
        for v in &versions {
            by_job.insert(v.job_id.as_str(), v);
        }
        for f in &files {
            let mut fp =
                proto::file_proto(f, by_job.get(f.job_id.as_str()).copied(), &m.version_id);
            if let Ok(Some(j)) = store::job(&db, &f.job_id).await {
                fp.job_status = pb::JobStatus::from_number(j.status).unwrap_or_default();
                fp.note = j.note;
            }
            res.files.push(fp);
        }
        let mut first = pb::ExampleFile {
            rows: root.trained_rows,
            created_by: root.created_by.clone(),
            create_time: Some(crate::accounts::service::timestamp(root.create_time)),
            job_id: root.id.clone(),
            job_status: pb::JobStatus::from_number(root.status).unwrap_or_default(),
            ..pb::ExampleFile::default()
        };
        if let Ok(Some(d)) = crate::datasets::store::get(&db, &root.dataset_id).await {
            first.file_name = d.name;
            if first.rows == 0 && files.is_empty() {
                first.rows = d.rows;
            }
        }
        if let Some(v) = by_job.get(root.id.as_str()) {
            first.version_number = v.number;
            first.live = v.id == m.version_id;
            first.accuracy = v.accuracy;
        }
        res.files.push(first);
        let last = files.first().map_or(root.create_time, |f| f.create_time);
        res.renewal = Some(proto::renewal_proto(&m, Some(last), Utc::now()));
        Ok(res)
    }

    /// Go's `SetRenewal`: how often a newer file is expected, and how its
    /// rows join the examples.
    async fn set_renewal(
        &self,
        ctx: Ctx,
        req: pb::SetRenewalRequest,
    ) -> Result<pb::SetRenewalResponse> {
        let p = caller(&ctx)?;
        let db = self.db().await?;
        let m = self.get(&db, p, &req.model_id).await?;
        let every = req.every_seconds;
        let use_ = req.r#use.number();
        if every < 0 || (every > 0 && every < MIN_RENEW_EVERY) || every > MAX_RENEW_EVERY {
            return Err(invalid(
                "Expect a newer file at most once a day, and at least once a year.",
            ));
        }
        let Some(use_name) = usize::try_from(use_).ok().and_then(|u| FILE_USES.get(u)) else {
            return Err(invalid(
                "Choose to ask each time, replace the examples or add to them.",
            ));
        };
        let reg = store::registry(&db).await?;
        if let (_, Some(why)) = self.renewable(&db, &m, &reg).await? {
            return Err(precondition(&why));
        }
        let sets = vec![
            tables::MlModel::RENEW_EVERY_SECONDS.set(every),
            tables::MlModel::RENEW_USE.set(use_),
            tables::MlModel::RENEW_WARNED_FOR.set(None::<chrono::DateTime<Utc>>),
        ];
        let Some(m) = store::set_model(&db, &m.id, sets).await? else {
            return Err(not_found(&m.id));
        };
        let detail = if every > 0 {
            format!("every {}", duration_secs(every))
        } else {
            "no set time".to_owned()
        };
        self.record
            .audit(
                p,
                "model.renewal",
                &m.name,
                &format!("{detail}, {use_name}"),
            )
            .await;
        Ok(pb::SetRenewalResponse {
            model: Some(model_proto(&m, &reg)),
        })
    }

    /// Adds ListExampleFiles and SetRenewal to the dataset calls served
    /// here: one service object answers each service name.
    pub fn add_dataset_calls(&self, svc: &grpcx::Service<DatasetService>) {
        let s = Rc::new(self.clone());
        svc.unary("ListExampleFiles", endpoint(&s, Models::list_example_files));
        svc.unary("SetRenewal", endpoint(&s, Models::set_renewal));
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn words_as_go_writes_them() {
        assert_eq!(kind_word(PHOTO_TABLE), "photos");
        assert_eq!(kind_word(SOUNDS), "sounds");
        assert_eq!(kind_word(TABLE), "a table");
    }
}
