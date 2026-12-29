// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Starts a machine when training waits for one, and keeps track of it:
//! `Launcher` of internal/gpucloud.

use mimir_log as log;
use std::pin::pin;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use kinetio::future::select;
use kinetio::time::timeout;

use super::config::Config;
use super::machine::Machine;
use super::providers::{provider, Provider};
use super::{Console, Options, Rents};
use crate::event::{lock, Bell, Stop};

/// How long a machine has to download the program and join; pulling the
/// CUDA image the first time takes a few minutes.
pub const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(15 * 60);

/// How long a worker that joined may stay away while its machine still
/// runs before the machine is removed: the worker stopped when idle, or
/// lost its way back.
pub const GONE_GRACE: Duration = Duration::from_secs(3 * 60);

/// How often the machines are looked at.
const TICK: Duration = Duration::from_secs(10);

/// How far past its hours a machine may be before it is stopped here, for
/// a provider that stops it itself.
const OVERTIME: Duration = Duration::from_secs(10 * 60);

/// The shortest and longest wait after a failure.
const RETRY: Duration = Duration::from_secs(60);
const LONGEST_RETRY: Duration = Duration::from_secs(30 * 60);

/// The longest one machine may take to be started, waiting for a GPU to
/// be free included.
const START_LIMIT: Duration = Duration::from_secs(45 * 60);

/// What a rented GPU is doing.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum State {
    #[default]
    Off,
    /// Turned on, and nothing waits for it.
    Asleep,
    Starting,
    Running,
    Failed,
}

impl State {
    /// Its name in the API.
    pub fn as_str(self) -> &'static str {
        match self {
            State::Off => "off",
            State::Asleep => "asleep",
            State::Starting => "starting",
            State::Running => "running",
            State::Failed => "failed",
        }
    }
}

/// How a rented GPU is doing.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Status {
    pub state: State,
    /// Since when; `None` before anything was set up.
    pub since: Option<SystemTime>,
    /// Why it failed.
    pub error: String,
    /// The machine's id while one runs.
    pub machine: String,
    /// Of a fleet, how many machines are starting or running.
    pub machines: usize,
}

/// A machine that was started and not yet seen to be gone.
#[derive(Clone)]
struct Rented {
    id: String,
    /// The config it was started with: what it was rented by must stop it.
    config: Config,
    started: SystemTime,
    /// Its worker linked since it started.
    joined: bool,
    /// When a worker that joined was last seen gone.
    gone: Option<SystemTime>,
}

#[derive(Default)]
struct Now {
    config: Config,
    status: Status,
    rented: Option<Rented>,
    /// Whether it looked for a machine an earlier run of the server left.
    looked: bool,
    /// Not before then, after a failure.
    retry: Option<SystemTime>,
    backoff: Duration,
}

/// Rents one machine. Any core may ask about it and set it up; one core
/// steps it.
pub(super) struct Launcher {
    now: Mutex<Now>,
    options: Arc<Options>,
    slot: usize,
    wake: Bell,
}

/// What a look at a running machine calls for.
enum Verdict {
    Keep,
    /// It stopped, before or after its worker joined.
    Stopped {
        joined: bool,
    },
    /// Stop it: it was turned off or moved, its worker left, or its time
    /// is up.
    Remove(&'static str),
    /// Its worker never came.
    NeverJoined,
}

/// How long ago `then` was; nothing when the clock went back.
fn since(now: SystemTime, then: SystemTime) -> Duration {
    now.duration_since(then).unwrap_or_default()
}

/// A length of time as Go writes it, such as 15m0s.
fn go_duration(d: Duration) -> String {
    let all = d.as_secs();
    let (h, m, s) = (all / 3600, all / 60 % 60, all % 60);
    match (h, m) {
        (0, 0) => format!("{s}s"),
        (0, _) => format!("{m}m{s}s"),
        _ => format!("{h}h{m}m{s}s"),
    }
}

impl Now {
    fn set(&mut self, state: State, error: String, at: SystemTime) {
        if self.status.state != state || self.status.error != error {
            self.status = Status {
                state,
                since: Some(at),
                error,
                ..Status::default()
            };
        }
        self.status.machine = self
            .rented
            .as_ref()
            .map(|r| r.id.clone())
            .unwrap_or_default();
    }

    /// What it is when nothing runs.
    fn rest(&mut self, at: SystemTime) {
        let state = if self.config.enabled {
            State::Asleep
        } else {
            State::Off
        };
        self.set(state, String::new(), at);
    }

    /// Notes a failure and waits before trying again, longer each time, so
    /// that a mistake in the setup doesn't start machine after machine.
    fn fail(&mut self, error: String, at: SystemTime) {
        log::warn(&format!("gpucloud: {error}"), &[]);
        self.backoff = (self.backoff * 2).clamp(RETRY, LONGEST_RETRY);
        self.retry = at.checked_add(self.backoff);
        self.set(State::Failed, error, at);
    }

    fn rents(&self, id: &str) -> bool {
        self.rented.as_ref().is_some_and(|r| r.id == id)
    }

    /// Follows `id`, started with `config`.
    fn follow(&mut self, id: String, config: Config, at: SystemTime) {
        self.rented = Some(Rented {
            id,
            config,
            started: at,
            joined: false,
            gone: None,
        });
        self.set(State::Starting, String::new(), at);
    }
}

impl Launcher {
    pub fn new(options: Arc<Options>, slot: usize) -> Launcher {
        Launcher {
            now: Mutex::default(),
            options,
            slot,
            wake: Bell::default(),
        }
    }

    fn time(&self) -> SystemTime {
        (self.options.clock)()
    }

    /// Sets the config. Turning it off stops a running machine on the next
    /// step.
    pub fn configure(&self, config: Config) {
        let at = self.time();
        {
            let mut now = lock(&self.now);
            now.config = config;
            now.retry = None;
            now.backoff = Duration::ZERO;
            now.looked = false;
            if !now.config.enabled {
                if now.rented.is_none() {
                    now.rest(at);
                }
            } else if matches!(now.status.state, State::Off | State::Failed) {
                now.set(State::Asleep, String::new(), at);
            }
        }
        self.kick();
    }

    pub fn status(&self) -> Status {
        lock(&self.now).status.clone()
    }

    /// Asks it to look now, such as when a run is queued.
    pub fn kick(&self) {
        self.wake.ring();
    }

    /// Steps every few seconds until `stop`. A machine still running then
    /// is left to stop itself when idle.
    pub async fn run(&self, cloud: &impl Rents, console: &impl Console, stop: &Stop) {
        let steps = async {
            loop {
                let heard = self.wake.rings();
                self.step(cloud, console).await;
                let _ = timeout(TICK, self.wake.after(heard)).await;
            }
        };
        select(pin!(stop.wait()), pin!(steps)).await;
    }

    /// Stops the machine now, if one runs.
    pub async fn stop(&self, cloud: &impl Rents) -> Result<(), String> {
        let rented = lock(&self.now).rented.clone();
        let Some(rented) = rented else {
            return Ok(());
        };
        cloud.stop(&rented.config, &rented.id).await?;
        let at = self.time();
        let mut now = lock(&self.now);
        if now.rents(&rented.id) {
            now.rented = None;
            now.rest(at);
            // Don't start it again at once for the runs it leaves behind.
            now.retry = at.checked_add(RETRY);
        }
        Ok(())
    }

    fn fail(&self, error: String) {
        let at = self.time();
        lock(&self.now).fail(error, at);
    }

    /// Looks once: at the machine running, or at whether one is wanted.
    pub async fn step(&self, cloud: &impl Rents, console: &impl Console) {
        let (config, rented, looked) = {
            let now = lock(&self.now);
            (now.config.clone(), now.rented.clone(), now.looked)
        };
        if config.worker_id.is_empty() {
            return;
        }
        if let Some(rented) = rented {
            return self.watch(cloud, console, &rented).await;
        }
        if !config.enabled {
            return;
        }
        let Some(p) = provider(&config.provider) else {
            return self.fail(format!(
                "this console can't rent from {:?}",
                config.provider
            ));
        };
        if !looked && self.look(cloud, &config, p).await {
            return;
        }
        if console.online(&config.worker_id) {
            return;
        }
        let at = self.time();
        if lock(&self.now).retry.is_some_and(|retry| at < retry) {
            return;
        }
        match console.wanted(self.slot, &config.worker_id).await {
            Ok(true) => self.start(cloud, config, p).await,
            Ok(false) => {
                let mut now = lock(&self.now);
                if now.status.state != State::Failed {
                    now.set(State::Asleep, String::new(), at);
                }
            }
            Err(error) => log::warn(
                "gpucloud: look at the queue",
                &[("error", error.to_string().into())],
            ),
        }
    }

    /// Looks for a machine that a console which restarted left running;
    /// whether that settles this step.
    async fn look(&self, cloud: &impl Rents, config: &Config, p: &Provider) -> bool {
        let found = match cloud.find(config, &config.worker_id).await {
            Ok(found) => found,
            Err(error) => {
                self.fail(format!("couldn't reach {}: {error}", p.name));
                return true;
            }
        };
        let at = self.time();
        let mut now = lock(&self.now);
        // One set up anew meanwhile is looked for again, where it is now.
        now.looked = now.config == *config;
        match found {
            Some(id) => {
                if now.rented.is_none() {
                    now.follow(id, config.clone(), at);
                }
                true
            }
            None => !now.looked,
        }
    }

    async fn start(&self, cloud: &impl Rents, config: Config, p: &Provider) {
        let machine = match Machine::new(&config, &self.options.extras) {
            Ok(machine) => machine,
            Err(error) => return self.fail(error),
        };
        let at = self.time();
        lock(&self.now).set(State::Starting, String::new(), at);
        log::info(
            "gpucloud: starting a GPU",
            &[
                ("provider", p.id.into()),
                ("gpu", (&config.gpu).into()),
                ("worker_id", (&config.worker_id).into()),
            ],
        );
        let about = [
            ("mimir.gpu_provider", p.id.into()),
            ("mimir.gpu", (&config.gpu).into()),
        ];
        let mut span = mimir_trace::start("rent a GPU", &about);
        let starting = timeout(START_LIMIT, cloud.start(&config, &machine));
        let started = span.around(starting).await;
        let started = started.unwrap_or_else(|_| {
            // It may still come up, so look for it before the next try.
            lock(&self.now).looked = false;
            Err("it took too long".to_owned())
        });
        match &started {
            Ok(id) => span.set("mimir.machine", id),
            Err(why) => span.broke(why),
        }
        drop(span);
        match started {
            Ok(id) => {
                log::info("gpucloud: started", &[("machine", (&id).into())]);
                let at = self.time();
                lock(&self.now).follow(id, config, at);
            }
            Err(error) => self.fail(format!("{} didn't start the machine: {error}", p.name)),
        }
    }

    /// Follows a running machine: notes when its worker joins, notices
    /// when it stops or never joins, and removes it once it is no longer
    /// wanted or has run too long.
    async fn watch(&self, cloud: &impl Rents, console: &impl Console, rented: &Rented) {
        let (config, id) = (&rented.config, rented.id.as_str());
        let Some(p) = provider(&config.provider) else {
            return self.fail(format!(
                "this console can't rent from {:?}",
                config.provider
            ));
        };
        let exited = match cloud.exited(config, id).await {
            Ok(exited) => exited,
            Err(error) => {
                log::warn(
                    "gpucloud: ask about the machine",
                    &[
                        ("provider", p.id.into()),
                        ("machine", id.into()),
                        ("error", error.to_string().into()),
                    ],
                );
                return;
            }
        };
        let online = console.online(&config.worker_id);
        match self.judge(id, exited.is_some(), online) {
            Verdict::Keep => {}
            Verdict::Stopped { joined } => {
                // Remove what is left of it, such as its disk.
                if !p.own_timeout {
                    self.remove(cloud, rented, p).await;
                }
                let at = self.time();
                let mut now = lock(&self.now);
                now.rented = None;
                if joined {
                    log::info(
                        "gpucloud: the GPU stopped",
                        &[("provider", p.id.into()), ("machine", id.into())],
                    );
                    return now.rest(at);
                }
                let how = match exited {
                    Some(Some(code)) => format!("stopped (exit code {code})"),
                    _ => "stopped".to_owned(),
                };
                let error = format!("the machine {how} before it joined; {}", p.logs);
                now.fail(error, at);
            }
            Verdict::NeverJoined => {
                self.remove(cloud, rented, p).await;
                let at = self.time();
                let mut now = lock(&self.now);
                now.rented = None;
                let error = format!(
                    "the machine didn't join within {}; check that it can reach {}, and {}",
                    go_duration(self.options.connect_timeout),
                    config.console_url,
                    p.logs
                );
                now.fail(error, at);
            }
            Verdict::Remove(why) => {
                log::info(
                    &format!("gpucloud: {why}"),
                    &[("provider", p.id.into()), ("machine", id.into())],
                );
                if self.remove(cloud, rented, p).await {
                    let at = self.time();
                    let mut now = lock(&self.now);
                    if now.rents(id) {
                        now.rented = None;
                        now.rest(at);
                    }
                }
            }
        }
    }

    /// Notes what was seen of machine `id`, and says what to do about it.
    fn judge(&self, id: &str, exited: bool, online: bool) -> Verdict {
        let at = self.time();
        let mut now = lock(&self.now);
        let now = &mut *now;
        let Some(rented) = now.rented.as_mut().filter(|r| r.id == id) else {
            return Verdict::Keep; // someone stopped it meanwhile
        };
        let mut arrived = false;
        if online {
            rented.gone = None;
            arrived = !rented.joined;
            rented.joined = true;
        } else if rented.joined && rented.gone.is_none() {
            rented.gone = Some(at);
        }
        let ran = since(at, rented.started);
        let away = rented.gone.map_or(Duration::ZERO, |gone| since(at, gone));
        let hours = u64::try_from(rented.config.max_hours).unwrap_or(0);
        let limit = Duration::from_secs(hours.saturating_mul(3600)).saturating_add(OVERTIME);
        let verdict = if exited {
            Verdict::Stopped {
                joined: rented.joined,
            }
        } else if !now.config.enabled || now.config.provider != rented.config.provider {
            // Its runs go back in the queue.
            Verdict::Remove("renting was turned off or moved; removing the machine")
        } else if !rented.joined && ran > self.options.connect_timeout {
            Verdict::NeverJoined
        } else if away > GONE_GRACE {
            // The worker stopped when idle, and the machine stays.
            Verdict::Remove("the worker left; removing its machine")
        } else if ran > limit {
            // Runs on it resume on a new machine.
            Verdict::Remove("the machine reached its time limit")
        } else {
            Verdict::Keep
        };
        if arrived {
            now.backoff = Duration::ZERO;
            now.set(State::Running, String::new(), at);
        }
        verdict
    }

    /// Removes the machine; whether it did.
    async fn remove(&self, cloud: &impl Rents, rented: &Rented, p: &Provider) -> bool {
        match cloud.stop(&rented.config, &rented.id).await {
            Ok(()) => true,
            Err(error) => {
                log::warn(
                    "gpucloud: stop the machine",
                    &[
                        ("provider", p.id.into()),
                        ("machine", (&rented.id).into()),
                        ("error", error.to_string().into()),
                    ],
                );
                false
            }
        }
    }
}
