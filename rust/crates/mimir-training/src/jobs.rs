// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What the queue of jobs works with: a job, its dataset and its model as
//! the queue sees them, and the places they are kept, as traits the server
//! implements over its database and files.
//!
//! Everything here blocks. A call that can't be answered must return an
//! error rather than wait for ever; the queue adds no time limit of its
//! own.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use mimir_arch::media::Shown;
use mimir_arch::starting::Starting;
use mimir_arch::Architecture;
use mimir_data::cleanup::Fix;
use mimir_data::schema::Column;
use mimir_runtime::Map;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::{Error, Result};
use crate::exam::{self, Cutoff, Question};
use crate::load::Source;
use crate::report::Report;
use crate::settings::{DatasetKind, Epoch, Settings};
use crate::task::{Follow, Outcome, Task};

/// Where a job is in its life, by the numbers the database keeps.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[repr(i32)]
pub enum JobStatus {
    #[default]
    Queued = 1,
    Running = 2,
    Succeeded = 3,
    Failed = 4,
    Cancelled = 5,
}

/// One run of teaching, asked for by a person or by a job that keeps
/// learning (Go's `store.Job`, without what the queue has no use for).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Job {
    pub id: String,
    pub name: String,
    pub description: String,
    pub architecture: String,
    pub dataset_id: String,
    pub settings: Settings,
    pub status: JobStatus,
    pub error: String,
    pub history: Vec<Epoch>,
    pub model_id: String,
    /// Above 0, the job keeps learning: so long after a pass, the next one
    /// fetches the examples again and continues from the model.
    pub repeat_seconds: i64,
    /// The first job of the chain, for later passes, and the model a pass
    /// continued from.
    pub parent_id: String,
    pub base_model_id: String,
    /// A model a new job starts from: it keeps what that model learned and
    /// learns its own answers on top, as a new model.
    pub start_from: String,
    /// A pass that continues a model learns from scratch, for when the
    /// examples it learned from were wrong.
    pub fresh: bool,
    /// The run this one studies: it is taught again on parts of its
    /// examples, and makes no model.
    pub study_of: String,
    /// What a pass did with its result.
    pub note: String,
    pub created_by: String,
    pub team_id: String,
    /// The worker asked to teach it; empty for any.
    pub run_on: String,
    /// Above 0, a keep-learning pass waits until the source has at least
    /// so many rows more than `trained_rows`, those this pass started
    /// with.
    pub min_new_rows: i64,
    pub trained_rows: i64,
}

impl Job {
    /// Whether it was to go on from what another model had learned.
    pub fn goes_on_from_a_model(&self) -> bool {
        !self.fresh && !(self.base_model_id.is_empty() && self.start_from.is_empty())
    }
}

/// How a query's rows were picked, when it gave more than are kept.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Sample {
    /// "random", "stratified" (at random within each answer), "whole"
    /// (every row of ids picked at random) or "recent" (every id, its most
    /// recent rows).
    pub method: String,
    /// The rows the query gave, and those kept.
    pub seen: i64,
    pub kept: i64,
    /// For "whole", about how many different ids there are and how many
    /// were kept, and the column that has them.
    #[serde(skip_serializing_if = "crate::json::empty")]
    pub groups: i64,
    #[serde(skip_serializing_if = "crate::json::empty")]
    pub groups_kept: i64,
    #[serde(skip_serializing_if = "crate::json::empty")]
    pub who: String,
    #[serde(skip_serializing_if = "crate::json::empty")]
    pub answer: String,
    /// For "recent", the earliest day kept.
    #[serde(skip_serializing_if = "crate::json::empty")]
    pub from: String,
    /// The query gave more rows than are even read.
    #[serde(skip_serializing_if = "crate::json::empty")]
    pub capped: bool,
}

/// Where a dataset's rows are fetched from again.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Origin {
    /// Nowhere: someone uploaded them.
    #[default]
    Upload,
    /// A query of another database.
    Query,
    /// Files in a storage bucket.
    Storage,
}

/// The examples jobs learn from (Go's `store.Dataset`, likewise).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Dataset {
    pub id: String,
    pub name: String,
    pub kind: DatasetKind,
    pub team_id: String,
    pub rows: i64,
    pub size_bytes: i64,
    /// The rows with no answer.
    pub skipped: i64,
    pub features: Vec<String>,
    pub labels: Vec<String>,
    pub input_shape: Vec<i64>,
    pub columns: Vec<Column>,
    pub target: String,
    pub number_target: bool,
    /// What people had put right in the rows as they came.
    pub fixes: Vec<Fix>,
    pub origin: Origin,
    /// The query, or the path in the bucket. How to reach the database or
    /// the bucket is the store's to know, by the dataset's id.
    pub query: String,
    pub sample: Option<Sample>,
}

/// A model as the queue makes and compares them (Go's `store.Model`,
/// likewise).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Model {
    pub id: String,
    pub name: String,
    pub description: String,
    pub architecture: String,
    pub job_id: String,
    pub team_id: String,
    /// The worker it runs on; empty for wherever there is room.
    pub worker_id: String,
    /// The language model a fine-tune was made from.
    pub base_model_id: String,
    /// The chat settings of a language model, kept as they are.
    pub language: Value,
    pub accuracy: f64,
    pub input_shape: Vec<usize>,
    pub labels: Vec<String>,
    pub features: Vec<String>,
    pub columns: Vec<Column>,
    /// The chance from which a yes or no model says yes.
    pub cutoff: Cutoff,
    /// Above 0, a new version is first tried on so many in 100 of the
    /// questions.
    pub new_version_share: i32,
    /// Above 0, the size of the pieces it cuts photos into (see
    /// [`crate::closely`]).
    pub piece: usize,
    /// How it is shown photos.
    pub shown: Shown,
}

impl Model {
    /// What asking it goes by.
    pub fn asked(&self) -> exam::Version<'_> {
        exam::Version {
            columns: &self.columns,
            features: &self.features,
            input_shape: &self.input_shape,
            labels: &self.labels,
        }
    }
}

/// A stored version of a model.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Version {
    pub id: String,
    pub number: i64,
}

/// Rows a benchmark froze, as a CSV; None when its file is gone. One that
/// is there but can't be read is an error that names it: `couldn't read
/// the benchmark "June": ...`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Benchmark {
    pub id: String,
    pub name: String,
    pub rows: Option<Vec<u8>>,
}

/// Where jobs are kept. A store that can be away for a while waits until it
/// is back before it says that something couldn't be stored.
pub trait Jobs: Send + Sync {
    /// Puts the jobs marked running back in the queue, but not these, which
    /// do run.
    fn reset_running(&self, but: &[String]) -> Result<()>;
    /// Takes the queued job that has waited longest, but none of these,
    /// and marks it running; None when there is none. No two servers may
    /// be given the same job.
    fn claim(&self, but: &[String]) -> Result<Option<Job>>;
    /// Takes up to most of the keep-learning jobs whose next pass is due.
    /// One is due again after lease unless it is handed over or checked.
    fn claim_due(&self, now: SystemTime, lease: Duration, most: usize) -> Result<Vec<Job>>;
    fn job(&self, id: &str) -> Result<Job>;
    /// Moves a job on, with what went wrong and the model it made, if any.
    fn set_status(&self, id: &str, status: JobStatus, error: &str, model_id: &str) -> Result<()>;
    /// Moves a job from one state to another, with nothing to say, and says
    /// whether it was in the first: a person may have moved it on.
    fn move_on(&self, id: &str, from: JobStatus, to: JobStatus) -> Result<bool>;
    /// Notes the worker that ran a job, what it did with its result, and
    /// how its model did.
    fn set_worker(&self, id: &str, worker: &str) -> Result<()>;
    fn set_note(&self, id: &str, note: &str) -> Result<()>;
    fn set_report(&self, id: &str, report: &Report) -> Result<()>;
    /// The report of a job, an empty one when it left none.
    fn report(&self, id: &str) -> Result<Report>;
    /// Notes how far a job is.
    fn progress(&self, id: &str, epoch: usize, step: usize, steps: usize, history: &[Epoch]);
    /// Notes what looking for new rows found, and when to look again.
    fn set_check(&self, id: &str, note: &str, next: SystemTime) -> Result<()>;
    /// Queues the next pass of a keep-learning job, which takes over from
    /// it, and returns it; [`NotFound`](crate::Error::NotFound) when that
    /// job is gone or doesn't keep learning any more.
    fn hand_over(&self, from: &Job, next: Job) -> Result<Job>;
    /// The folder a job keeps its checkpoints in, made if there is none
    /// yet; None to keep none.
    fn folder(&self, id: &str) -> Option<PathBuf>;
    /// Removes it, once the job is done.
    fn remove_folder(&self, id: &str);
}

/// Where examples are kept.
pub trait Datasets: Send + Sync {
    fn dataset(&self, id: &str) -> Result<Dataset>;
    /// Reads its file.
    fn source(&self, d: &Dataset) -> Result<Source>;
    /// The rows its benchmarks froze, and those of the datasets that its rows
    /// were copied from.
    fn benchmarks(&self, id: &str) -> Result<Vec<Benchmark>>;
    /// Runs its query again, or reads its files again, and gives the rows
    /// as a CSV with how they were picked, None when all were kept. like
    /// is the dataset whose connection it uses, itself but for a new one.
    /// It keeps at most [`mimir_data::table::MAX_ROWS`] rows, picked with
    /// d's answer column in mind, and [`MAX_TABLE_BYTES`](crate::refresh::MAX_TABLE_BYTES) bytes.
    fn fetch(&self, d: &Dataset, like: &Dataset) -> Result<(Vec<u8>, Option<Sample>)>;
    /// Keeps the rows as they came, before d's fixes, if it has any.
    fn keep_raw(&self, d: &Dataset, raw: &[u8]) -> Result<()>;
    /// Replaces its rows and what is known of them.
    fn replace(&self, d: Dataset, rows: &[u8]) -> Result<Dataset>;
    /// Stores a new dataset, with the connection of like.
    fn create(&self, d: Dataset, like: &Dataset, rows: &[u8]) -> Result<Dataset>;
}

/// Where models go.
pub trait Models: Send + Sync {
    fn model(&self, id: &str) -> Result<Model>;
    /// The file of the version answering now.
    fn weights(&self, id: &str) -> Result<Map>;
    /// Stores a new model and returns its id; that of the model the job
    /// made before, if it did.
    fn create(&self, m: &Model, weights: &[u8]) -> Result<String>;
    /// Stores a newer version of a model: live, it answers from now on;
    /// else it is only kept, for someone to choose. note says why.
    fn add_version(
        &self,
        id: &str,
        m: &Model,
        weights: &[u8],
        live: bool,
        note: &str,
    ) -> Result<Version>;
    /// Tries a version on so many in 100 of the model's questions.
    fn start_trial(&self, id: &str, version: &str, share: i32) -> Result<()>;
    /// The test questions people saved for a model.
    fn questions(&self, id: &str) -> Result<Vec<Question>>;
}

/// What came of a run given to workers: their names, and what they made.
/// None when nobody could take it; the job is then untouched.
pub type Ran = Option<(String, Result<Outcome>)>;

/// Other machines that can teach.
pub trait Workers: Send + Sync {
    /// Whether some worker teaches this kind of model, or whether the one
    /// with this id does when it isn't empty.
    fn can_train(&self, architecture: &str, worker: &str) -> bool;
    /// Runs t on a worker, only on the one with this id when it isn't
    /// empty.
    fn train(&self, job: &str, worker: &str, t: &Task<'_>, follow: &dyn Follow) -> Ran;
    /// The job is over: what it made is stored, or it made nothing. Until
    /// what a worker made is, the worker keeps what it can make it from
    /// again.
    fn settled(&self, _job: &str, _stored: bool) {}
    /// How many runs they take at once.
    fn slots(&self) -> usize {
        0
    }
    /// Runs t on up to most of them together (see [`crate::group`]); None
    /// when fewer than two are free. When fewer than least are, it gives
    /// [`crate::Error::WaitForWorkers`].
    fn train_group(
        &self,
        _job: &str,
        _most: usize,
        _least: usize,
        _t: &Task<'_>,
        _follow: &dyn Follow,
    ) -> Ran {
        None
    }
    /// The kind of model with this name that only some worker has, which it
    /// brought along.
    fn custom(&self, _architecture: &str) -> Option<Architecture> {
        None
    }
    /// Whether a worker answers no questions, so that a model taught on it
    /// must run elsewhere.
    fn training_only(&self, _worker: &str) -> bool {
        false
    }
}

/// How much a line for the server's log matters.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Info,
    Warn,
    Error,
}

/// The server the queue runs in: what it allows, and what it is told.
pub trait Host: Send + Sync {
    /// Whether this server teaches runs itself when no worker takes them,
    /// asked before each. It doesn't when it only coordinates workers.
    fn trains_here(&self) -> bool {
        true
    }
    /// How many workers a run that can be split is split between when it
    /// asks for no number of its own; below 2 it isn't.
    fn group_workers(&self) -> usize {
        1
    }
    /// The time, for schedules and pauses; tests move it.
    fn now(&self) -> SystemTime {
        SystemTime::now()
    }
    /// Whether work here that needs about so many more bytes can start
    /// now; 0 when how many isn't known. Teaching starts here only while
    /// it can. A server that watches its memory also calls
    /// [`Runner::stop_for_memory`](crate::runner::Runner::stop_for_memory).
    fn admit(&self, _need: i64) -> bool {
        true
    }
    /// The most bytes the process may use, for one that has a limit.
    fn memory_limit(&self) -> Option<i64> {
        None
    }
    /// See [`Follow::room`].
    fn room(&self) -> Option<usize> {
        None
    }
    /// Puts the built-in handwritten digits in this folder before a run on
    /// them is taught here, unless they are there, until `follow` says to
    /// stop. Fetching them is up to the server; this crate has no network.
    fn digits(&self, _folder: &Path, _follow: &dyn Follow) -> Result<()> {
        Ok(())
    }
    /// Where the file of this ready-made network is, fetched the first time,
    /// until `follow` says to stop.
    fn ready_made(&self, known: &Starting, _follow: &dyn Follow) -> Result<PathBuf> {
        Err(Error::other(format!(
            "{} can't be fetched here",
            known.name
        )))
    }
    /// A job succeeded, failed or was cancelled, for webhooks and alerts.
    fn done(&self, _job: &Job) {}
    /// Something for the server's log, about the job with this id if any.
    fn log(&self, _level: Level, _job: &str, _what: &str) {}
}
