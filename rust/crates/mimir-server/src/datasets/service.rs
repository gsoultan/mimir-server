// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! `DatasetService`, answered as internal/api's training.go answers it:
//! listing datasets and viewing one. A dataset from a history, one an
//! order forecast made, and a photo table are still viewed by the Go
//! server, and every other dataset call is passed to it.

use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;

use kakarot::grpcx::{self, Named};
use kakarot::{Code, Ctx, Endpoint, Error, Result};
use mimir_api::mimir::v1 as pb;
use mimir_store as tables;
use serde_json::Value;
use stormbreaker::driver::postgres::AsyncPgDb;

use super::archs::{self, Shape, Trait};
use super::store::{self, Use, ORIGIN_FORECAST};
use crate::accounts::service::{timestamp, valid_id};
use crate::auth::{self, internal, Guard, Principal};
use crate::csv;
use crate::db::Database;
use crate::front::pass_to_go;
use crate::secret::SecretBox;

kakarot::grpc_service!(pub DatasetService = "mimir.v1.DatasetService");

/// What the dataset calls read from.
#[derive(Clone)]
pub struct Datasets {
    db: Database,
    secrets: Option<SecretBox>,
    /// The Go server's data directory (`-data`): its datasets/ holds each
    /// table's CSV.
    data: String,
}

impl Datasets {
    pub fn new(db: Database, secrets: Option<SecretBox>, data: String) -> Datasets {
        Datasets { db, secrets, data }
    }

    async fn db(&self) -> Result<AsyncPgDb> {
        self.db.get().await.map_err(|e| internal("database", e))
    }

    /// The service, behind `guard`.
    pub fn service(&self, guard: &Guard) -> grpcx::Service<DatasetService> {
        let s = Rc::new(self.clone());
        let svc = grpcx::Service::<DatasetService>::new(&[]);
        svc.intercept(guard.interceptor());
        svc.unary("ListDatasets", endpoint(&s, Datasets::list_datasets));
        svc.unary("GetDataset", endpoint(&s, Datasets::get_dataset));
        svc
    }

    /// Go's `datasetProto`: the dataset as the API shows it, never its
    /// connection string.
    fn proto(&self, d: &tables::Dataset, customs: &[Trait]) -> pb::Dataset {
        let columns = columns_of(&d.columns);
        let pairs: Vec<(String, String)> = columns
            .iter()
            .map(|c| (c.name.clone(), c.kind.clone()))
            .collect();
        let architectures = archs::architectures(
            &Shape {
                kind: d.kind,
                labels: &d.labels,
                columns: &pairs,
                number_target: d.number_target,
                skipped: d.skipped,
                target: &d.target,
                input_shape: &d.input_shape,
            },
            customs,
        );
        let mut out = pb::Dataset {
            id: d.id.clone(),
            name: d.name.clone(),
            kind: kind(d.kind),
            rows: d.rows,
            features: d.features.clone(),
            labels: d.labels.clone(),
            input_shape: d.input_shape.clone(),
            target: d.target.clone(),
            size_bytes: d.size_bytes,
            create_time: Some(timestamp(d.create_time)),
            architectures,
            driver: d.driver.clone(),
            query: d.source_query.clone(),
            columns,
            number_target: d.number_target,
            skipped: d.skipped,
            made_from: d.made_from.clone(),
            version_of: d.version_of.clone(),
            fixes: fixes_of(&d.fixes),
            refresh_time: d.refresh_time.map(timestamp),
            sample: sample_of(&d.sample),
            ..pb::Dataset::default()
        };
        if d.driver == "s3" {
            // The path is in storage, not a query; the keys stay here.
            out.query = String::new();
            let dsn = self
                .secrets
                .as_ref()
                .and_then(|b| b.open(&d.dsn, &format!("datasets.dsn:{}", d.id)).ok())
                .unwrap_or_default();
            let c: Value = serde_json::from_str(&dsn).unwrap_or_default();
            let s = |k: &str| c[k].as_str().unwrap_or("").to_owned();
            out.storage = Some(pb::StorageSource {
                provider: s("provider"),
                endpoint: s("endpoint"),
                bucket: s("bucket"),
                path: d.source_query.clone(),
            });
        }
        out
    }

    /// Go's `ListDatasets`: a version shows as the dataset it is a version
    /// of, and what reads it as reading that dataset, while that one is
    /// there.
    async fn list_datasets(
        &self,
        ctx: Ctx,
        _req: pb::ListDatasetsRequest,
    ) -> Result<pb::ListDatasetsResponse> {
        let p = caller(&ctx)?;
        let db = self.db().await?;
        let ds = store::list(&db, p.team()).await?;
        let usage = store::uses(&db, p.team(), None).await?;
        let customs = store::customs(&db).await?;
        let have: std::collections::HashSet<&str> = ds.iter().map(|d| d.id.as_str()).collect();
        let mut lead: HashMap<String, String> = HashMap::new();
        let mut versions: HashMap<String, i32> = HashMap::new();
        for d in &ds {
            if !d.version_of.is_empty() && have.contains(d.version_of.as_str()) {
                lead.insert(d.id.clone(), d.version_of.clone());
                *versions.entry(d.version_of.clone()).or_default() += 1;
            }
        }
        let mut res = pb::ListDatasetsResponse {
            uses: uses_proto(&lead_uses(&usage.uses, &lead)),
            ..pb::ListDatasetsResponse::default()
        };
        for d in &ds {
            if lead.contains_key(&d.id) {
                continue;
            }
            let mut dp = self.proto(d, &customs);
            dp.versions = versions.get(&d.id).copied().unwrap_or(0);
            dp.origin = store::origin(d, &usage).to_owned();
            // The examples an order forecast taught its models with are its
            // own, not lists people brought: say so, so pickers can leave
            // them out.
            if dp.origin == ORIGIN_FORECAST {
                dp.made_for = "forecast".to_owned();
            }
            res.datasets.push(dp);
        }
        Ok(res)
    }

    /// One of the caller's team's datasets, or "No such dataset.".
    async fn owned(&self, db: &AsyncPgDb, p: &Principal, id: &str) -> Result<tables::Dataset> {
        let missing = || Error::new(Code::NOT_FOUND, "No such dataset.");
        if !valid_id(id) {
            return Err(missing());
        }
        match store::get(db, id).await? {
            Some(d) if d.team_id.as_deref() == Some(p.team()) => Ok(d),
            _ => Err(missing()),
        }
    }

    /// Go's `GetDataset`, with its first rows. A dataset from a history,
    /// one an order forecast made and a photo table go to the Go server,
    /// which reads their history, queries or archive.
    async fn get_dataset(
        &self,
        ctx: Ctx,
        req: pb::GetDatasetRequest,
    ) -> Result<pb::GetDatasetResponse> {
        let p = caller(&ctx)?;
        let db = self.db().await?;
        let d = self.owned(&db, p, &req.id).await?;
        let usage = store::uses(&db, p.team(), Some(&d.id)).await?;
        let origin = store::origin(&d, &usage);
        if !d.forecast_id.is_empty() && d.version_of.is_empty() {
            return Err(pass_to_go(
                &ctx,
                "A dataset from a history isn't served here yet.",
            ));
        }
        if origin == ORIGIN_FORECAST {
            return Err(pass_to_go(
                &ctx,
                "A forecast's dataset isn't served here yet.",
            ));
        }
        if d.kind == archs::PHOTO_TABLE {
            return Err(pass_to_go(&ctx, "A photo table isn't served here yet."));
        }
        let customs = store::customs(&db).await?;
        let mut dataset = self.proto(&d, &customs);
        dataset.origin = origin.to_owned();
        let mut res = pb::GetDatasetResponse {
            uses: uses_proto(&usage.uses),
            ..pb::GetDatasetResponse::default()
        };
        let versions = store::versions(&db, &d.id).await?;
        for v in &versions {
            let vu = store::uses(&db, p.team(), Some(&v.id)).await?;
            res.versions.push(self.proto(v, &customs));
            res.version_uses.extend(uses_proto(&vu.uses));
        }
        dataset.versions = i32::try_from(versions.len()).unwrap_or(i32::MAX);
        res.dataset = Some(dataset);
        if d.kind == archs::TABLE {
            if let Some(b) = self.read(&d.id) {
                res.sample = sample(&b, 5)
                    .into_iter()
                    .map(|values| pb::Row { values })
                    .collect();
            }
        }
        Ok(res)
    }

    /// Go's `ReadDataset`: a table's CSV, else a photo ZIP.
    fn read(&self, id: &str) -> Option<Vec<u8>> {
        let dir = PathBuf::from(&self.data).join("datasets");
        std::fs::read(dir.join(format!("{id}.csv")))
            .or_else(|_| std::fs::read(dir.join(format!("{id}.zip"))))
            .ok()
    }
}

/// Go's `training.Sample`: the header and up to n rows, each cell
/// trimmed, until the first broken record.
fn sample(b: &[u8], n: usize) -> Vec<Vec<String>> {
    let mut r = csv::Reader::new(b);
    r.trim_leading_space = true;
    let mut out = Vec::new();
    while out.len() < n + 1 {
        match r.read() {
            csv::Read::Record(rec) => {
                out.push(rec.into_iter().map(|c| c.trim().to_owned()).collect());
            }
            _ => break,
        }
    }
    out
}

/// Go's `leadUses`: the uses of each version moved onto the dataset it is
/// a version of, once each.
fn lead_uses(us: &[Use], lead: &HashMap<String, String>) -> Vec<Use> {
    let mut out: Vec<Use> = Vec::with_capacity(us.len());
    let mut seen: HashMap<(String, &'static str, String), usize> = HashMap::new();
    for u in us {
        let mut u = u.clone();
        if let Some(l) = lead.get(&u.dataset_id) {
            u.dataset_id = l.clone();
        }
        let k = (u.dataset_id.clone(), u.kind, u.id.clone());
        if let Some(&i) = seen.get(&k) {
            if let Some(o) = out.get_mut(i) {
                o.busy = o.busy || u.busy;
            }
            continue;
        }
        seen.insert(k, out.len());
        out.push(u);
    }
    out
}

fn uses_proto(us: &[Use]) -> Vec<pb::DatasetUse> {
    us.iter()
        .map(|u| pb::DatasetUse {
            dataset_id: u.dataset_id.clone(),
            kind: u.kind.to_owned(),
            id: u.id.clone(),
            name: u.name.clone(),
            busy: u.busy,
        })
        .collect()
}

fn kind(k: i32) -> pb::DatasetKind {
    match k {
        1 => pb::DatasetKind::Table,
        2 => pb::DatasetKind::Mnist,
        3 => pb::DatasetKind::Photos,
        4 => pb::DatasetKind::PhotoTable,
        5 => pb::DatasetKind::Text,
        6 => pb::DatasetKind::Sounds,
        7 => pb::DatasetKind::Boxes,
        _ => pb::DatasetKind::Unspecified,
    }
}

fn str_of(v: &Value, k: &str) -> String {
    v[k].as_str().unwrap_or("").to_owned()
}

fn strs_of(v: &Value, k: &str) -> Vec<String> {
    v[k].as_array()
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

/// Go's `fromDoc[schema.Column]` and `columnsProto`.
fn columns_of(v: &Value) -> Vec<pb::Column> {
    let Some(a) = v.as_array() else {
        return Vec::new();
    };
    a.iter()
        .map(|c| pb::Column {
            name: str_of(c, "name"),
            kind: str_of(c, "kind"),
            values: strs_of(c, "values"),
            fill: c["fill"].as_f64().unwrap_or(0.0),
            min: c["min"].as_f64().unwrap_or(0.0),
            max: c["max"].as_f64().unwrap_or(0.0),
            reads: str_of(c, "reads"),
            blank: c["blank"].as_bool().unwrap_or(false),
            dims: c["dims"]
                .as_i64()
                .and_then(|n| i32::try_from(n).ok())
                .unwrap_or(0),
            when: c["when"].as_bool().unwrap_or(false),
        })
        .collect()
}

/// Go's `fromDoc[cleanup.Fix]` and `fixesProto`.
fn fixes_of(v: &Value) -> Vec<pb::DatasetFix> {
    let Some(a) = v.as_array() else {
        return Vec::new();
    };
    a.iter()
        .map(|f| pb::DatasetFix {
            kind: str_of(f, "kind"),
            column: str_of(f, "column"),
            values: strs_of(f, "values"),
            changed: f["changed"].as_i64().unwrap_or(0),
        })
        .collect()
}

/// Go's `sampleOf`: how a query's rows were picked, when they were.
fn sample_of(v: &Value) -> Option<pb::SampleReport> {
    let method = str_of(v, "method");
    if method.is_empty() {
        return None;
    }
    let n = |k: &str| v[k].as_i64().unwrap_or(0);
    Some(pb::SampleReport {
        method,
        seen: n("seen"),
        kept: n("kept"),
        groups: n("groups"),
        groups_kept: n("groups_kept"),
        who: str_of(v, "who"),
        answer: str_of(v, "answer"),
        from: str_of(v, "from"),
        capped: v["capped"].as_bool().unwrap_or(false),
        ..pb::SampleReport::default()
    })
}

/// The paths of the methods served, for the front.
pub fn paths(svc: &grpcx::Service<DatasetService>) -> Vec<String> {
    svc.methods()
        .into_iter()
        .map(|m| format!("/{}/{m}", DatasetService::NAME))
        .collect()
}

/// The methods served here for some requests only (see
/// [`crate::front::Front::partly`]).
pub fn partly() -> Vec<String> {
    vec![format!("/{}/GetDataset", DatasetService::NAME)]
}

fn endpoint<Req, Resp, F>(s: &Rc<Datasets>, f: F) -> Endpoint<Req, Resp>
where
    Req: 'static,
    Resp: 'static,
    F: AsyncFn(&Datasets, Ctx, Req) -> Result<Resp> + 'static,
{
    let s = s.clone();
    let f = Rc::new(f);
    Endpoint::new(async move |ctx: Ctx, req: Req| f(&s, ctx, req).await)
}

fn caller(ctx: &Ctx) -> Result<&Principal> {
    auth::principal(ctx).ok_or_else(|| Error::new(Code::UNAUTHORIZED, "Sign in to continue."))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn samples_as_go_takes_them() {
        let rows = sample(b"a, b\n1, x \n\n2,y\n3,\"z\"\"\"\n4,w\n5,v\n6,u\n", 5);
        assert_eq!(rows.len(), 6);
        assert_eq!(rows[0], vec!["a", "b"]);
        assert_eq!(rows[1], vec!["1", "x"]);
        assert_eq!(rows[3], vec!["3", "z\""]);
        assert_eq!(sample(b"a\nb\"c\nd\n", 5), vec![vec!["a".to_owned()]]);
    }

    #[test]
    fn versions_lend_their_uses() {
        let u = |d: &str, id: &str, busy| Use {
            dataset_id: d.into(),
            kind: "training_run",
            id: id.into(),
            name: "r".into(),
            busy,
        };
        let lead = HashMap::from([("v1".to_owned(), "d".to_owned())]);
        let out = lead_uses(
            &[
                u("d", "r1", false),
                u("v1", "r1", true),
                u("v1", "r2", false),
            ],
            &lead,
        );
        assert_eq!(out, vec![u("d", "r1", true), u("d", "r2", false)]);
    }
}
