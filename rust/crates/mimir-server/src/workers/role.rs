// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! This program as a worker: the `worker` role of cmd/mimir-server. It
//! joins a server with a token and does its work until it is stopped, or
//! has been idle for as long as it may.
//!
//! [`Builtin`] answers and teaches; reading databases on this machine's
//! network is [`Databases`].

use std::os::unix::fs::DirBuilderExt;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use kinetio_http::Shutdown;
use mimir_cluster::worker::{self, Answers, Config, Crew, Key, Tasks, Teaches, KEY_ENV};
use mimir_cluster::{Guard, Stop, Why};

use super::builtin::Builtin;
use super::reads::Databases;
use crate::config::Config as Flags;
use crate::{log, stop};

/// What the flags say of a worker.
#[derive(Debug, Clone, Default)]
pub struct Start {
    /// The server to join: `-server`.
    pub server: String,
    /// Its worker token: `-token` or `$MIMIR_WORKER_TOKEN`.
    pub token: String,
    /// "all", "serve" or "train": `-tasks`.
    pub tasks: String,
    /// How many tasks run at once, 0 for one for each CPU: `-capacity`.
    pub capacity: usize,
    /// How many devices one training run uses together; 1 without GPUs.
    pub gpus: i32,
    /// Allows a server without encryption on another machine: `-insecure`.
    pub insecure: bool,
    /// `-exit-when-idle`.
    pub exit_when_idle: Option<Duration>,
    /// The data folder: `-data`.
    pub data: PathBuf,
    /// How many MiB of models to keep, no limit at 0 or less:
    /// `-model-cache-mb`.
    pub cache_mb: i64,
    /// The memory to keep within: `-memory-limit`.
    pub memory: Guard,
    /// Shown on the worker's page.
    pub version: String,
}

impl Start {
    /// What the program's flags say. No GPU is looked for: ferrostat runs
    /// on the processor here, so `-gpus` has nothing to choose from.
    pub fn of(flags: &Flags) -> Start {
        let w = &flags.worker;
        Start {
            server: w.server.clone(),
            token: w.token.clone(),
            tasks: w.tasks.clone(),
            capacity: usize::try_from(w.capacity).unwrap_or(0),
            gpus: 1,
            insecure: w.insecure,
            exit_when_idle: Some(w.exit_when_idle).filter(|d| !d.is_zero()),
            data: PathBuf::from(&flags.data),
            cache_mb: flags.model_cache_mb,
            memory: Guard::new(flags.memory_limit),
            version: crate::VERSION.to_owned(),
        }
    }

    /// The worker's settings. An error is a mistake in the flags.
    fn config(self, key: Option<&str>) -> Result<Config, String> {
        if self.server.is_empty() || self.token.is_empty() {
            return Err("a worker needs -server and -token (or $MIMIR_WORKER_TOKEN)".to_owned());
        }
        let tasks = Tasks::parse(&self.tasks).map_err(|e| format!("-tasks: {e}"))?;
        let key = key
            .filter(|text| !text.is_empty())
            .map(Key::from_text)
            .transpose()
            .map_err(|e| format!("${KEY_ENV}: {e}"))?;
        Ok(Config {
            server: self.server,
            token: self.token,
            capacity: self.capacity,
            gpus: self.gpus,
            tasks,
            version: self.version,
            data: self.data,
            key,
            insecure: self.insecure,
            cache_bytes: u64::try_from(self.cache_mb).unwrap_or(0) << 20,
            memory: self.memory,
            exit_when_idle: self.exit_when_idle,
            ..Config::default()
        })
    }
}

/// Joins the server and works for it until `stop`, on this core.
pub async fn work(
    start: Start,
    answers: Option<Arc<dyn Answers>>,
    teaches: Option<Arc<dyn Teaches>>,
    stop: &Stop,
) -> Result<Why, String> {
    let config = start.config(std::env::var(KEY_ENV).ok().as_deref())?;
    log::info(
        "worker: starting",
        &[
            ("server", config.server.as_str().into()),
            ("data", config.data.display().to_string().into()),
            ("tasks", config.tasks.to_string().into()),
            ("version", config.version.as_str().into()),
        ],
    );
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&config.data)
        .map_err(|e| format!("{}: {e}", config.data.display()))?;
    let crew = Crew {
        answers,
        teaches,
        reads: Some(Rc::new(Databases)),
    };
    worker::run(config, crew, stop).await
}

/// Runs this process as a worker until it is told to stop: the `worker`
/// role. The signals that stop it are blocked for every thread already.
pub fn run(flags: &Flags) -> Result<(), String> {
    let start = Start::of(flags);
    let builtin = Arc::new(Builtin::new(&start.data, start.memory.clone()));
    kinetio::block_on(async {
        let stop = Stop::new();
        let told = stop.clone();
        // The runs here go back to the server; a second signal ends the
        // process at once.
        drop(kinetio::spawn(stop::on_signal(
            Shutdown::new(),
            move || {
                told.stop(Why::Asked);
            },
        )));
        work(start, Some(builtin.clone()), Some(builtin), &stop).await
    })
    .map(drop)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn start() -> Start {
        Start {
            server: "https://mimir.example.com".into(),
            token: "mimirw_x".into(),
            ..Start::default()
        }
    }

    #[test]
    fn mistakes_are_said_as_go_says_them() {
        let why = |s: Start, key| s.config(key).unwrap_err();
        let nowhere = Start {
            server: String::new(),
            ..start()
        };
        assert_eq!(
            why(nowhere, None),
            "a worker needs -server and -token (or $MIMIR_WORKER_TOKEN)"
        );
        let tasks = Start {
            tasks: "sing".into(),
            ..start()
        };
        assert_eq!(
            why(tasks, None),
            r#"-tasks: worker: unknown tasks "sing": use all, serve or train"#
        );
        assert!(why(start(), Some("junk")).starts_with("$MIMIR_WORKER_KEY: "));
    }

    #[test]
    fn flags_become_settings() {
        let c = Start {
            cache_mb: 3,
            ..start()
        }
        .config(Some(""))
        .unwrap();
        assert_eq!((c.cache_bytes, c.key.is_none()), (3 << 20, true));
        let c = Start {
            cache_mb: -1,
            ..start()
        };
        assert_eq!(c.config(None).unwrap().cache_bytes, 0);
    }
}
