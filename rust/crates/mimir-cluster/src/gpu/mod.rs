// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Renting a GPU for training by the minute.
//!
//! When a training run waits that no connected worker can take, a
//! [`Fleet`] starts a machine with the GPU chosen under Settings →
//! Workers, on the provider chosen there (Modal, AWS EC2, Google Cloud,
//! RunPod, Lambda Cloud or Vast.ai), running this server as a worker that
//! teaches only. The worker stops once it has had nothing to do for a
//! while, and the machine is removed, so the GPU is paid for only while it
//! trains.
//!
//! The rented machine joins as an ordinary worker, with a token and key
//! the console made for it and keeps sealed with its other secrets, so it
//! is the same worker each time it starts.

mod aws;
mod aws_auth;
mod claims;
mod config;
mod fleet;
mod gcp;
mod lambda;
mod launcher;
mod machine;
mod modal;
mod modal_api;
mod providers;
mod rest;
mod runpod;
#[cfg(test)]
mod tests;
mod vast;
mod xml;

use std::sync::Arc;
use std::time::{Duration, SystemTime};

pub use config::{
    Config, Slot, DEFAULT_CAPACITY, DEFAULT_IDLE_MINUTES, DEFAULT_MAX_HOURS, DEFAULT_PROVIDER,
    MAX_HOURS, MAX_MACHINES,
};
pub use fleet::Fleet;
pub use launcher::{State, Status, DEFAULT_CONNECT_TIMEOUT, GONE_GRACE};
pub use machine::{Env, Extras, Machine};
pub use providers::{provider, Gpu, Provider, PROVIDERS};

/// Where a console hands its own program to its workers, so that a rented
/// GPU runs the console's version.
pub const PROGRAM_PATH: &str = "/api/workers/program";

/// A machine that a provider has running for a worker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub id: String,
    /// It was found by a name that the machines of other workers may have
    /// too, so it may be one of theirs.
    pub shared: bool,
}

impl Found {
    /// One that is surely the worker's.
    pub fn sure(id: impl Into<String>) -> Found {
        Found {
            id: id.into(),
            shared: false,
        }
    }
}

/// Starts and stops machines at the provider each config names. Errors
/// are in words for the person who set it up.
#[allow(async_fn_in_trait)]
pub trait Rents {
    /// Starts a machine and returns its id. After an error one may run all
    /// the same, which `find` then finds.
    async fn start(&self, config: &Config, machine: &Machine) -> Result<String, String>;
    /// Whether a machine has stopped or is gone: `None` while it runs,
    /// else its exit code, where the provider says it.
    async fn exited(&self, config: &Config, id: &str) -> Result<Option<Option<i32>>, String>;
    /// Stops a machine and removes it, so that it costs nothing more. One
    /// that is gone already is as good as removed.
    async fn stop(&self, config: &Config, id: &str) -> Result<(), String>;
    /// The machines that are there for this worker, those that are surely
    /// its own first.
    async fn find(&self, config: &Config, worker_id: &str) -> Result<Vec<Found>, String>;
}

/// What a fleet asks of the console it rents for.
#[allow(async_fn_in_trait)]
pub trait Console {
    /// Whether a training run that learns on a GPU waits for machine
    /// `slot`, which joins as `worker_id`: one placed on it or, for machine
    /// 0, one that nothing else takes.
    async fn wanted(&self, slot: usize, worker_id: &str) -> Result<bool, String>;
    /// Whether the worker has a link open.
    fn online(&self, worker_id: &str) -> bool;
    /// The worker's machine is about to be removed, and takes no more work.
    /// Its runs go back in the queue; but when it has run for the `hours`
    /// it may, one that had most of them would never be done, and ends.
    fn leaving(&self, worker_id: &str, hours: Option<Duration>);
}

/// How a fleet goes about it.
#[derive(Clone)]
pub struct Options {
    pub extras: Extras,
    /// How long a started machine has to join before it is stopped as
    /// failed.
    pub connect_timeout: Duration,
    /// Tells the time; tests move it.
    pub clock: Arc<dyn Fn() -> SystemTime + Send + Sync>,
}

impl Default for Options {
    fn default() -> Options {
        Options {
            extras: Extras::default(),
            connect_timeout: DEFAULT_CONNECT_TIMEOUT,
            clock: Arc::new(SystemTime::now),
        }
    }
}

impl std::fmt::Debug for Options {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Options")
            .field("extras", &self.extras)
            .field("connect_timeout", &self.connect_timeout)
            .finish_non_exhaustive()
    }
}

/// The providers themselves. Their connections and tokens belong to the
/// core that made this: make one where it is used.
#[derive(Debug)]
pub struct Clouds {
    modal: modal::Modal,
    aws: aws::Aws,
    gcp: gcp::Gcp,
    runpod: runpod::RunPod,
    lambda: lambda::Lambda,
    vast: vast::Vast,
}

impl Clouds {
    /// Ways to reach every provider; nothing connects yet. An error is a
    /// proxy setting in the environment that can't be read.
    pub fn new() -> Result<Clouds, String> {
        let web = rest::Web::new()?;
        Ok(Clouds {
            modal: modal::Modal::default(),
            aws: aws::Aws::new(web.clone()),
            gcp: gcp::Gcp::new(web.clone()),
            runpod: runpod::RunPod::new(web.clone()),
            lambda: lambda::Lambda::new(web.clone()),
            vast: vast::Vast::new(web),
        })
    }
}

/// Calls `$method` of the provider the config names.
macro_rules! at_provider {
    ($self:ident, $config:ident, $method:ident($($arg:expr),*)) => {
        match $config.provider.as_str() {
            "modal" => $self.modal.$method($config, $($arg),*).await,
            "aws" => $self.aws.$method($config, $($arg),*).await,
            "gcp" => $self.gcp.$method($config, $($arg),*).await,
            "runpod" => $self.runpod.$method($config, $($arg),*).await,
            "lambda" => $self.lambda.$method($config, $($arg),*).await,
            "vast" => $self.vast.$method($config, $($arg),*).await,
            other => Err(format!("this console can't rent from {other:?}")),
        }
    };
}

impl Rents for Clouds {
    async fn start(&self, config: &Config, machine: &Machine) -> Result<String, String> {
        at_provider!(self, config, start(machine))
    }

    async fn exited(&self, config: &Config, id: &str) -> Result<Option<Option<i32>>, String> {
        at_provider!(self, config, exited(id))
    }

    async fn stop(&self, config: &Config, id: &str) -> Result<(), String> {
        at_provider!(self, config, stop(id))
    }

    async fn find(&self, config: &Config, worker_id: &str) -> Result<Vec<Found>, String> {
        at_provider!(self, config, find(worker_id))
    }
}
