// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The worker repository.

use std::collections::HashMap;

use chrono::{DateTime, Duration, DurationRound, Utc};
use kakarot::Error;
use mimir_cluster::Sample;
use mimir_store as tables;
use stormbreaker::aio::{AsyncCrud, AsyncDatabase, AsyncExecutor, AsyncTransaction};
use stormbreaker::driver::postgres::{AsyncPgDb, AsyncPgTx};
use stormbreaker::prelude::*;
use stormbreaker::shard::{Reaches, Unsharded};
use tables::{AuditEvent, MlModel, TrainingJob, Worker, WorkerSample};

use crate::accounts::store::new_id;
use crate::auth::internal;

/// A run that waits for something to train it.
const QUEUED: i32 = 1;

/// The most workers listed, of all there are.
const MOST_WORKERS: u64 = 1000;

/// The most models and runs a worker's page lists.
const MOST_MODELS: u64 = 200;
const MOST_RUNS: u64 = 20;

fn db_err(what: &'static str) -> impl Fn(stormbreaker::Error) -> Error {
    move |e| internal(what, e)
}

/// To the millisecond, as the database keeps times.
fn ms(t: DateTime<Utc>) -> DateTime<Utc> {
    t.duration_trunc(Duration::milliseconds(1)).unwrap_or(t)
}

/// Every registered worker, oldest first.
pub async fn list(db: &AsyncPgDb) -> Result<Vec<Worker>, Error> {
    Worker::query()
        .order_by(Worker::CREATE_TIME.asc())
        .order_by(Worker::ID.asc())
        .limit(MOST_WORKERS)
        .all_async(db)
        .await
        .map_err(db_err("list workers"))
}

/// One worker.
pub async fn get(db: &AsyncPgDb, id: &str) -> Result<Option<Worker>, Error> {
    Worker::query()
        .filter(Worker::ID.eq(id.to_owned()))
        .first_async(db)
        .await
        .map_err(db_err("worker"))
}

/// What a new worker is made of.
#[derive(Debug, Clone, Copy)]
pub struct NewWorker<'a> {
    pub name: &'a str,
    pub created_by: &'a str,
    pub tasks: &'a str,
    pub token_hash: &'a str,
    /// The key it must hold, for a rented machine the console gives one;
    /// others bring their own when they join.
    pub public_key: Option<&'a [u8]>,
}

/// Registers a worker.
pub async fn create(db: &AsyncPgDb, new: NewWorker<'_>) -> Result<Worker, Error> {
    let mut row = Worker {
        id: new_id(),
        name: new.name.to_owned(),
        token_hash: new.token_hash.to_owned(),
        created_by: new.created_by.to_owned(),
        create_time: ms(Utc::now()),
        last_seen: None,
        public_key: new.public_key.map(<[u8]>::to_vec),
        last_address: String::new(),
        tasks: new.tasks.to_owned(),
        read_data: false,
    };
    row.insert_async(db)
        .await
        .map_err(db_err("insert worker"))?;
    Ok(row)
}

/// The worker whose token hashes to `token_hash`, noted as seen now.
pub async fn by_token(db: &AsyncPgDb, token_hash: &str) -> Result<Option<Worker>, Error> {
    let row = Worker::query()
        .filter(Worker::TOKEN_HASH.eq(token_hash.to_owned()))
        .first_async(db)
        .await
        .map_err(db_err("worker"))?;
    if let Some(w) = &row {
        touch(db, &w.id).await;
    }
    Ok(row)
}

/// Changes one worker's row; false when it is gone.
async fn change<E>(
    db: &E,
    id: &str,
    set: Vec<stormbreaker::Assign<Worker>>,
    what: &'static str,
) -> Result<bool, Error>
where
    E: AsyncExecutor + Reaches<Unsharded> + ?Sized,
{
    let n = Worker::query()
        .filter(Worker::ID.eq(id.to_owned()))
        .update_async(db, set)
        .await
        .map_err(db_err(what))?;
    Ok(n > 0)
}

/// Records that a worker is connected now. Best effort: a failure is
/// logged where it is made, and the next minute tries again.
pub async fn touch(db: &AsyncPgDb, id: &str) {
    let seen = Worker::LAST_SEEN.set(Some(ms(Utc::now())));
    let _ = change(db, id, vec![seen], "touch worker").await;
}

/// Ends `tx` the way `done` says, passing its answer on.
async fn end<T>(tx: AsyncPgTx, done: Result<T, Error>) -> Result<T, Error> {
    match done {
        Ok(v) => {
            tx.commit().await.map_err(db_err("commit"))?;
            Ok(v)
        }
        Err(e) => {
            let _ = tx.rollback().await;
            Err(e)
        }
    }
}

/// Models placed on the worker go back to automatic.
async fn unplace_models<E>(tx: &E, id: &str) -> Result<(), Error>
where
    E: AsyncExecutor + Reaches<Unsharded> + ?Sized,
{
    MlModel::query()
        .filter(MlModel::WORKER_ID.eq(id.to_owned()))
        .update_async(tx, vec![MlModel::WORKER_ID.set(String::new())])
        .await
        .map(drop)
        .map_err(db_err("unplace models"))
}

/// Runs placed on the worker go back to automatic: all of them, or those
/// that wait.
async fn unplace_runs<E>(tx: &E, id: &str, waiting: bool) -> Result<(), Error>
where
    E: AsyncExecutor + Reaches<Unsharded> + ?Sized,
{
    let mut runs = TrainingJob::query().filter(TrainingJob::RUN_ON.eq(id.to_owned()));
    if waiting {
        runs = runs.filter(TrainingJob::STATUS.eq(QUEUED));
    }
    runs.update_async(tx, vec![TrainingJob::RUN_ON.set(String::new())])
        .await
        .map(drop)
        .map_err(db_err("unplace runs"))
}

/// Removes a worker; its token stops working. Models and runs placed on it
/// go back to automatic. False when it was gone already.
pub async fn delete(db: &AsyncPgDb, id: &str) -> Result<bool, Error> {
    let tx = db.begin().await.map_err(db_err("begin"))?;
    let done = async {
        let n = Worker::query()
            .filter(Worker::ID.eq(id.to_owned()))
            .delete_async(&tx)
            .await
            .map_err(db_err("delete worker"))?;
        if n == 0 {
            return Ok(false);
        }
        unplace_models(&tx, id).await?;
        unplace_runs(&tx, id, false).await?;
        Ok(true)
    }
    .await;
    end(tx, done).await
}

/// Records what a worker is to take; false when it is gone. A worker that
/// only trains can't answer, so models placed on it go back to automatic;
/// one that only answers can't train, so its waiting runs do too.
pub async fn set_tasks(db: &AsyncPgDb, id: &str, tasks: &str) -> Result<bool, Error> {
    let tx = db.begin().await.map_err(db_err("begin"))?;
    let done = async {
        let set = vec![Worker::TASKS.set(tasks.to_owned())];
        if !change(&tx, id, set, "set worker tasks").await? {
            return Ok(false);
        }
        match tasks {
            "train" => unplace_models(&tx, id).await?,
            "serve" => unplace_runs(&tx, id, true).await?,
            _ => {}
        }
        Ok(true)
    }
    .await;
    end(tx, done).await
}

/// Records whether a worker reads databases for the connections that name
/// it; false when it is gone.
pub async fn set_read_data(db: &AsyncPgDb, id: &str, on: bool) -> Result<bool, Error> {
    let set = vec![Worker::READ_DATA.set(on)];
    change(db, id, set, "set worker read data").await
}

/// Records the key a worker joined with, when none is recorded, in one
/// step, so that two links racing to join can't both win; whether this
/// call set it.
pub async fn set_key(db: &AsyncPgDb, id: &str, key: &[u8]) -> Result<bool, Error> {
    let n = Worker::query()
        .filter(Worker::ID.eq(id.to_owned()))
        .filter(Worker::PUBLIC_KEY.is_null())
        .update_async(db, vec![Worker::PUBLIC_KEY.set(Some(key.to_vec()))])
        .await
        .map_err(db_err("set worker key"))?;
    Ok(n > 0)
}

/// Records where a worker connected from. Best effort.
pub async fn set_address(db: &AsyncPgDb, id: &str, addr: &str) {
    let set = vec![Worker::LAST_ADDRESS.set(addr.to_owned())];
    let _ = change(db, id, set, "set worker address").await;
}

/// Gives a worker a new token and forgets its key, so that the next link
/// joins afresh; false when it is gone.
pub async fn replace_token(db: &AsyncPgDb, id: &str, token_hash: &str) -> Result<bool, Error> {
    let set = vec![
        Worker::TOKEN_HASH.set(token_hash.to_owned()),
        Worker::PUBLIC_KEY.set(None::<Vec<u8>>),
    ];
    change(db, id, set, "replace worker token").await
}

/// Keeps a minute of a worker's stats. A second sample in the same
/// millisecond replaces the first.
pub async fn add_sample(db: &AsyncPgDb, worker_id: &str, x: &Sample) -> Result<(), Error> {
    let mut row = WorkerSample {
        worker_id: worker_id.to_owned(),
        time: ms(x.time),
        cpu_percent: x.cpu_percent,
        memory_used: x.memory_used,
        memory_total: x.memory_total,
        disk_used: x.disk_used,
        disk_total: x.disk_total,
        busy: i64::try_from(x.busy).unwrap_or(i64::MAX),
        capacity: i64::from(x.capacity),
    };
    // An upsert can't name a key of two columns as what it conflicts on.
    let done = match row.insert_async(db).await {
        Err(e) if is_taken(&e) => replace_sample(db, row).await,
        done => done,
    };
    done.map_err(db_err("add worker sample"))
}

fn is_taken(e: &stormbreaker::Error) -> bool {
    use stormbreaker::{ConstraintKind, Error};
    matches!(e, Error::Constraint(c) if matches!(c.kind, ConstraintKind::Unique))
}

/// Writes over the sample already there for this moment.
async fn replace_sample(db: &AsyncPgDb, x: WorkerSample) -> stormbreaker::Result<()> {
    let set = vec![
        WorkerSample::CPU_PERCENT.set(x.cpu_percent),
        WorkerSample::MEMORY_USED.set(x.memory_used),
        WorkerSample::MEMORY_TOTAL.set(x.memory_total),
        WorkerSample::DISK_USED.set(x.disk_used),
        WorkerSample::DISK_TOTAL.set(x.disk_total),
        WorkerSample::BUSY.set(x.busy),
        WorkerSample::CAPACITY.set(x.capacity),
    ];
    WorkerSample::query()
        .filter(WorkerSample::WORKER_ID.eq(x.worker_id))
        .filter(WorkerSample::TIME.eq(x.time))
        .update_async(db, set)
        .await
        .map(drop)
}

/// A worker's samples since a time, oldest first, averaged into at most
/// about `points` buckets, so that a week still charts quickly.
///
/// A worker writes a sample a minute and they are kept for a week or so,
/// which bounds the read: about ten thousand rows.
pub async fn samples(
    db: &AsyncPgDb,
    worker_id: &str,
    since: DateTime<Utc>,
    points: i64,
) -> Result<Vec<WorkerSample>, Error> {
    let since = ms(since);
    let rows = WorkerSample::query()
        .filter(WorkerSample::WORKER_ID.eq(worker_id.to_owned()))
        .filter(WorkerSample::TIME.ge(since))
        .order_by(WorkerSample::TIME.asc())
        .all_async(db)
        .await
        .map_err(db_err("worker samples"))?;
    let elapsed = (Utc::now() - since).num_milliseconds();
    Ok(buckets(rows, since, elapsed / points.max(1)))
}

/// Averages the samples, oldest first, into buckets `width` milliseconds
/// wide counted from `since`, leaving out the empty ones. A bucket has the
/// time of its last sample, the mean CPU, memory, disk and busy slots, and
/// the largest totals and capacity, as the charts show use against those.
pub fn buckets(rows: Vec<WorkerSample>, since: DateTime<Utc>, width: i64) -> Vec<WorkerSample> {
    let width = width.max(1);
    let mut out = Vec::new();
    let mut now = Bucket::default();
    for x in rows {
        let index = (x.time - since).num_milliseconds() / width;
        if now.index != index {
            out.extend(std::mem::take(&mut now).mean());
        }
        now.add(index, x);
    }
    out.extend(now.mean());
    out
}

/// The samples of one bucket, summed.
#[derive(Default)]
struct Bucket {
    index: i64,
    n: f64,
    /// The last one, with the largest totals so far.
    last: Option<WorkerSample>,
    cpu: f64,
    memory: f64,
    disk: f64,
    busy: f64,
}

impl Bucket {
    fn add(&mut self, index: i64, mut x: WorkerSample) {
        self.index = index;
        self.n += 1.0;
        self.cpu += x.cpu_percent;
        self.memory += x.memory_used as f64;
        self.disk += x.disk_used as f64;
        self.busy += x.busy as f64;
        if let Some(before) = self.last.take() {
            x.time = x.time.max(before.time);
            x.memory_total = x.memory_total.max(before.memory_total);
            x.disk_total = x.disk_total.max(before.disk_total);
            x.capacity = x.capacity.max(before.capacity);
        }
        self.last = Some(x);
    }

    fn mean(self) -> Option<WorkerSample> {
        let whole = |sum: f64| (sum / self.n).round() as i64;
        let last = self.last?;
        Some(WorkerSample {
            cpu_percent: self.cpu / self.n,
            memory_used: whole(self.memory),
            disk_used: whole(self.disk),
            busy: whole(self.busy),
            ..last
        })
    }
}

/// How many models are set to run on each worker, and how many runs wait
/// for each, by worker id.
#[derive(Debug, Default, Clone)]
pub struct Placement {
    pub models: HashMap<String, i64>,
    pub waiting: HashMap<String, i64>,
}

pub async fn placement(db: &AsyncPgDb) -> Result<Placement, Error> {
    let models = MlModel::query()
        .filter(MlModel::WORKER_ID.ne(String::new()))
        .count_by_async(db, MlModel::WORKER_ID)
        .await
        .map_err(db_err("placement"))?;
    let waiting = TrainingJob::query()
        .filter(TrainingJob::RUN_ON.ne(String::new()))
        .filter(TrainingJob::STATUS.eq(QUEUED))
        .count_by_async(db, TrainingJob::RUN_ON)
        .await
        .map_err(db_err("placement"))?;
    Ok(Placement {
        models: models.into_iter().collect(),
        waiting: waiting.into_iter().collect(),
    })
}

/// A model or run on a worker's page.
#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    pub id: String,
    pub name: String,
    /// A run's status.
    pub status: i32,
    pub time: DateTime<Utc>,
}

/// The models, in any team, set to run on a worker.
pub async fn models_on(db: &AsyncPgDb, worker_id: &str) -> Result<Vec<Item>, Error> {
    let rows = MlModel::query()
        .filter(MlModel::WORKER_ID.eq(worker_id.to_owned()))
        .order_by(MlModel::NAME.asc())
        .order_by(MlModel::ID.asc())
        .limit(MOST_MODELS)
        .project_async(db, (MlModel::ID, MlModel::NAME, MlModel::CREATE_TIME))
        .await
        .map_err(db_err("models on worker"))?;
    let item = |(id, name, time)| Item {
        id,
        name,
        status: 0,
        time,
    };
    Ok(rows.into_iter().map(item).collect())
}

/// The runs that wait for a worker or ran on it, newest first, each with
/// the time it ended, else started, else was made.
pub async fn runs_on(db: &AsyncPgDb, w: &Worker) -> Result<Vec<Item>, Error> {
    let by_name = TrainingJob::WORKER
        .eq(w.name.clone())
        .and(TrainingJob::WORKER.ne(String::new()));
    let rows = TrainingJob::query()
        .filter(TrainingJob::RUN_ON.eq(w.id.clone()).or(by_name))
        .order_by(TrainingJob::CREATE_TIME.desc())
        .order_by(TrainingJob::ID.desc())
        .limit(MOST_RUNS)
        .project_async(
            db,
            (
                TrainingJob::ID,
                TrainingJob::NAME,
                TrainingJob::STATUS,
                TrainingJob::CREATE_TIME,
                TrainingJob::START_TIME,
                TrainingJob::END_TIME,
            ),
        )
        .await
        .map_err(db_err("runs on worker"))?;
    let item =
        |(id, name, status, made, started, ended): (_, _, _, _, Option<_>, Option<_>)| Item {
            id,
            name,
            status,
            time: ended.or(started).unwrap_or(made),
        };
    Ok(rows.into_iter().map(item).collect())
}

/// A run's name, "" when it is gone.
pub async fn run_name(db: &AsyncPgDb, id: &str) -> Result<String, Error> {
    let names = TrainingJob::query()
        .filter(TrainingJob::ID.eq(id.to_owned()))
        .limit(1)
        .pluck_async(db, TrainingJob::NAME)
        .await
        .map_err(db_err("run name"))?;
    Ok(names.into_iter().next().unwrap_or_default())
}

/// A model's name, "" when it is gone.
pub async fn model_name(db: &AsyncPgDb, id: &str) -> Result<String, Error> {
    let names = MlModel::query()
        .filter(MlModel::ID.eq(id.to_owned()))
        .limit(1)
        .pluck_async(db, MlModel::NAME)
        .await
        .map_err(db_err("model name"))?;
    Ok(names.into_iter().next().unwrap_or_default())
}

/// A worker's last audit events, newest first, from the log's database.
pub async fn events(log: &AsyncPgDb, name: &str, limit: u64) -> Result<Vec<AuditEvent>, Error> {
    AuditEvent::query()
        .filter(AuditEvent::TARGET.eq(name.to_owned()))
        .filter(AuditEvent::ACTION.like("worker.%"))
        .order_by(AuditEvent::TIME.desc())
        .order_by(AuditEvent::ID.desc())
        .limit(limit)
        .all_async(log)
        .await
        .map_err(db_err("worker events"))
}

/// What deciding whether to rent a machine asks of a waiting run.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Waiting {
    pub id: String,
    pub architecture: String,
    pub run_on: String,
    /// The model it goes on from, such as the language model it fine-tunes.
    pub base_model_id: String,
    /// What its page says of it.
    pub note: String,
}

/// The runs that wait to be trained, oldest first.
pub async fn waiting_runs(db: &AsyncPgDb, limit: u64) -> Result<Vec<Waiting>, Error> {
    let rows = TrainingJob::query()
        .filter(TrainingJob::STATUS.eq(QUEUED))
        .order_by(TrainingJob::CREATE_TIME.asc())
        .order_by(TrainingJob::ID.asc())
        .limit(limit)
        .project_async(
            db,
            (
                TrainingJob::ID,
                TrainingJob::ARCHITECTURE,
                TrainingJob::RUN_ON,
                TrainingJob::BASE_MODEL_ID,
                TrainingJob::NOTE,
            ),
        )
        .await
        .map_err(db_err("queued jobs"))?;
    let run = |(id, architecture, run_on, base_model_id, note)| Waiting {
        id,
        architecture,
        run_on,
        base_model_id,
        note,
    };
    Ok(rows.into_iter().map(run).collect())
}

/// Lets anything take a run that still waits, wherever it was placed, and
/// has its page say `note`.
pub async fn place_anywhere(db: &AsyncPgDb, id: &str, note: String) -> Result<(), Error> {
    let sets = vec![
        TrainingJob::RUN_ON.set(String::new()),
        TrainingJob::NOTE.set(note),
    ];
    TrainingJob::query()
        .filter(TrainingJob::ID.eq(id.to_owned()))
        .filter(TrainingJob::STATUS.eq(QUEUED))
        .update_async(db, sets)
        .await
        .map(drop)
        .map_err(db_err("place a run anywhere"))
}

/// The size of the files a run that goes on from model `id` is sent with:
/// the model's own and, for a fine-tune, that of the language model it was
/// made from. A model that is gone has none.
pub async fn base_bytes(db: &AsyncPgDb, id: &str) -> Result<i64, Error> {
    let mut all = 0i64;
    let mut next = id.to_owned();
    // A fine-tune names the language model itself, whatever it went on
    // from, so there are two files at most.
    for _ in 0..2 {
        if next.is_empty() {
            break;
        }
        let found = MlModel::query()
            .filter(MlModel::ID.eq(next))
            .limit(1)
            .project_async(db, (MlModel::SIZE_BYTES, MlModel::BASE_MODEL_ID))
            .await
            .map_err(db_err("the size of a model"))?;
        let (size, base) = found.into_iter().next().unwrap_or_default();
        all = all.saturating_add(size);
        next = base;
    }
    Ok(all)
}

/// Sets the worker a model runs on, "" for any; false when the model is
/// gone.
pub async fn set_model_worker(
    db: &AsyncPgDb,
    model_id: &str,
    worker_id: &str,
) -> Result<bool, Error> {
    let n = MlModel::query()
        .filter(MlModel::ID.eq(model_id.to_owned()))
        .update_async(db, vec![MlModel::WORKER_ID.set(worker_id.to_owned())])
        .await
        .map_err(db_err("set model worker"))?;
    Ok(n > 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(at: i64, cpu: f64, used: i64, busy: i64, capacity: i64) -> WorkerSample {
        WorkerSample {
            worker_id: "w".into(),
            time: DateTime::from_timestamp_millis(at).unwrap_or_default(),
            cpu_percent: cpu,
            memory_used: used,
            memory_total: 100 + capacity,
            disk_used: used * 2,
            disk_total: 1000,
            busy,
            capacity,
        }
    }

    #[test]
    fn samples_are_averaged() {
        let since = DateTime::from_timestamp_millis(0).unwrap_or_default();
        let rows = vec![
            sample(0, 10.0, 1, 0, 2),
            sample(999, 20.0, 2, 1, 4),
            sample(1000, 50.0, 7, 3, 3),
            sample(5500, 1.0, 9, 1, 1),
        ];
        let got = buckets(rows.clone(), since, 1000);
        let times: Vec<i64> = got.iter().map(|x| x.time.timestamp_millis()).collect();
        assert_eq!(times, [999, 1000, 5500]);
        assert_eq!(got[0].cpu_percent, 15.0);
        // Halves round away from zero, as math.Round.
        assert_eq!((got[0].memory_used, got[0].busy), (2, 1));
        assert_eq!((got[0].memory_total, got[0].capacity), (104, 4));
        assert_eq!(got[2], rows[3]);
        assert_eq!(buckets(rows.clone(), since, 0), rows);
        assert!(buckets(Vec::new(), since, 5).is_empty());
    }
}
