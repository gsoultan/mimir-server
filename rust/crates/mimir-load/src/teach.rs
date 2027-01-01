// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Training all through the load: runs started as others end, jobs that
//! keep learning from a database table, and the models they make.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashSet};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use kinetio::time::sleep;
use kinetio_http::client::Client;
use mimir_api::mimir::v1 as api;
use mimir_data::gorand::Rand;

use crate::call::{Caller, Failed};
use crate::config::Config;
use crate::prepare::{stamp, table};
use crate::say::lock;

/// The models runs made during the load.
#[derive(Default)]
pub struct Pool(Mutex<Models>);

#[derive(Default)]
struct Models {
    all: Vec<api::Model>,
    /// Never deleted: the keep-learning models, taught again in place.
    kept: HashSet<String>,
}

impl Pool {
    fn add(&self, m: api::Model, keep: bool) {
        let mut now = lock(&self.0);
        if now.all.iter().any(|o| o.id == m.id) {
            return;
        }
        if keep {
            now.kept.insert(m.id.clone());
        }
        now.all.push(m);
    }

    pub fn pick(&self, r: &mut Rand) -> Option<api::Model> {
        let now = lock(&self.0);
        match now.all.len() {
            0 => None,
            n => now.all.get(r.int_n(n)).cloned(),
        }
    }

    /// Takes the oldest models beyond limit, those that keep learning
    /// aside, out of the pool, and gives them for deleting.
    fn trim(&self, limit: usize) -> Vec<api::Model> {
        let mut now = lock(&self.0);
        let Models { all, kept } = &mut *now;
        let others = all.iter().filter(|m| !kept.contains(&m.id)).count();
        let mut over = others.saturating_sub(limit);
        all.extract_if(.., |m| {
            let go = over > 0 && !kept.contains(&m.id);
            over -= usize::from(go);
            go
        })
        .collect()
    }
}

/// How the runs started during the load ended.
#[derive(Default)]
pub struct Runs(pub Mutex<Ended>);

#[derive(Default)]
pub struct Ended {
    pub started: usize,
    pub succeeded: usize,
    pub failed: BTreeMap<String, usize>,
    pub took: Vec<Duration>,
    pub deleted: usize,
    /// Keep-learning passes that ended.
    pub passes: usize,
    /// Runs that trained on more than one worker.
    pub split: usize,
    pub workers: BTreeMap<String, usize>,
}

impl Ended {
    /// Notes where j trained and why it failed, if it did.
    fn note(&mut self, j: &api::Job) {
        let at = if j.worker.is_empty() {
            "(console)"
        } else {
            self.split += usize::from(j.worker.contains(','));
            &j.worker
        };
        *self.workers.entry(at.to_owned()).or_default() += 1;
        let status = match j.status {
            api::JobStatus::Succeeded => return,
            api::JobStatus::Failed => "failed",
            api::JobStatus::Cancelled => "cancelled",
            _ => "unknown",
        };
        let why = format!("{status}: {}", j.error);
        *self.failed.entry(why).or_default() += 1;
    }
}

fn over(j: &api::Job) -> bool {
    !matches!(j.status, api::JobStatus::Queued | api::JobStatus::Running)
}

/// Uploads the generated table, and gives its id.
async fn dataset(http: &Client, own: &Caller, c: &Config) -> Result<String, Failed> {
    let q = api::CreateDatasetRequest {
        name: format!("Load table {}", stamp()),
        kind: api::DatasetKind::Table,
        csv: table(c.train_rows),
        ..Default::default()
    };
    let made: api::CreateDatasetResponse =
        own.call(http, "DatasetService/CreateDataset", &q).await?;
    Ok(made.dataset.unwrap_or_default().id)
}

async fn job(
    http: &Client,
    own: &Caller,
    c: &Config,
    more: api::CreateJobRequest,
) -> Result<String, Failed> {
    let q = api::CreateJobRequest {
        architecture: "table-mlp".into(),
        settings: Some(api::TrainingSettings {
            epochs: c.train_epochs as i32,
            ..Default::default()
        }),
        ..more
    };
    let made: api::CreateJobResponse = own.call(http, "TrainingService/CreateJob", &q).await?;
    Ok(made.job.unwrap_or_default().id)
}

async fn get(http: &Client, own: &Caller, id: &str) -> Result<api::Job, Failed> {
    let q = api::GetJobRequest { id: id.to_owned() };
    let got: api::GetJobResponse = own.call(http, "TrainingService/GetJob", &q).await?;
    Ok(got.job.unwrap_or_default())
}

/// Puts the model a run made in the pool.
async fn found(http: &Client, own: &Caller, j: &api::Job, pool: &Pool, keep: bool) {
    if j.model_id.is_empty() {
        return;
    }
    let q = api::GetModelRequest {
        id: j.model_id.clone(),
    };
    let got = own
        .call::<_, api::GetModelResponse>(http, "ModelService/GetModel", &q)
        .await;
    if let Ok(api::GetModelResponse { model: Some(m) }) = got {
        pool.add(m, keep);
    }
}

/// Starts the jobs that train once, at the beginning.
pub async fn start(http: &Client, own: &Caller, c: &Config) -> Result<Vec<String>, Failed> {
    let on = dataset(http, own, c).await?;
    let mut all = Vec::new();
    for i in 0..c.train {
        let more = api::CreateJobRequest {
            name: format!("Load training {i}"),
            dataset_id: on.clone(),
            ..Default::default()
        };
        all.push(job(http, own, c, more).await?);
    }
    Ok(all)
}

/// How far the jobs of [`start`] came.
#[derive(Default)]
pub struct Progress {
    pub done: usize,
    pub running: usize,
    pub queued: usize,
    pub failed: usize,
    pub epochs: usize,
}

pub async fn progress(http: &Client, own: &Caller, jobs: &[String]) -> Progress {
    let mut p = Progress::default();
    for id in jobs {
        let Ok(j) = get(http, own, id).await else {
            p.failed += 1;
            continue;
        };
        p.epochs += j.history.len();
        *match j.status {
            api::JobStatus::Succeeded => &mut p.done,
            api::JobStatus::Running => &mut p.running,
            api::JobStatus::Queued => &mut p.queued,
            _ => &mut p.failed,
        } += 1;
    }
    p
}

/// The runs in flight of [`churn`], by id, and when each started.
#[derive(Default)]
pub struct Flying(RefCell<Vec<(String, Instant)>>);

impl Flying {
    /// Cancels the runs left, so a later load doesn't wait behind them.
    pub async fn cancel(&self, http: &Client, own: &Caller) {
        for (id, _) in self.0.take() {
            let q = api::CancelJobRequest { id };
            let _ = own
                .call::<_, api::CancelJobResponse>(http, "TrainingService/CancelJob", &q)
                .await;
        }
    }
}

/// Keeps -train runs in flight for as long as it is let, starting the next
/// as each ends, and puts every model they make in the pool.
pub async fn churn(
    http: &Client,
    own: &Caller,
    c: &Config,
    flying: &Flying,
    pool: &Pool,
    runs: &'static Runs,
) {
    let on = match dataset(http, own, c).await {
        Ok(id) => id,
        Err(e) => {
            eprintln!("training: {e}");
            return;
        }
    };
    let mut n = 0;
    loop {
        // A start that fails is tried again next time rather than at once.
        while flying.0.borrow().len() < c.train {
            let more = api::CreateJobRequest {
                name: format!("Load churn {n}"),
                dataset_id: on.clone(),
                ..Default::default()
            };
            n += 1;
            match job(http, own, c, more).await {
                Ok(id) => {
                    lock(&runs.0).started += 1;
                    flying.0.borrow_mut().push((id, Instant::now()));
                }
                Err(e) => {
                    let why = format!("start: {e}");
                    *lock(&runs.0).failed.entry(why).or_default() += 1;
                    break;
                }
            }
        }
        sleep(Duration::from_secs(2)).await;
        let all = flying.0.borrow().clone();
        for (id, start) in all {
            let Ok(j) = get(http, own, &id).await else {
                continue;
            };
            if !over(&j) {
                continue;
            }
            flying.0.borrow_mut().retain(|f| f.0 != id);
            {
                let mut now = lock(&runs.0);
                now.note(&j);
                if j.status == api::JobStatus::Succeeded {
                    now.succeeded += 1;
                    now.took.push(start.elapsed());
                }
            }
            found(http, own, &j, pool, false).await;
        }
        // Models come and go, as people retire old ones: the oldest beyond
        // -keep-models are deleted once nothing is sent to them.
        for m in pool.trim(c.keep_models) {
            let (http, own) = (http.clone(), own.clone());
            kinetio::spawn(async move {
                sleep(Duration::from_secs(3)).await;
                let q = api::DeleteModelRequest { id: m.id };
                let gone = own
                    .call::<_, api::DeleteModelResponse>(&http, "ModelService/DeleteModel", &q)
                    .await;
                lock(&runs.0).deleted += usize::from(gone.is_ok());
            });
        }
    }
}

/// Makes the jobs that keep learning from the table -source-query reads,
/// each waiting for -keep-new-rows new rows. Something else adds the rows
/// (see docs/capacity.md).
pub async fn keep_learning(http: &Client, own: &Caller, c: &Config) -> Result<Vec<String>, String> {
    let q = api::CreateDatasetRequest {
        name: format!("Load source {}", stamp()),
        kind: api::DatasetKind::Table,
        connection: Some(api::Connection {
            driver: c.source_driver.clone(),
            dsn: c.source_dsn.clone(),
            ..Default::default()
        }),
        query: c.source_query.clone(),
        ..Default::default()
    };
    let made: api::CreateDatasetResponse = own
        .call(http, "DatasetService/CreateDataset", &q)
        .await
        .map_err(|e| format!("dataset from {}: {e}", c.source_driver))?;
    let on = made.dataset.unwrap_or_default().id;
    let mut all = Vec::new();
    for i in 0..c.keep_learning {
        let more = api::CreateJobRequest {
            name: format!("Load keep learning {i}"),
            dataset_id: on.clone(),
            repeat_seconds: 900,
            min_new_rows: c.keep_new_rows as i64,
            ..Default::default()
        };
        all.push(job(http, own, c, more).await?);
    }
    Ok(all)
}

/// Follows the jobs that keep learning: each pass that ends is counted, and
/// the model it teaches goes in the pool once.
pub async fn watch(http: &Client, own: &Caller, roots: &[String], pool: &Pool, runs: &Runs) {
    let mut seen = HashSet::new();
    loop {
        sleep(Duration::from_secs(5)).await;
        let q = api::ListJobsRequest { brief: true };
        let Ok(all) = own
            .call::<_, api::ListJobsResponse>(http, "TrainingService/ListJobs", &q)
            .await
        else {
            continue;
        };
        for j in all.jobs {
            let root = if j.parent_id.is_empty() {
                &j.id
            } else {
                &j.parent_id
            };
            if !roots.contains(root) || !over(&j) || !seen.insert(j.id.clone()) {
                continue;
            }
            {
                let mut now = lock(&runs.0);
                now.passes += 1;
                now.note(&j);
            }
            found(http, own, &j, pool, true).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_oldest_models_go_first() {
        let pool = Pool::default();
        for (id, keep) in [
            ("a", false),
            ("b", true),
            ("c", false),
            ("d", false),
            ("a", false),
        ] {
            let m = api::Model {
                id: id.into(),
                ..Default::default()
            };
            pool.add(m, keep);
        }
        let ids = |all: Vec<api::Model>| all.into_iter().map(|m| m.id).collect::<Vec<_>>();
        assert_eq!(ids(pool.trim(1)), ["a", "c"]);
        assert!(pool.trim(1).is_empty());
        assert_eq!(ids(pool.trim(0)), ["d"]);
        let left = pool.pick(&mut crate::load::luck());
        assert_eq!(left.map(|m| m.id).as_deref(), Some("b"));
    }

    #[test]
    fn ends_are_counted() {
        let mut all = Ended::default();
        for (worker, status) in [
            ("", api::JobStatus::Succeeded),
            ("w1, w2", api::JobStatus::Failed),
            ("w1", api::JobStatus::Succeeded),
        ] {
            all.note(&api::Job {
                worker: worker.into(),
                status,
                error: "why".into(),
                ..Default::default()
            });
        }
        assert_eq!((all.split, all.workers.len()), (1, 3));
        assert_eq!(all.failed.get("failed: why"), Some(&1));
    }
}
