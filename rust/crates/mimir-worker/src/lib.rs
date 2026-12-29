// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The worker kit: a model of your own, written in Rust, that mimir-server
//! serves like any other.
//!
//! Say what it is under **Build a model → Write your own model**, then
//! write what it does and run it with the worker token made there:
//!
//! ```no_run
//! use mimir_worker::{About, Predict, Prediction, Worker};
//!
//! struct Doubles;
//!
//! impl Predict for Doubles {
//!     type Loaded = Vec<u8>;
//!
//!     fn load(&self, _: &About, weights: Vec<u8>) -> Result<Vec<u8>, String> {
//!         Ok(weights)
//!     }
//!
//!     fn predict(&self, _: &Vec<u8>, _: &About, input: &[f32]) -> Result<Prediction, String> {
//!         let output = input.iter().map(|v| v * 2.0).collect();
//!         Ok(Prediction { output, ..Prediction::default() })
//!     }
//! }
//!
//! fn main() -> Result<(), String> {
//!     let token = std::env::var("MIMIR_WORKER_TOKEN").unwrap_or_default();
//!     Worker::new("https://mimir.example.com", &token)
//!         .predicts("doubles", Doubles)
//!         .run()
//! }
//! ```
//!
//! [`Predict`] answers questions, and [`Train`] teaches from the Teach
//! page; a type may do both. The worker keeps its link to the server open,
//! connecting again when it drops, until Ctrl-C. Several calls run at once,
//! each on a thread of its own; one that panics fails that call alone.

mod own;

use std::path::PathBuf;

use kinetio::signal::{self, Signal, Signals};

pub use mimir_api::mimir::v1::{Column, DatasetKind, EpochResult, TrainTask, TrainingSettings};
pub use mimir_cluster::worker::{
    Config, Group, Model as About, Prediction, Progress, ReadsData, Run, Tasks,
};
pub use mimir_cluster::{Stop, Why};

use mimir_cluster::worker::{self, Crew};
use own::{Answering, Teaching};

/// Answers questions with models of one type.
pub trait Predict: Send + Sync + 'static {
    /// A model, ready to be asked.
    type Loaded: Send + Sync + 'static;

    /// Readies a model from the file the server holds for it: what
    /// [`Train::train`] gave, or a file someone uploaded. The worker keeps
    /// it until others need the room.
    fn load(&self, about: &About, weights: Vec<u8>) -> Result<Self::Loaded, String>;

    /// Answers one question. `input` is what people send, as numbers. Give
    /// one score for each of `about.labels` as `probabilities`, or plain
    /// numbers as `output`. The person who asked reads the error.
    fn predict(
        &self,
        model: &Self::Loaded,
        about: &About,
        input: &[f32],
    ) -> Result<Prediction, String>;
}

/// Teaches models of one type.
pub trait Train: Send + Sync + 'static {
    /// Teaches a model from the examples in `task`: a table is in `csv`,
    /// and `target` names the column to learn. Tell `run` how it goes, so
    /// that the page can show it, and end soon once `run.stopped()` says
    /// so; what it returns then no longer matters.
    fn train(&self, task: &TrainTask, run: &Run) -> Result<Trained, String>;

    /// Whether several workers can teach one model together. Each then
    /// learns from its share of the examples, by its place in
    /// `run.group()`, and calls [`Group::mean`] to average its weights with
    /// the others'.
    fn in_groups(&self) -> bool {
        false
    }
}

/// A model that was taught.
#[derive(Debug, Clone, Default)]
pub struct Trained {
    /// Its file, handed to [`Predict::load`] as it is.
    pub weights: Vec<u8>,
    /// How each pass over the examples went.
    pub history: Vec<EpochResult>,
    /// The shape of what it reads, such as `[1, 12]` for 12 numbers.
    pub input_shape: Vec<i64>,
    /// The answers it picks from, in the order of its scores.
    pub labels: Vec<String>,
    /// The columns it reads, by name.
    pub features: Vec<String>,
    /// How each column's cells become numbers.
    pub columns: Vec<Column>,
    /// That it learned from scratch, although the task had a model to go
    /// on from.
    pub fresh: bool,
}

/// A worker for one server, and the model types it runs.
pub struct Worker {
    config: Config,
    answers: Answering,
    teaches: Teaching,
}

impl std::fmt::Debug for Worker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Worker")
            .field("server", &self.config.server)
            .finish_non_exhaustive()
    }
}

impl Worker {
    /// A worker for the server at this address, such as
    /// `https://mimir.example.com`, with the token made under Settings →
    /// Workers.
    pub fn new(server: &str, token: &str) -> Worker {
        let config = Config {
            server: server.to_owned(),
            token: token.to_owned(),
            data: folder(),
            ..Config::default()
        };
        Worker {
            config,
            answers: Answering::default(),
            teaches: Teaching::default(),
        }
    }

    /// Changes the worker's settings: how much runs at once, the memory
    /// for models, where its key is kept, and whether it may join a server
    /// on another machine that isn't served over https.
    #[must_use]
    pub fn with(mut self, change: impl FnOnce(&mut Config)) -> Worker {
        change(&mut self.config);
        self
    }

    /// Answers for the model type of this name.
    #[must_use]
    pub fn predicts(mut self, name: &str, model: impl Predict) -> Worker {
        self.answers.add(name, model);
        self
    }

    /// Teaches the model type of this name.
    #[must_use]
    pub fn trains(mut self, name: &str, teacher: impl Train) -> Worker {
        self.teaches.add(name, teacher);
        self
    }

    /// Works for the server until Ctrl-C. An error is a mistake in the
    /// settings.
    ///
    /// Call it from `main`, before starting threads of your own, so that
    /// Ctrl-C reaches it.
    pub fn run(self) -> Result<(), String> {
        const END: [Signal; 2] = [Signal::Interrupt, Signal::Terminate];
        let words = |e: std::io::Error| format!("worker: signals: {e}");
        signal::block(&END).map_err(words)?;
        let stop = Stop::new();
        let told = stop.clone();
        kinetio::block_on(async {
            let mut signals = Signals::new(&END).map_err(words)?;
            drop(kinetio::spawn(async move {
                // The runs here go back to the server; a second signal
                // ends the program at once.
                if signals.recv().await.is_ok() {
                    told.stop(Why::Asked);
                }
                if signals.recv().await.is_ok() {
                    std::process::exit(1);
                }
            }));
            self.run_until(&stop).await.map(drop)
        })
    }

    /// Works for the server until `stop`, on the kinetio core it is called
    /// on; why it ended.
    pub async fn run_until(self, stop: &Stop) -> Result<Why, String> {
        let crew = Crew {
            answers: self.answers.some(),
            teaches: self.teaches.some(),
            reads: None,
        };
        worker::run(self.config, crew, stop).await
    }
}

/// Where a worker keeps its key unless it is told otherwise: a folder of
/// the person who runs it, outside the project's own.
fn folder() -> PathBuf {
    let set = |name| std::env::var_os(name).filter(|dir| !dir.is_empty());
    let home = || set("HOME").map(PathBuf::from);
    let settings = if cfg!(windows) {
        set("AppData").map(PathBuf::from)
    } else if cfg!(target_os = "macos") {
        home().map(|home| home.join("Library/Application Support"))
    } else {
        let own = set("XDG_CONFIG_HOME").map(PathBuf::from);
        own.or_else(|| home().map(|home| home.join(".config")))
    };
    settings.unwrap_or_default().join("mimir-worker")
}
