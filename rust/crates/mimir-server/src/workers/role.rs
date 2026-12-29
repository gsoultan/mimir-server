// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! This program as a worker: the `worker` role of cmd/mimir-server. It
//! joins a server with a token and does its work until it is stopped, or
//! has been idle for as long as it may.
//!
//! What answers and teaches is handed in; reading databases on this
//! machine's network is [`Databases`].

use std::os::unix::fs::DirBuilderExt;
use std::path::PathBuf;
use std::process::ExitCode;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use kinetio::signal::{Signal, Signals};
use mimir_cluster::worker::{self, Answers, Config, Crew, Key, Tasks, Teaches, KEY_ENV};
use mimir_cluster::{Guard, Stop, Why};

use super::reads::Databases;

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
    /// How many GPUs one training run uses together, 0 for none.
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
    /// How many bytes of memory to keep within, 0 for what is found:
    /// `-memory-limit`.
    pub memory: i64,
    /// Shown on the worker's page.
    pub version: String,
}

impl Start {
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
            memory: Guard::new(self.memory),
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
    eprintln!(
        "worker: starting server={} data={} tasks={} version={}",
        config.server,
        config.data.display(),
        config.tasks,
        config.version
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

/// Runs this process as a worker until it is told to stop. `stops` are the
/// signals that do, already blocked for every thread.
pub fn run(
    start: Start,
    answers: Option<Arc<dyn Answers>>,
    teaches: Option<Arc<dyn Teaches>>,
    stops: &'static [Signal],
) -> ExitCode {
    let done = kinetio::block_on(async {
        let stop = Stop::new();
        drop(kinetio::spawn(stop_on_signal(stop.clone(), stops)));
        work(start, answers, teaches, &stop).await
    });
    match done {
        Ok(_) => ExitCode::SUCCESS,
        Err(why) => {
            eprintln!("mimir-server-rs: {why}");
            ExitCode::FAILURE
        }
    }
}

/// Stops the worker on a signal, letting the runs on it go back to the
/// server; a second one ends the process at once.
async fn stop_on_signal(stop: Stop, stops: &'static [Signal]) {
    let mut signals = match Signals::new(stops) {
        Ok(signals) => signals,
        Err(err) => {
            eprintln!("mimir-server-rs: signals: {err}");
            return;
        }
    };
    if signals.recv().await.is_ok() {
        stop.stop(Why::Asked);
    }
    if signals.recv().await.is_ok() {
        std::process::exit(1);
    }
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
