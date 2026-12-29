// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! `ScoringService`, answered as internal/api's scorings.go answers it:
//! listing scorings, viewing one with its first results, changing how
//! often it runs again, and deleting one. Making, running and cancelling a
//! scoring stay with the Go server: each wakes or stops the Go server's
//! scoring runner, which answers the rows with the model.

use std::collections::HashMap;
use std::rc::Rc;

use kakarot::grpcx::{self, Named};
use kakarot::{Code, Ctx, Error, Result};
use mimir_api::mimir::v1 as pb;
use mimir_store as tables;
use serde_json::Value;
use stormbreaker::driver::postgres::AsyncPgDb;

use super::files::{self, Opts};
use super::models::{self, caller, endpoint, invalid, job_status};
use super::store::{self, Scoring};
use crate::accounts::service::{timestamp, valid_id, Recorder};
use crate::auth::{self, internal, Guard, Principal};
use crate::benchmarks::service::dataset_names;
use crate::connections::store as connections;
use crate::datasets::store as datasets;
use crate::db::Database;
use crate::secret::SecretBox;

kakarot::grpc_service!(pub ScoringService = "mimir.v1.ScoringService");

/// Go's `minScoringRepeat` and `maxScoringRepeat`.
pub(super) const MIN_REPEAT: i64 = 3600;
pub(super) const MAX_REPEAT: i64 = 30 * 24 * 3600;

/// Go's `scoringSample`: how many result rows GetScoring returns.
const SAMPLE: usize = 10;

/// What the scoring calls read from.
#[derive(Clone)]
pub struct Scorings {
    db: Database,
    secrets: Option<SecretBox>,
    /// The Go server's data directory: scorings/ is in it.
    pub(crate) data: String,
    pub(super) record: Recorder,
}

impl Scorings {
    pub fn new(
        db: Database,
        secrets: Option<SecretBox>,
        data: String,
        record: Recorder,
    ) -> Scorings {
        Scorings {
            db,
            secrets,
            data,
            record,
        }
    }

    pub(crate) async fn db(&self) -> Result<AsyncPgDb> {
        self.db.get().await.map_err(|e| internal("database", e))
    }

    /// The service, behind `guard`.
    pub fn service(&self, guard: &Guard) -> grpcx::Service<ScoringService> {
        let s = Rc::new(self.clone());
        let svc = grpcx::Service::<ScoringService>::new(&[]);
        svc.intercept(guard.interceptor());
        svc.unary("ListScorings", endpoint(&s, Scorings::list));
        svc.unary("GetScoring", endpoint(&s, Scorings::get));
        svc.unary("SetScoringRepeat", endpoint(&s, Scorings::set_repeat));
        svc.unary("DeleteScoring", endpoint(&s, Scorings::delete));
        svc
    }

    /// Go's `ListScorings`: only scorings of models the caller reaches.
    async fn list(
        &self,
        ctx: Ctx,
        req: pb::ListScoringsRequest,
    ) -> Result<pb::ListScoringsResponse> {
        let p = caller(&ctx)?;
        let db = self.db().await?;
        let scs = store::list(&db, self.secrets.as_ref(), p.team(), &req.model_id).await?;
        let names = model_names(&db, p).await?;
        let sets = dataset_names(&db, p.team()).await?;
        let Some(secrets) = &self.secrets else {
            return Err(internal("list connections", "no secret key"));
        };
        let conns: HashMap<String, String> = connections::list(&db, secrets, p.team())
            .await?
            .into_iter()
            .map(|c| (c.id, c.name))
            .collect();
        let mut res = pb::ListScoringsResponse::default();
        for sc in &scs {
            let Some(name) = names.get(&sc.row.model_id) else {
                continue; // a model outside the caller's access
            };
            let conn = conns
                .get(&sc.row.connection_id)
                .filter(|n| !n.is_empty())
                .map_or(sc.row.driver.as_str(), String::as_str);
            let set = sets.get(&sc.row.dataset_id).map_or("", String::as_str);
            res.scorings.push(scoring_proto(sc, name, set, conn));
        }
        Ok(res)
    }

    /// Go's `getScoring`: a scoring and its model, when the caller may see
    /// both; others read as missing.
    pub(crate) async fn owned(
        &self,
        db: &AsyncPgDb,
        p: &Principal,
        id: &str,
    ) -> Result<(Scoring, tables::MlModel)> {
        if !valid_id(id) {
            return Err(no_scoring());
        }
        let sc = match store::get(db, self.secrets.as_ref(), id).await? {
            Some(sc) if sc.row.team_id.as_deref() == Some(p.team()) => sc,
            _ => return Err(no_scoring()),
        };
        let m = models::owned(db, p, &sc.row.model_id)
            .await
            .map_err(|_| no_scoring())?;
        Ok((sc, m))
    }

    /// Go's `Service.scoringProto`: with the dataset's and connection's
    /// names, whichever team they are in.
    async fn proto(&self, db: &AsyncPgDb, sc: &Scoring, m: &tables::MlModel) -> pb::Scoring {
        let mut set = String::new();
        if !sc.row.dataset_id.is_empty() {
            if let Ok(Some(d)) = datasets::get(db, &sc.row.dataset_id).await {
                set = d.name;
            }
        }
        let conn = self
            .connection_label(db, &sc.row.connection_id, &sc.row.driver)
            .await;
        scoring_proto(sc, &m.name, &set, &conn)
    }

    /// Go's `connectionLabel`.
    async fn connection_label(&self, db: &AsyncPgDb, id: &str, driver: &str) -> String {
        if !id.is_empty() {
            if let Some(b) = &self.secrets {
                if let Ok(Some(c)) = connections::get(db, b, id).await {
                    if !c.name.is_empty() {
                        return c.name;
                    }
                }
            }
        }
        driver.to_owned()
    }

    /// The scoring as it is now, for an answer.
    pub(super) async fn again(
        &self,
        db: &AsyncPgDb,
        id: &str,
        m: &tables::MlModel,
    ) -> Result<pb::Scoring> {
        let sc = self.reread(db, id).await?;
        Ok(self.proto(db, &sc, m).await)
    }

    /// The connection a scoring reads its rows from, sealed for it.
    pub(super) fn seal(&self, dsn: &str, id: &str) -> Result<String> {
        if dsn.is_empty() {
            return Ok(String::new());
        }
        let Some(secrets) = &self.secrets else {
            return Err(internal("seal scoring dsn", "no secret key"));
        };
        secrets
            .seal(dsn, &format!("scorings.dsn:{id}"))
            .map_err(|e| internal("seal scoring dsn", e))
    }

    /// The scoring again, after a change. Go's second `GetScoring`.
    async fn reread(&self, db: &AsyncPgDb, id: &str) -> Result<Scoring> {
        store::get(db, self.secrets.as_ref(), id)
            .await?
            .ok_or_else(|| internal("get scoring", "gone"))
    }

    /// Go's `GetScoring`, with its first results.
    async fn get(&self, ctx: Ctx, req: pb::GetScoringRequest) -> Result<pb::GetScoringResponse> {
        let p = caller(&ctx)?;
        let db = self.db().await?;
        let (sc, m) = self.owned(&db, p, &req.id).await?;
        let mut res = pb::GetScoringResponse {
            scoring: Some(self.proto(&db, &sc, &m).await),
            ..pb::GetScoringResponse::default()
        };
        let opts = Opts {
            lazy: false,
            skip_broken: false,
        };
        if let Some((_, rows)) =
            files::head(&store::result_path(&self.data, &sc.row.id), SAMPLE, opts)
        {
            res.sample = rows.into_iter().map(|values| pb::Row { values }).collect();
        }
        Ok(res)
    }

    /// Go's `SetScoringRepeat`.
    async fn set_repeat(
        &self,
        ctx: Ctx,
        req: pb::SetScoringRepeatRequest,
    ) -> Result<pb::SetScoringRepeatResponse> {
        let p = caller(&ctx)?;
        let db = self.db().await?;
        let (sc, m) = self.owned(&db, p, &req.id).await?;
        let seconds = req.repeat_seconds;
        if seconds != 0 {
            if sc.row.driver.is_empty() {
                return Err(invalid(
                    "Only rows from a database or storage can be scored again on a schedule.",
                ));
            }
            if !(MIN_REPEAT..=MAX_REPEAT).contains(&seconds) {
                return Err(invalid(
                    "Score again every hour at most often, and at least every 30 days.",
                ));
            }
        }
        if !store::set_repeat(&db, &sc.row.id, seconds).await? {
            return Err(no_scoring());
        }
        let detail = if seconds > 0 {
            format!("every {}", go_duration(seconds))
        } else {
            "stopped".to_owned()
        };
        self.record
            .audit(p, "scoring.repeat", &sc.row.name, &detail)
            .await;
        let sc = self.reread(&db, &sc.row.id).await?;
        Ok(pb::SetScoringRepeatResponse {
            scoring: Some(self.proto(&db, &sc, &m).await),
        })
    }

    /// Go's `DeleteScoring`.
    async fn delete(
        &self,
        ctx: Ctx,
        req: pb::DeleteScoringRequest,
    ) -> Result<pb::DeleteScoringResponse> {
        let p = caller(&ctx)?;
        let db = self.db().await?;
        let (sc, _) = self.owned(&db, p, &req.id).await?;
        if !store::delete(&db, &self.data, &sc.row.id).await? {
            return Err(Error::new(
                auth::failed_precondition(),
                "Cancel this scoring before deleting it.",
            ));
        }
        self.record
            .audit(p, "scoring.deleted", &sc.row.name, "")
            .await;
        Ok(pb::DeleteScoringResponse::default())
    }
}

fn no_scoring() -> Error {
    Error::new(Code::NOT_FOUND, "No such scoring.")
}

/// Go's `modelNames`: the models the caller may see, by id.
async fn model_names(db: &AsyncPgDb, p: &Principal) -> Result<HashMap<String, String>> {
    Ok(models::list(db, p.team())
        .await?
        .into_iter()
        .filter(|m| p.access.allows(&m.id))
        .map(|m| (m.id, m.name))
        .collect())
}

/// Go's `time.Duration.String` for whole seconds.
pub fn go_duration(seconds: i64) -> String {
    if seconds == 0 {
        return "0s".to_owned();
    }
    let sign = if seconds < 0 { "-" } else { "" };
    let s = seconds.unsigned_abs();
    let (h, m, sec) = (s / 3600, s % 3600 / 60, s % 60);
    if h > 0 {
        format!("{sign}{h}h{m}m{sec}s")
    } else if m > 0 {
        format!("{sign}{m}m{sec}s")
    } else {
        format!("{sign}{sec}s")
    }
}

/// Go's `s3source.Parse` then the bucket: None when the DSN isn't one.
fn bucket_of(dsn: &str) -> Option<String> {
    match serde_json::from_str::<Value>(dsn).ok()? {
        Value::Null => Some(String::new()),
        Value::Object(o) => match o.get("bucket") {
            None | Some(Value::Null) => Some(String::new()),
            Some(Value::String(b)) => Some(b.clone()),
            Some(_) => None,
        },
        _ => None,
    }
}

/// Go's `scoringProto`.
fn scoring_proto(sc: &Scoring, model: &str, dataset: &str, conn: &str) -> pb::Scoring {
    let r = &sc.row;
    let mut out = pb::Scoring {
        id: r.id.clone(),
        name: r.name.clone(),
        model_id: r.model_id.clone(),
        model_name: model.to_owned(),
        dataset_id: r.dataset_id.clone(),
        status: job_status(r.status),
        error: r.error.clone(),
        rows: r.rows,
        done: r.done,
        failed: r.failed,
        columns: r.columns.clone(),
        result_bytes: r.result_bytes,
        created_by: r.created_by.clone(),
        create_time: Some(timestamp(r.create_time)),
        repeat_seconds: r.repeat_seconds,
        runs: i32::try_from(r.runs).unwrap_or(i32::MAX),
        model_version_id: r.version_id.clone(),
        start_time: r.start_time.map(timestamp),
        end_time: r.end_time.map(timestamp),
        ..pb::Scoring::default()
    };
    if r.driver == "s3" {
        out.source = "storage".to_owned();
        out.source_detail = match bucket_of(&sc.dsn) {
            Some(b) => format!("{b}/{}", r.source_query),
            None => r.source_query.clone(),
        };
    } else if !r.driver.is_empty() {
        out.source = "database".to_owned();
        out.source_detail = conn.to_owned();
    } else if !r.dataset_id.is_empty() {
        out.source = "dataset".to_owned();
        out.source_detail = if dataset.is_empty() {
            "a deleted dataset".to_owned()
        } else {
            dataset.to_owned()
        };
    } else {
        out.source = "upload".to_owned();
        out.source_detail = "an uploaded file".to_owned();
    }
    if r.repeat_seconds > 0 {
        out.next_run_time = r.next_run.map(timestamp);
    }
    out
}

/// The paths of the methods served, for the front.
pub fn paths(svc: &grpcx::Service<ScoringService>) -> Vec<String> {
    svc.methods()
        .into_iter()
        .map(|m| format!("/{}/{m}", ScoringService::NAME))
        .collect()
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn durations_read_as_go_writes_them() {
        assert_eq!(go_duration(3600), "1h0m0s");
        assert_eq!(go_duration(5430), "1h30m30s");
        assert_eq!(go_duration(30 * 24 * 3600), "720h0m0s");
        assert_eq!(go_duration(90), "1m30s");
        assert_eq!(go_duration(5), "5s");
    }

    #[test]
    fn buckets_are_read_as_go_reads_them() {
        assert_eq!(
            bucket_of(r#"{"bucket":"b","provider":"s3"}"#).as_deref(),
            Some("b")
        );
        assert_eq!(bucket_of("null").as_deref(), Some(""));
        assert_eq!(bucket_of("not json"), None);
        assert_eq!(bucket_of(r#"{"bucket":3}"#), None);
    }
}
