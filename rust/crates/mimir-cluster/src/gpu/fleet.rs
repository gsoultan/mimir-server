// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Several rented GPUs at once: internal/gpucloud/fleet.go.

use std::rc::Rc;
use std::sync::{Arc, Mutex};

use kinetio::future::{select, Either};
use std::pin::pin;

use super::config::Config;
use super::launcher::{Launcher, State, Status};
use super::{Console, Options, Rents};
use crate::event::{lock, Bell, Stop};

/// Rents up to `Config::machines` GPUs at once, each joining as a worker
/// of its own, so that a run split between several workers can start one
/// for each. Machine 0 is the one a console with a single rented GPU
/// always had; the others start only when a waiting run wants more workers
/// than are there.
///
/// Clones share one fleet. Any core may set it up, ask about it and kick
/// it; one core runs [`Fleet::run`].
#[derive(Clone)]
pub struct Fleet(Arc<Inner>);

struct Inner {
    options: Arc<Options>,
    /// Bounded by the most machines a config may ask for.
    set: Mutex<Set>,
    wake: Bell,
}

#[derive(Default)]
struct Set {
    config: Config,
    launchers: Vec<Arc<Launcher>>,
}

impl std::fmt::Debug for Fleet {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Fleet")
            .field("status", &self.status())
            .finish_non_exhaustive()
    }
}

impl Fleet {
    /// A fleet that is off until it is configured.
    pub fn new(options: Options) -> Fleet {
        Fleet(Arc::new(Inner {
            options: Arc::new(options),
            set: Mutex::new(Set {
                config: Config::default().with_defaults(),
                launchers: Vec::new(),
            }),
            wake: Bell::default(),
        }))
    }

    /// Sets the config of every machine. Machines past its count are
    /// turned off, and stop on their next step.
    pub fn configure(&self, config: Config) {
        let config = config.with_defaults();
        let wanted = config.machines.clamp(1, super::MAX_MACHINES);
        let launchers = {
            let mut set = lock(&self.0.set);
            while i64::try_from(set.launchers.len()).is_ok_and(|n| n < wanted) {
                let slot = set.launchers.len();
                let launcher = Launcher::new(self.0.options.clone(), slot);
                set.launchers.push(Arc::new(launcher));
            }
            set.config = config.clone();
            set.launchers.clone()
        };
        for (i, launcher) in launchers.iter().enumerate() {
            launcher.configure(config.slot(i));
        }
        self.0.wake.ring();
    }

    pub fn config(&self) -> Config {
        lock(&self.0.set).config.clone()
    }

    fn launchers(&self) -> Vec<Arc<Launcher>> {
        lock(&self.0.set).launchers.clone()
    }

    /// What the rented GPUs are doing, as one: the first machine's status,
    /// unless another is further along or failed, with how many run.
    pub fn status(&self) -> Status {
        let all: Vec<Status> = self.launchers().iter().map(|l| l.status()).collect();
        let busy = |s: &&Status| matches!(s.state, State::Starting | State::Running);
        let machines = all.iter().filter(busy).count();
        let most = all
            .into_iter()
            .reduce(|most, s| if s.state > most.state { s } else { most });
        Status {
            machines,
            ..most.unwrap_or_default()
        }
    }

    /// Asks every machine to look now, such as when a run is queued.
    pub fn kick(&self) {
        for launcher in self.launchers() {
            launcher.kick();
        }
    }

    /// Looks after every machine until `stop`, on this core, each on its
    /// own so that a slow start holds up no other. Machines added later
    /// are taken on as they come; those still running at the end stop
    /// themselves when idle.
    pub async fn run<R, C>(&self, cloud: R, console: C, stop: &Stop)
    where
        R: Rents + 'static,
        C: Console + 'static,
    {
        let shared = Rc::new((cloud, console));
        let mut running = Vec::new();
        loop {
            let heard = self.0.wake.rings();
            for launcher in self.launchers().into_iter().skip(running.len()) {
                let (shared, stop) = (shared.clone(), stop.clone());
                running.push(kinetio::spawn(async move {
                    launcher.run(&shared.0, &shared.1, &stop).await;
                }));
            }
            let more = select(pin!(stop.wait()), pin!(self.0.wake.after(heard))).await;
            if let Either::Left(_) = more {
                break;
            }
        }
        for launcher in running {
            let _ = launcher.await;
        }
    }

    /// Steps every machine once, in order: what `run` does over and over.
    pub async fn step(&self, cloud: &impl Rents, console: &impl Console) {
        for launcher in self.launchers() {
            launcher.step(cloud, console).await;
        }
    }

    /// Stops every machine that runs now.
    pub async fn stop(&self, cloud: &impl Rents) -> Result<(), String> {
        let mut wrong = Vec::new();
        for launcher in self.launchers() {
            wrong.extend(launcher.stop(cloud).await.err());
        }
        if wrong.is_empty() {
            Ok(())
        } else {
            Err(wrong.join("\n"))
        }
    }
}
