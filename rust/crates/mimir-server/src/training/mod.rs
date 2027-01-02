// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Teaching models: the server's side of [`mimir_training`].
//!
//! The queue of runs works on threads of its own, beside the cores that
//! answer. It keeps its runs, examples and models in the database and the
//! data folder ([`jobs`], [`datasets`], [`models`]), reaches them through
//! one more thread ([`side`]), hands runs to the workers when it can
//! ([`crew`]) and says when one is over ([`done`]).
//!
//! [`Teacher`] is how the rest of the server reaches it, from any core:
//! wake it with new work and cancel a run with it. Nothing is taught until
//! [`Teacher::start`]. Runs are queued with [`calls::Training`]: checked and
//! told of as a person asks for one ([`calls::Training::queue`]), or as they
//! are ([`calls::Training::add`], [`calls::Training::add_after`]).

pub mod advise;
pub mod calls;
pub mod checks;
pub mod crew;
pub mod datasets;
pub mod done;
pub mod estimate;
pub mod foresight;
pub mod host;
pub mod jobs;
pub mod memo;
pub mod models;
pub mod rows;
pub mod setting;
pub mod settings;
pub mod side;
pub mod taught;
pub mod wire;

use std::io;
use std::path::Path;
use std::sync::{Arc, OnceLock, Weak};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use mimir_os::cpus;
use mimir_training::runner::DEFAULT_STOP_AFTER;
use mimir_training::{Places, Runner};

use crate::app::Shared;
use crate::memguard::Guard;
use crate::workers::starting;
use setting::{Kept, Setting};
use side::{Side, SOON};

/// How long the queue is given to stop with the server, as Go's shutdown
/// is. A run stops at its next step, and one that has learned all it will
/// first stores what it made. One that takes longer runs again at the next
/// start, from its last checkpoint: the worker it was taught on keeps that
/// until it hears that the model is stored.
pub const LEAVE: Duration = Duration::from_secs(15);

/// How often a stop looks whether the queue has ended.
const LOOK: Duration = Duration::from_millis(20);

/// How a server teaches.
#[derive(Clone, Default)]
pub struct Options {
    /// Whether this process runs models itself.
    pub standalone: bool,
    /// Whether it teaches them too, until the stored setting says
    /// otherwise.
    pub train_here: bool,
    /// How many runs go on at once; 0 for the usual number.
    pub at_once: usize,
    /// The memory runs here keep within.
    pub memory: Guard,
}

/// What teaches models here. Clones are the same one.
#[derive(Clone)]
pub struct Teacher(Arc<Inner>);

struct Inner {
    options: Options,
    setting: Kept,
    /// The quick tests of tables done lately.
    tests: advise::Tests,
    /// What runs on tables would do in the places they could go.
    foresight: foresight::Foresight,
    /// The queue, once it was started.
    runner: OnceLock<Weak<Runner>>,
}

impl Teacher {
    /// One that teaches nothing yet.
    pub fn new(options: Options) -> Teacher {
        Teacher(Arc::new(Inner {
            setting: Kept::new(Setting {
                train_here: options.train_here,
                ..Setting::default()
            }),
            options,
            tests: advise::Tests::default(),
            foresight: foresight::Foresight::default(),
            runner: OnceLock::new(),
        }))
    }

    /// How this console trains.
    pub fn setting(&self) -> &Kept {
        &self.0.setting
    }

    fn tests(&self) -> &advise::Tests {
        &self.0.tests
    }

    fn foresight(&self) -> &foresight::Foresight {
        &self.0.foresight
    }

    /// The memory runs here keep within.
    pub fn memory(&self) -> &Guard {
        &self.0.options.memory
    }

    /// Whether this process runs models itself.
    pub fn standalone(&self) -> bool {
        self.0.options.standalone
    }

    /// Whether runs are taught here when no worker takes them.
    pub fn trains_here(&self) -> bool {
        self.0.options.standalone && self.0.setting.now().train_here
    }

    fn runner(&self) -> Option<Arc<Runner>> {
        self.0.runner.get().and_then(Weak::upgrade)
    }

    /// Has the queue looked at now, after a run was added or a worker
    /// came. [`crate::workers::Shared::kick`] also wakes what rents a GPU
    /// for runs that wait: use that one after queueing a run.
    pub fn kick(&self) {
        if let Some(runner) = self.runner() {
            runner.kick();
        }
    }

    /// Stops a run that runs here or on a worker, and says whether one
    /// did.
    pub fn cancel(&self, job: &str) -> bool {
        self.runner().is_some_and(|runner| runner.cancel(job))
    }

    /// Starts the queue of runs. It blocks while it reads the stored
    /// setting, so call it before the cores serve. Only one queue is
    /// started for a server.
    pub fn start(&self, shared: &Shared) -> io::Result<Teaching> {
        let (side, store) = Side::start(shared.clone())?;
        let side = Arc::new(side);
        let ready = self.stored_setting(shared, &side).and_then(|setting| {
            self.0.setting.set(setting);
            let runner = Arc::new(self.queue(shared, &side));
            match self.0.runner.set(Arc::downgrade(&runner)) {
                Ok(()) => Ok(runner),
                Err(_) => Err(io::Error::other("the queue of runs was started before")),
            }
        });
        let runner = match ready {
            Ok(runner) => runner,
            Err(e) => {
                side.end();
                return Err(e);
            }
        };
        self.watch_memory(&side, &runner);

        let (running, last) = (runner.clone(), side.clone());
        let thread = std::thread::Builder::new()
            .name("training-queue".into())
            .spawn(move || {
                running.run();
                // What the runs wrote about themselves is written by now.
                last.end();
                let _ = store.join();
            })?;
        Ok(Teaching {
            stop: Stop { runner, side },
            thread: Some(thread),
        })
    }

    fn stored_setting(&self, shared: &Shared, side: &Side) -> io::Result<Setting> {
        if shared.database_url.is_none() {
            return Ok(self.0.setting.now());
        }
        let usual = self.0.setting.now();
        let setting = side.ask(SOON, async move |desk| {
            let secrets = desk.core.shared.secrets.as_ref();
            let stored = Setting::load(&desk.db().await?, secrets, usual).await;
            stored.map_err(datasets::from_api)
        });
        setting.map_err(|e| io::Error::other(e.to_string()))
    }

    fn queue(&self, shared: &Shared, side: &Arc<Side>) -> Runner {
        let (side, data) = (|| side.clone(), || shared.data.clone());
        let places = Places {
            jobs: Arc::new(jobs::StoredJobs {
                side: side(),
                data: data(),
            }),
            datasets: Arc::new(datasets::StoredDatasets {
                side: side(),
                data: data(),
            }),
            models: Arc::new(models::StoredModels {
                side: side(),
                data: data(),
            }),
            host: Arc::new(host::Here {
                side: side(),
                setting: self.0.setting.clone(),
                memory: self.0.options.memory.clone(),
                standalone: self.0.options.standalone,
                ready_made: starting::folder(Path::new(&shared.data)),
            }),
            workers: Some(Arc::new(crew::Crew {
                pool: shared.machines.pool().clone(),
                side: side(),
                teacher: self.clone(),
            })),
        };
        Runner::new(places)
            .jobs_at_once(self.0.options.at_once)
            .threads(threads())
    }

    /// Stops the runs here once memory stayed critical for long, for as
    /// long as the queue lasts.
    fn watch_memory(&self, side: &Side, runner: &Arc<Runner>) {
        let memory = self.0.options.memory.clone();
        let watched = Arc::downgrade(runner);
        side.leave(async move |_| loop {
            memory.stays_critical(DEFAULT_STOP_AFTER).await;
            let Some(runner) = watched.upgrade() else {
                return;
            };
            runner.stop_for_memory();
        });
    }
}

/// How many threads a run here computes on: one fewer than the CPUs, so
/// the server goes on answering while it teaches.
fn threads() -> usize {
    cpus::count().saturating_sub(1).max(1)
}

/// The queue at work, stopped when this is dropped.
#[must_use = "the queue stops when this goes"]
pub struct Teaching {
    stop: Stop,
    /// Ends once every run has stopped and all they said is stored.
    thread: Option<JoinHandle<()>>,
}

#[derive(Clone)]
struct Stop {
    runner: Arc<Runner>,
    side: Arc<Side>,
}

impl Stop {
    /// Tells the queue to end. Its runs stop at their next step and carry
    /// on from their last checkpoint at the next start.
    fn tell(&self) {
        self.runner.stop();
        // Reading rows again and a database that is away take too long to
        // wait for; what the runs write about themselves still goes
        // through.
        self.side.stop_waiting();
    }
}

impl Teaching {
    /// What tells the queue to end, and the thread that then ends, for
    /// whoever ends it with other loops.
    pub fn parts(mut self) -> Option<(impl Fn() + Clone + Send + 'static, JoinHandle<()>)> {
        let stop = self.stop.clone();
        let thread = self.thread.take()?;
        Some((move || stop.tell(), thread))
    }

    /// Stops the queue, waiting up to `limit` for the runs to stop where
    /// they are. False when one took longer, which is then left to end
    /// with the process.
    pub fn finish(mut self, limit: Duration) -> bool {
        self.end(limit)
    }

    fn end(&mut self, limit: Duration) -> bool {
        self.thread.take().is_none_or(|thread| {
            self.stop.tell();
            ends_by(thread, Instant::now() + limit)
        })
    }
}

impl Drop for Teaching {
    fn drop(&mut self) {
        self.end(LEAVE);
    }
}

/// Waits for a thread to end, and says whether it did in time.
fn ends_by(thread: JoinHandle<()>, until: Instant) -> bool {
    while !thread.is_finished() {
        if Instant::now() >= until {
            return false;
        }
        std::thread::sleep(LOOK);
    }
    thread.join().is_ok()
}
