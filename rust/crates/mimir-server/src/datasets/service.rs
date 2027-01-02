// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! `DatasetService`: listing datasets, viewing one, paging through its rows
//! (or those a finding picks), creating, checking, profiling and fixing
//! tables, making rows up, and deleting datasets.

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use kakarot::grpcx::{self, Named};
use kakarot::{Code, Ctx, Endpoint, Error, Result};
use mimir_api::mimir::v1 as pb;
use mimir_arch::Architecture;
use mimir_store as tables;
use serde_json::Value;
use stormbreaker::driver::postgres::AsyncPgDb;

use super::archs::{self, Shape};
use super::fixes;
use super::keep::Rows;
use super::sample::memory;
use super::sources;
use super::store::{self, Use, ORIGIN_FORECAST};
use super::table::MAX_FEATURES;
use super::texts;
use crate::accounts::service::{timestamp, valid_id, Recorder};
use crate::auth::{self, internal, Guard, Principal, MODELS_WRITE};
use crate::connections::service::Connections;
use crate::csv;
use crate::db::Database;
use crate::downloads::upload::{uploader, Uploads};
use crate::models::weights::Spare;
use crate::secret::SecretBox;
use crate::{files, memguard};

kakarot::grpc_service!(pub DatasetService = "mimir.v1.DatasetService");

/// What the dataset calls read from.
#[derive(Clone)]
pub struct Datasets {
    pub(super) db: Database,
    pub(super) secrets: Option<SecretBox>,
    /// The data folder (`-data`): its datasets/ holds each
    /// table's CSV.
    pub(super) data: String,
    pub(super) record: Recorder,
    /// The saved connections a query names.
    pub(super) conns: Connections,
    /// The memory the server keeps itself within, which a sample of a big
    /// query has to fit.
    memory: memguard::Guard,
    /// The files sent ahead of the calls that name them.
    uploads: Option<Arc<Uploads>>,
}

/// How many datasets one DeleteDatasets call takes.
const MAX_DELETE: usize = 500;

/// How much of a text dataset its rows show.
const MAX_PREVIEW_TEXT: usize = 20000;

impl Datasets {
    pub fn new(
        db: Database,
        secrets: Option<SecretBox>,
        data: String,
        record: Recorder,
    ) -> Datasets {
        let conns = Connections::new(db.clone(), record.clone(), secrets.clone(), data.clone());
        Datasets {
            db,
            secrets,
            data,
            record,
            conns,
            memory: memguard::Guard::off(),
            uploads: None,
        }
    }

    /// The same, taking the files of `uploads`.
    #[must_use]
    pub fn taking(self, uploads: Arc<Uploads>) -> Datasets {
        Datasets {
            uploads: Some(uploads),
            ..self
        }
    }

    pub(super) fn uploads(&self) -> Result<&Arc<Uploads>> {
        let none = || Error::new(Code::INVALID, "Send the file with the call itself here.");
        self.uploads.as_ref().ok_or_else(none)
    }

    /// The file that the caller sent ahead as `id`.
    pub(crate) async fn sent(&self, p: &Principal, id: &str) -> Result<Rows> {
        let mut upload = self.uploads()?.take(id, &uploader(p)).await?;
        let there = Spare::at(std::mem::take(&mut upload.path));
        let file = files::examples(there.path()).await;
        Ok(Rows {
            there: Some(there),
            ..Rows::from(file.map_err(|e| internal("read upload", e))?)
        })
    }

    /// The same, to be looked at only: it stays for the call that uses it.
    pub(crate) async fn sent_to_look(&self, p: &Principal, id: &str) -> Result<Rows> {
        let path = self.uploads()?.find(id, &uploader(p)).await?;
        let file = files::examples(path).await;
        Ok(Rows::from(file.map_err(|e| internal("read upload", e))?))
    }

    /// The same, within the memory `guard` watches.
    #[must_use]
    pub fn within(self, guard: memguard::Guard) -> Datasets {
        Datasets {
            memory: guard,
            ..self
        }
    }

    /// The memory there is to learn with.
    pub(super) fn memory(&self) -> i64 {
        match self.memory.limit() {
            limit if limit > 0 => limit,
            _ => memory(),
        }
    }

    pub(super) async fn db(&self) -> Result<AsyncPgDb> {
        self.db.get().await.map_err(|e| internal("database", e))
    }

    /// The service, behind `guard`.
    pub fn service(&self, guard: &Guard) -> grpcx::Service<DatasetService> {
        let s = Rc::new(self.clone());
        let svc = grpcx::Service::<DatasetService>::new(&[]);
        svc.intercept(guard.interceptor());
        svc.unary("ListDatasets", endpoint(&s, Datasets::list_datasets));
        svc.unary("GetDataset", endpoint(&s, Datasets::get_dataset));
        svc.unary("ListDatasetRows", endpoint(&s, Datasets::list_dataset_rows));
        svc.unary("DeleteDataset", endpoint(&s, Datasets::delete_dataset));
        svc.unary("DeleteDatasets", endpoint(&s, Datasets::delete_datasets));
        svc.unary("TestQuery", endpoint(&s, Datasets::test_query));
        svc.unary("TestBucket", endpoint(&s, Datasets::test_bucket));
        svc.unary("FetchExamples", endpoint(&s, Datasets::fetch_examples));
        svc.unary("GetFetch", endpoint(&s, Datasets::get_fetch));
        svc.unary("StopFetch", endpoint(&s, Datasets::stop_fetch));
        svc.unary("ListModelData", endpoint(&s, Datasets::list_model_data));
        svc.unary("FixDataset", endpoint(&s, Datasets::fix_dataset));
        svc.unary("ListMedia", endpoint(&s, Datasets::list_media));
        svc.unary("MoveMedia", endpoint(&s, Datasets::move_media));
        svc.unary("AddMedia", endpoint(&s, Datasets::add_media));
        svc.unary("FindAlike", endpoint(&s, Datasets::find_alike));
        svc.unary("FindMisplaced", endpoint(&s, Datasets::find_misplaced));
        svc.unary("SortMedia", endpoint(&s, Datasets::sort_media));
        svc.unary("ProfileDataset", endpoint(&s, Datasets::profile_dataset));
        svc.unary("ProfileData", endpoint(&s, Datasets::profile_data));
        svc.unary("CreateDataset", endpoint(&s, Datasets::create_dataset));
        svc.unary("CheckDataset", endpoint(&s, Datasets::check_dataset));
        svc.unary("RefreshDataset", endpoint(&s, Datasets::refresh_dataset));
        svc.unary("MakeRows", endpoint(&s, Datasets::make_rows));
        svc
    }

    /// The dataset as the API shows it, never its connection string.
    pub(super) fn proto(&self, d: tables::Dataset, customs: &[Architecture]) -> pb::Dataset {
        let columns = columns_of(&d.columns);
        let architectures = learners(&d, customs);
        let storage = (d.driver == "s3").then(|| {
            // The path is in storage, not a query; the keys stay here.
            let dsn = self
                .secrets
                .as_ref()
                .and_then(|b| b.open(&d.dsn, &format!("datasets.dsn:{}", d.id)).ok())
                .unwrap_or_default();
            let c: Value = serde_json::from_str(&dsn).unwrap_or_default();
            let s = |k: &str| c[k].as_str().unwrap_or("").to_owned();
            pb::StorageSource {
                provider: s("provider"),
                endpoint: s("endpoint"),
                bucket: s("bucket"),
                path: d.source_query.clone(),
            }
        });
        pb::Dataset {
            kind: kind(d.kind),
            rows: d.rows,
            size_bytes: d.size_bytes,
            create_time: Some(timestamp(d.create_time)),
            architectures,
            query: if storage.is_some() {
                String::new()
            } else {
                d.source_query
            },
            storage,
            columns,
            number_target: d.number_target,
            skipped: d.skipped,
            fixes: fixes_of(&d.fixes),
            refresh_time: d.refresh_time.map(timestamp),
            sample: sample_of(&d.sample),
            id: d.id,
            name: d.name,
            features: d.features,
            labels: d.labels,
            input_shape: d.input_shape,
            target: d.target,
            driver: d.driver,
            made_from: d.made_from,
            version_of: d.version_of,
            ..pb::Dataset::default()
        }
    }

    /// A version shows as the dataset it is a version of, and what reads it as
    /// reading that dataset, while that one is there.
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
        for d in ds {
            if lead.contains_key(&d.id) {
                continue;
            }
            let count = versions.get(&d.id).copied().unwrap_or(0);
            let origin = store::origin(&d, &usage).to_owned();
            let mut dp = self.proto(d, &customs);
            dp.versions = count;
            dp.origin = origin;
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
    pub(crate) async fn owned(
        &self,
        db: &AsyncPgDb,
        p: &Principal,
        id: &str,
    ) -> Result<tables::Dataset> {
        let missing = || Error::new(Code::NOT_FOUND, "No such dataset.");
        if !valid_id(id) {
            return Err(missing());
        }
        match store::get(db, id).await? {
            Some(d) if d.team_id.as_deref() == Some(p.team()) => Ok(d),
            _ => Err(missing()),
        }
    }

    /// The team's datasets that are tables, for tools that read their rows;
    /// none for someone who may not read datasets.
    pub(crate) async fn tables(&self, p: &Principal) -> Result<Vec<tables::Dataset>> {
        if !p.can(MODELS_WRITE) {
            return Ok(Vec::new());
        }
        let mut all = store::list(&self.db().await?, p.team()).await?;
        all.retain(|d| is_table(d.kind));
        Ok(all)
    }

    /// One of those, with its rows as CSV below their header.
    pub(crate) async fn table(
        &self,
        p: &Principal,
        id: &str,
    ) -> Result<(tables::Dataset, Vec<u8>)> {
        if !p.can(MODELS_WRITE) {
            let msg = "Only editors can read datasets.";
            return Err(Error::new(Code::FORBIDDEN, msg));
        }
        let d = self.owned(&self.db().await?, p, id).await?;
        if !is_table(d.kind) {
            let msg = format!("{} isn't a table.", d.name);
            return Err(Error::new(auth::failed_precondition(), msg));
        }
        let rows = self.rows_of(&d).await?;
        let rows = rows.ok_or_else(|| internal("read dataset", "its file is gone"))?;
        Ok((d, rows))
    }

    /// Go's `GetDataset`, with its first rows, and for a dataset from a
    /// history or an order forecast what it was made from.
    async fn get_dataset(
        &self,
        ctx: Ctx,
        req: pb::GetDatasetRequest,
    ) -> Result<pb::GetDatasetResponse> {
        let p = caller(&ctx)?;
        let db = self.db().await?;
        let d = self.owned(&db, p, &req.id).await?;
        let versions = store::versions(&db, &d.id).await?;
        // What reads it and what reads each version are asked for at once.
        let all = std::iter::once(&d).chain(&versions);
        let ids: Vec<&str> = all.map(|d| d.id.as_str()).collect();
        let usage = store::uses(&db, p.team(), Some(&ids)).await?;
        let origin = store::origin(&d, &usage);
        let mut of: HashMap<String, Vec<Use>> = HashMap::new();
        for u in usage.uses {
            of.entry(u.dataset_id.clone()).or_default().push(u);
        }
        let uses = of.remove(&d.id).unwrap_or_default();
        let customs = store::customs(&db).await?;
        let mut dataset = self.proto(d.clone(), &customs);
        dataset.origin = origin.to_owned();
        let mut res = pb::GetDatasetResponse {
            uses: uses_proto(&uses),
            ..pb::GetDatasetResponse::default()
        };
        dataset.versions = i32::try_from(versions.len()).unwrap_or(i32::MAX);
        for v in versions {
            let read = of.remove(&v.id).unwrap_or_default();
            res.version_uses.extend(uses_proto(&read));
            res.versions.push(self.proto(v, &customs));
        }
        res.dataset = Some(dataset);
        if !d.forecast_id.is_empty() && d.version_of.is_empty() {
            sources::history_of_dataset(&db, p, &mut res, &d).await?;
            // The model it teaches is the one its newest run made, if the
            // forecast doesn't name it yet.
            if res.history_model_id.is_empty() {
                if let Some(u) = res.version_uses.iter().find(|u| u.kind == "model") {
                    res.history_model_id = u.id.clone();
                    res.history_model_name = u.name.clone();
                }
            }
        } else if origin == ORIGIN_FORECAST {
            sources::made_from_queries(&db, p, &mut res, &uses).await?;
        }
        let first = match d.kind {
            archs::TABLE => self.first_rows(&d.id, 5).await,
            // One that can't be read shows no rows.
            archs::PHOTO_TABLE => match self.rows_of(&d).await {
                Ok(Some(b)) => Some(files::work(b.len(), move || sample(&b, 5)).await),
                _ => None,
            },
            _ => None,
        };
        for values in first.unwrap_or_default() {
            res.sample.push(pb::Row { values });
        }
        Ok(res)
    }

    /// A page of a table's rows, or of those a finding picks, or the start of
    /// a text. Photos and sounds have none.
    async fn list_dataset_rows(
        &self,
        ctx: Ctx,
        req: pb::ListDatasetRowsRequest,
    ) -> Result<pb::ListDatasetRowsResponse> {
        let p = caller(&ctx)?;
        let db = self.db().await?;
        let d = self.owned(&db, p, &req.id).await?;
        let offset = usize::try_from(req.offset.max(0)).unwrap_or(0);
        let limit = if req.limit <= 0 {
            50
        } else {
            req.limit.min(200)
        };
        let limit = usize::try_from(limit).unwrap_or(50);
        let mut res = pb::ListDatasetRowsResponse::default();
        match d.kind {
            archs::TABLE | archs::PHOTO_TABLE | archs::TEXT => {}
            _ => return Ok(res), // photos and sounds have no rows to show
        }
        let Some(b) = self.rows_of(&d).await? else {
            return Err(Error::new(
                Code::NOT_FOUND,
                format!("The rows of {} are missing from the server.", d.name),
            ));
        };
        if d.kind == archs::TEXT {
            let picked = req.r#match;
            let w = self.writing(&d, b).await?;
            let (page, start) = files::work(w.bytes(), move || {
                let page = texts::examples(&w, picked.as_ref(), offset, limit)?;
                Ok::<_, Error>((page, preview_text(&w.file)))
            })
            .await?;
            (res.examples, res.total) = page;
            (res.text, res.text_cut) = start;
            return Ok(res);
        }
        let picked = req.r#match.filter(|m| !m.finding.is_empty());
        let (header, rows, total) = files::work(b.len(), move || match &picked {
            Some(m) => fixes::matched_rows(&b, m, offset, limit),
            None => Ok(page(&b, offset, limit)),
        })
        .await?;
        res.columns = header;
        res.total = i64::try_from(total).unwrap_or(i64::MAX);
        res.rows = rows.into_iter().map(|values| pb::Row { values }).collect();
        Ok(res)
    }

    async fn delete_dataset(
        &self,
        ctx: Ctx,
        req: pb::DeleteDatasetRequest,
    ) -> Result<pb::DeleteDatasetResponse> {
        let p = caller(&ctx)?;
        let db = self.db().await?;
        let d = self.owned(&db, p, &req.id).await?;
        self.delete(&db, p, &d, req.delete_runs).await?;
        Ok(pb::DeleteDatasetResponse::default())
    }

    /// Each dataset on its own, so one that can't go yet doesn't keep the
    /// others, saying which stayed and why.
    async fn delete_datasets(
        &self,
        ctx: Ctx,
        req: pb::DeleteDatasetsRequest,
    ) -> Result<pb::DeleteDatasetsResponse> {
        let p = caller(&ctx)?;
        if req.ids.is_empty() {
            return Err(Error::new(
                Code::INVALID,
                "Pick at least one dataset to delete.",
            ));
        }
        if req.ids.len() > MAX_DELETE {
            return Err(Error::new(
                Code::INVALID,
                format!("Delete at most {MAX_DELETE} datasets at once."),
            ));
        }
        let db = self.db().await?;
        let mut res = pb::DeleteDatasetsResponse::default();
        let mut seen = std::collections::HashSet::new();
        for id in &req.ids {
            if !seen.insert(id.as_str()) {
                continue;
            }
            let (name, done) = match self.owned(&db, p, id).await {
                Ok(d) => {
                    let done = self.delete(&db, p, &d, req.delete_runs).await;
                    (d.name, done)
                }
                Err(e) => (String::new(), Err(e)),
            };
            match done {
                Ok(()) => res.deleted_ids.push(id.clone()),
                // Every failure is reported, a server one too, so the
                // datasets already deleted are still listed as deleted.
                Err(e) => res.failed.push(pb::DatasetDeleteFailure {
                    id: id.clone(),
                    name,
                    reason: e.message,
                }),
            }
        }
        Ok(res)
    }

    /// D's versions, then d, with their training runs when `with_runs` is set,
    /// recorded in the audit log.
    async fn delete(
        &self,
        db: &AsyncPgDb,
        p: &Principal,
        d: &tables::Dataset,
        with_runs: bool,
    ) -> Result<()> {
        let mut runs = 0;
        for v in store::versions(db, &d.id).await? {
            match self.delete_one(db, &v.id, with_runs).await {
                Err(e) if e.is(Code::NOT_FOUND) => continue, // gone since the list was read
                r => runs += r?,
            }
        }
        runs += self.delete_one(db, &d.id, with_runs).await?;
        let detail = if runs > 0 {
            format!("with {runs} training runs")
        } else {
            String::new()
        };
        self.record
            .audit(p, "dataset.delete", &d.name, &detail)
            .await;
        Ok(())
    }

    /// One dataset, and its runs when `with_runs` is set; how many runs went.
    async fn delete_one(&self, db: &AsyncPgDb, id: &str, with_runs: bool) -> Result<usize> {
        let (db, data, id) = (db.clone(), self.data.clone(), id.to_owned());
        let done = files::to_its_end(0, async move {
            if with_runs {
                store::delete_with_runs(&db, &data, &id).await
            } else {
                store::delete(&db, &data, &id).await
            }
        });
        match done.await? {
            store::Delete::Done(n) => Ok(n),
            store::Delete::Missing => Err(Error::new(Code::NOT_FOUND, "No such dataset.")),
            store::Delete::InUse if with_runs => Err(Error::new(
                auth::failed_precondition(),
                "A training run is still learning from these examples, or an order forecast's latest teaching needs them. Try again once it is done.",
            )),
            store::Delete::InUse => Err(Error::new(
                auth::failed_precondition(),
                "Training runs still use these examples. Delete those runs first.",
            )),
        }
    }

    /// [`sample`] of a table's file, reading only its start when the rows
    /// are all in it.
    async fn first_rows(&self, id: &str, n: usize) -> Option<Vec<Vec<String>>> {
        if let Ok(start) = files::start(self.table_path(id), files::SMALL).await {
            // One record more than asked for shows that the last one asked
            // for isn't cut short.
            let mut rows = sample(&start, n + 1);
            if rows.len() == n + 2 {
                rows.truncate(n + 1);
                return Some(rows);
            }
        }
        let b = files::table(&self.data, id).await.ok()?;
        Some(files::work(b.len(), move || sample(&b, n)).await)
    }
}

/// Whether a dataset of `kind` is a table, with photos or without.
fn is_table(kind: i32) -> bool {
    matches!(kind, archs::TABLE | archs::PHOTO_TABLE)
}

/// The names of the model types that can learn from `d`.
pub fn learners(d: &tables::Dataset, customs: &[Architecture]) -> Vec<String> {
    let columns = columns_of(&d.columns);
    let pairs: Vec<(&str, &str)> = columns
        .iter()
        .map(|c| (c.name.as_str(), c.kind.as_str()))
        .collect();
    let shape = Shape {
        kind: d.kind,
        labels: &d.labels,
        columns: &pairs,
        number_target: d.number_target,
        skipped: d.skipped,
        target: &d.target,
        input_shape: &d.input_shape,
    };
    archs::architectures(&shape, customs)
}

/// The most cells of a row that are kept to be shown, one more than a table
/// may have: a line of nothing but commas has as many as it has bytes, and each
/// one kept takes many times that.
pub(super) const MOST_CELLS: usize = MAX_FEATURES + 2;

/// The header and up to n rows, each cell trimmed, until the first broken
/// record.
pub(super) fn sample(b: &[u8], n: usize) -> Vec<Vec<String>> {
    let mut r = csv::Reader::new(b);
    r.trim_leading_space = true;
    let mut out = Vec::new();
    while out.len() < n + 1 {
        match r.read_most(MOST_CELLS) {
            csv::Read::Record(rec) => {
                out.push(rec.into_iter().map(|c| c.trim().to_owned()).collect());
            }
            _ => break,
        }
    }
    out
}

/// The header and the rows from offset, at most limit of them, each cell
/// trimmed, and how many rows there are; a broken record is skipped.
pub(super) fn page(
    b: &[u8],
    offset: usize,
    limit: usize,
) -> (Vec<String>, Vec<Vec<String>>, usize) {
    let mut r = csv::Reader::new(b);
    r.trim_leading_space = true;
    let mut header: Option<Vec<String>> = None;
    let mut rows = Vec::new();
    let mut total = 0;
    loop {
        // Only the page is kept; the other rows are read to be counted.
        let kept = header.is_none() || total >= offset && rows.len() < limit;
        let mut cells = Vec::new();
        let step = r.read_each(|i, v| {
            if kept && i < MOST_CELLS {
                cells.push(v.trim().to_owned());
            }
        });
        match step {
            csv::Step::Record => {}
            csv::Step::Broken(_) => continue,
            csv::Step::End => break,
        }
        if header.is_none() {
            header = Some(cells);
            continue;
        }
        if kept {
            rows.push(cells);
        }
        total += 1;
    }
    (header.unwrap_or_default(), rows, total)
}

/// The start of a text dataset, cut at [`MAX_PREVIEW_TEXT`] bytes back to
/// whole characters, and whether it was cut.
fn preview_text(b: &[u8]) -> (String, bool) {
    if b.len() <= MAX_PREVIEW_TEXT {
        return (String::from_utf8_lossy(b).into_owned(), false);
    }
    let head = b.get(..MAX_PREVIEW_TEXT).unwrap_or(b);
    let good = match std::str::from_utf8(head) {
        Ok(s) => s,
        // Go drops bytes from the end until what is left reads whole.
        Err(e) => std::str::from_utf8(head.get(..e.valid_up_to()).unwrap_or(&[])).unwrap_or(""),
    };
    (good.to_owned(), true)
}

/// The uses of each version moved onto the dataset it is a version of, once
/// each.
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

/// How a query's rows were picked, when they were.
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

pub(super) fn endpoint<Req, Resp, F>(s: &Rc<Datasets>, f: F) -> Endpoint<Req, Resp>
where
    Req: 'static,
    Resp: 'static,
    F: AsyncFn(&Datasets, Ctx, Req) -> Result<Resp> + 'static,
{
    let s = s.clone();
    let f = Rc::new(f);
    Endpoint::new(async move |ctx: Ctx, req: Req| f(&s, ctx, req).await)
}

pub(super) fn caller(ctx: &Ctx) -> Result<&Principal> {
    auth::principal(ctx).ok_or_else(|| Error::new(Code::UNAUTHORIZED, "Sign in to continue."))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn samples() {
        let rows = sample(b"a, b\n1, x \n\n2,y\n3,\"z\"\"\"\n4,w\n5,v\n6,u\n", 5);
        assert_eq!(rows.len(), 6);
        assert_eq!(rows[0], vec!["a", "b"]);
        assert_eq!(rows[1], vec!["1", "x"]);
        assert_eq!(rows[3], vec!["3", "z\""]);
        assert_eq!(sample(b"a\nb\"c\nd\n", 5), vec![vec!["a".to_owned()]]);
    }

    #[test]
    fn pages() {
        let (h, rows, total) = page(b"a, b\n1,x\n\"broken\n", 0, 5);
        assert_eq!(h, vec!["a", "b"]);
        assert_eq!(rows, vec![vec!["1", "x"]]);
        assert_eq!(total, 1);
        let (_, rows, total) = page(b"a\n1\n2\n3\n4\n", 1, 2);
        assert_eq!(rows, vec![vec!["2"], vec!["3"]]);
        assert_eq!(total, 4);
        let (_, rows, _) = page(b"a\n1\n", 9, 2);
        assert!(rows.is_empty());
    }

    #[test]
    fn text_is_cut_on_whole_characters() {
        let mut b = vec![b'x'; MAX_PREVIEW_TEXT - 1];
        b.extend("é and more".as_bytes());
        let (t, cut) = preview_text(&b);
        assert!(cut);
        assert_eq!(t.len(), MAX_PREVIEW_TEXT - 1);
        assert_eq!(preview_text(b"short"), ("short".to_owned(), false));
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
