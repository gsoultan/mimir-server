// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Starts a machine when training waits for one, and keeps track of it.
//!
//! A machine costs money for as long as it runs, so none is forgotten. One
//! that has to go is asked to again and again until it is gone, and after a
//! start that failed, which may have made a machine all the same, the
//! provider is asked for one before another is rented.

use mimir_log as log;
use std::pin::pin;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use kinetio::future::select;
use kinetio::time::timeout;

use super::claims::{same_account, Claims, Taken};
use super::config::Config;
use super::machine::{machine_name, Machine};
use super::providers::{provider, Provider};
use super::{Console, Found, Options, Rents};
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

/// How long before its hours are up a machine is let go. Its provider, or
/// the machine itself, ends it once they are, and its runs would seem to
/// have lost their worker.
const EARLY: Duration = Duration::from_secs(5 * 60);

/// The shortest and longest wait after a failure.
const RETRY: Duration = Duration::from_secs(60);
const LONGEST_RETRY: Duration = Duration::from_secs(30 * 60);

/// The longest one machine may take to be started, waiting for a GPU to
/// be free included.
const START_LIMIT: Duration = Duration::from_secs(45 * 60);

/// The most places kept to look for a machine in. A person who changes the
/// settings that often while no provider answers has the first forgotten.
const PLACES: usize = 16;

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
    /// The machines that couldn't be stopped, however often the provider
    /// was asked, and what it said. Someone has to stop them there.
    pub stuck: String,
}

/// When to try again what failed: later each time, so that a mistake in
/// the setup doesn't start machine after machine, and a provider that is
/// down isn't asked over and over.
#[derive(Debug, Clone, Copy, Default)]
struct Again {
    at: Option<SystemTime>,
    /// How long the last wait was.
    wait: Duration,
}

impl Again {
    /// Whether it is time. No wait is longer than the longest, so when more
    /// is left the clock was put back.
    fn due(&self, now: SystemTime) -> bool {
        let left = self.at.and_then(|at| at.duration_since(now).ok());
        left.is_none_or(|left| left.is_zero() || left > LONGEST_RETRY)
    }

    /// It failed: waits longer than the last time.
    fn later(&mut self, now: SystemTime) {
        self.wait = (self.wait * 2).clamp(RETRY, LONGEST_RETRY);
        self.at = now.checked_add(self.wait);
    }

    /// Nothing failed, but it shouldn't be at once either.
    fn soon(&mut self, now: SystemTime) {
        self.at = now.checked_add(RETRY);
    }

    /// At once, though it waits longer still should that fail too.
    fn at_once(&mut self) {
        self.at = None;
    }

    /// Whether it failed more than once: a minute later it mostly works.
    fn keeps_failing(&self) -> bool {
        self.wait > RETRY
    }
}

/// The machine that was started, or found, and works here.
#[derive(Clone)]
struct Rented {
    machine: Found,
    /// The config it was started with: what it was rented by must stop it.
    config: Config,
    /// When it was started, or found.
    started: SystemTime,
    /// An earlier run of the server started it.
    found: bool,
    /// Its worker linked since it started.
    joined: bool,
    /// When a worker that joined was last seen gone.
    gone: Option<SystemTime>,
}

/// A machine that has to go, kept until it is gone.
struct Leaving {
    id: String,
    config: Config,
    again: Again,
    /// Why it couldn't be removed.
    error: String,
}

impl Leaving {
    fn is(&self, id: &str, config: &Config) -> bool {
        self.id == id && self.config.provider == config.provider
    }
}

/// Where a machine may run that nothing here knows of.
struct Place {
    config: Config,
    /// A start failed there, so that one may well run.
    doubt: bool,
    again: Again,
    /// Why the provider couldn't be asked.
    error: String,
}

/// Whether a machine started with one config is found with the other.
fn same_place(a: &Config, b: &Config) -> bool {
    a.worker_id == b.worker_id && same_account(a, b)
}

/// What people call the provider of `config`.
fn provider_name(config: &Config) -> &str {
    provider(&config.provider).map_or(&config.provider, |p| p.name)
}

#[derive(Default)]
struct Now {
    config: Config,
    status: Status,
    rented: Option<Rented>,
    /// None is started where one of these is, so there is at most one that
    /// was started at each provider, and those found besides, one at a
    /// time.
    leaving: Vec<Leaving>,
    /// At most [`PLACES`].
    places: Vec<Place>,
    /// When another may be started, after a failure.
    retry: Again,
    /// How often someone stopped it by hand, which a start still under way
    /// notices by.
    halts: usize,
}

/// Rents one machine. Any core may ask about it and set it up; one core
/// steps it.
pub(super) struct Launcher {
    now: Mutex<Now>,
    options: Arc<Options>,
    slot: usize,
    /// Every machine in `now` is in here too, as this launcher's.
    claims: Arc<Claims>,
    wake: Bell,
}

/// What a look at a running machine calls for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Verdict {
    Keep,
    /// It stopped, or `early` when its worker hadn't joined yet.
    Stopped {
        early: bool,
    },
    /// Its worker never came.
    NeverJoined,
    /// Its hours are as good as up.
    OutOfHours(Duration),
    /// It isn't wanted any more: it was turned off or moved, or its worker
    /// left.
    Remove(&'static str),
}

/// How long ago `then` was; nothing when the clock went back.
fn since(now: SystemTime, then: SystemTime) -> Duration {
    now.duration_since(then).unwrap_or_default()
}

/// A length of time, such as 15m0s.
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
            .map(|r| r.machine.id.clone())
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

    /// Notes a failure, and waits before another machine is started.
    fn fail(&mut self, error: String, at: SystemTime) {
        log::warn(&format!("gpucloud: {error}"), &[]);
        self.retry.later(at);
        self.set(State::Failed, error, at);
    }

    /// Follows a machine started with `config`, or `found` where that rents.
    fn follow(&mut self, machine: Found, config: Config, found: bool, at: SystemTime) {
        self.rented = Some(Rented {
            machine,
            config,
            started: at,
            found,
            joined: false,
            gone: None,
        });
        self.set(State::Starting, String::new(), at);
    }

    /// Has a machine removed, at the next step that can.
    fn leave(&mut self, id: String, config: Config) {
        self.leaving.push(Leaving {
            id,
            config,
            again: Again::default(),
            error: String::new(),
        });
    }

    /// Whether machines are started where `config` says.
    fn rents_at(&self, config: &Config) -> bool {
        self.config.enabled && same_place(&self.config, config)
    }

    fn place(&self, config: &Config) -> Option<usize> {
        let mut places = self.places.iter();
        places.position(|p| same_place(&p.config, config))
    }

    /// Has the provider asked whether a machine runs there that nothing
    /// here knows of. Without a worker there is nothing to know one by, and
    /// with another console's, it isn't ours.
    fn look_at(&mut self, config: &Config) -> Option<&mut Place> {
        let known = !config.worker_id.is_empty() && !config.copied;
        if !known || provider(&config.provider).is_none() {
            return None;
        }
        let at = self.place(config).unwrap_or_else(|| {
            if self.places.len() >= PLACES {
                let sure = self.places.iter().position(|p| !p.doubt);
                self.places.remove(sure.unwrap_or(0));
            }
            self.places.push(Place {
                config: config.clone(),
                doubt: false,
                again: Again::default(),
                error: String::new(),
            });
            self.places.len() - 1
        });
        self.places.get_mut(at)
    }

    /// Has what kept failing tried again at once. A place where a start
    /// failed just now keeps its minute: the provider may not list a machine
    /// sooner, and one that isn't found isn't looked for again.
    fn hurry(&mut self) {
        for place in self.places.iter_mut().filter(|p| !p.error.is_empty()) {
            place.again.at_once();
        }
        for machine in &mut self.leaving {
            machine.again.at_once();
        }
    }

    /// The machines that can't be removed, and those that may run unseen
    /// where the provider can't be asked, with what it says.
    fn stuck(&self) -> String {
        let leaving = self.leaving.iter().filter(|m| m.again.keeps_failing());
        let leaving = leaving.map(|m| {
            let name = provider_name(&m.config);
            format!("{} on {name}: {}", m.id, m.error)
        });
        let unseen = self.places.iter();
        let unseen = unseen.filter(|p| p.doubt && p.again.keeps_failing());
        let unseen = unseen.map(|p| {
            let (id, name) = (machine_name(&p.config.worker_id), provider_name(&p.config));
            format!("{id} on {name}, if it started: {}", p.error)
        });
        leaving.chain(unseen).collect::<Vec<_>>().join("; ")
    }
}

impl Launcher {
    pub fn new(options: Arc<Options>, slot: usize, claims: Arc<Claims>) -> Launcher {
        Launcher {
            now: Mutex::default(),
            options,
            slot,
            claims,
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
            now.retry = Again::default();
            // One may run there from before the server restarted.
            now.look_at(&config);
            // What kept failing may work with what was changed.
            now.hurry();
            now.config = config;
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
        let now = lock(&self.now);
        Status {
            stuck: now.stuck(),
            ..now.status.clone()
        }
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

    /// Stops the machine now, if one runs, and tries those that couldn't be
    /// stopped before once more. One that can't be, or that may run where
    /// the provider can't be asked, is an error, and is tried again by the
    /// steps to come.
    pub async fn stop(&self, cloud: &impl Rents) -> Result<(), String> {
        {
            let at = self.time();
            let mut now = lock(&self.now);
            now.halts = now.halts.wrapping_add(1);
            if let Some(rented) = now.rented.take() {
                now.leave(rented.machine.id, rented.config);
                now.rest(at);
                // Don't start it again at once for the runs it leaves behind.
                now.retry.soon(at);
            }
            now.hurry();
        }
        self.clear(cloud).await;
        self.kick(); // looks for one that may run unseen
        let now = lock(&self.now);
        let left = now.leaving.iter().map(|m| m.error.as_str());
        let unseen = now.places.iter().filter(|p| p.doubt);
        let left = left.chain(unseen.map(|p| p.error.as_str()));
        let left: Vec<&str> = left.filter(|e| !e.is_empty()).collect();
        if left.is_empty() {
            Ok(())
        } else {
            Err(left.join("\n"))
        }
    }

    fn fail(&self, error: String) {
        let at = self.time();
        lock(&self.now).fail(error, at);
    }

    /// Looks once: for machines nothing here knows of, at those that have
    /// to go, and at the one running or whether one is wanted.
    pub async fn step(&self, cloud: &impl Rents, console: &impl Console) {
        self.look(cloud).await;
        self.clear(cloud).await;
        let (config, rented) = {
            let now = lock(&self.now);
            (now.config.clone(), now.rented.clone())
        };
        match rented {
            Some(rented) => self.watch(cloud, console, &rented).await,
            None => self.offer(cloud, console, config).await,
        }
        self.clear(cloud).await;
    }

    /// Starts a machine if a run waits for one and it may.
    async fn offer(&self, cloud: &impl Rents, console: &impl Console, config: Config) {
        if console.online(&config.worker_id) || !self.may_start() {
            return;
        }
        let Some(p) = provider(&config.provider) else {
            return self.fail(format!(
                "this console can't rent from {:?}",
                config.provider
            ));
        };
        match console.wanted(self.slot, &config.worker_id).await {
            Ok(true) => self.start(cloud, config, p).await,
            Ok(false) => {
                let at = self.time();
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

    /// Whether another machine may be started: renting is on and nothing
    /// failed just now, and no other can be running at the provider, which
    /// would cost money beside it.
    fn may_start(&self) -> bool {
        let at = self.time();
        let now = lock(&self.now);
        let config = &now.config;
        config.enabled
            && !config.worker_id.is_empty()
            && now.retry.due(at)
            && !now.places.iter().any(|p| same_place(&p.config, config))
            && !now
                .leaving
                .iter()
                .any(|m| m.config.provider == config.provider)
    }

    /// Asks the providers for machines nothing here knows of: one that a
    /// server which restarted left running, or that a start which seemed to
    /// fail made after all.
    async fn look(&self, cloud: &impl Rents) {
        let at = self.time();
        let due: Vec<Config> = {
            let now = lock(&self.now);
            // Where one works it would be found, until it is gone.
            let works = |c: &Config| {
                let rented = now.rented.as_ref();
                rented.is_some_and(|r| same_place(&r.config, c))
            };
            let due = now.places.iter().filter(|p| p.again.due(at));
            let due = due.map(|p| &p.config).filter(|c| !works(c));
            due.cloned().collect()
        };
        for config in due {
            match cloud.find(&config, &config.worker_id).await {
                Ok(found) => self.looked(&config, found),
                Err(error) => self.unasked(&config, error),
            }
        }
    }

    /// Notes what a provider said when it was asked for machines. The one
    /// that is this launcher's is followed where machines are rented now, and
    /// removed elsewhere.
    fn looked(&self, config: &Config, found: Vec<Found>) {
        let at = self.time();
        let mut now = lock(&self.now);
        let here = now.rents_at(config) && now.rented.is_none();
        let taken = self.claims.take(self.slot, config, found, here);
        let place = now.place(config).map(|i| now.places.remove(i));
        let again = place.as_ref().map(|p| p.again).unwrap_or_default();
        if here && place.is_some_and(|p| !p.error.is_empty()) {
            now.rest(at); // it can be reached again
        }
        let machine = match taken {
            Taken::Ours(machine) => machine,
            Taken::None => return,
            Taken::Undecided => {
                if let Some(place) = now.look_at(config) {
                    place.again = again;
                    place.again.later(at);
                }
                return;
            }
        };
        log::info(
            "gpucloud: found a machine from before",
            &[
                ("provider", (&config.provider).into()),
                ("machine", (&machine.id).into()),
            ],
        );
        if here {
            let config = now.config.clone();
            now.follow(machine, config, true, at);
        } else {
            now.leave(machine.id, config.clone());
        }
    }

    /// Notes that a provider couldn't be asked. It is asked again for as
    /// long as machines are rented there or one may well run, and else for
    /// about an hour: its key may be gone for good.
    fn unasked(&self, config: &Config, error: String) {
        let at = self.time();
        let mut now = lock(&self.now);
        let error = format!("couldn't reach {}: {error}", provider_name(config));
        let here = now.rents_at(config);
        if here && now.rented.is_none() {
            now.fail(error.clone(), at);
        } else {
            log::warn(&format!("gpucloud: {error}"), &[]);
        }
        let Some(i) = now.place(config) else {
            return;
        };
        if let Some(place) = now.places.get_mut(i) {
            place.again.later(at);
            place.error = error;
            if !here && !place.doubt && place.again.wait >= LONGEST_RETRY {
                now.places.remove(i);
            }
        }
    }

    async fn start(&self, cloud: &impl Rents, config: Config, p: &Provider) {
        let machine = match Machine::new(&config, &self.options.extras) {
            Ok(machine) => machine,
            Err(error) => return self.fail(error),
        };
        let at = self.time();
        let halts = {
            let mut now = lock(&self.now);
            now.set(State::Starting, String::new(), at);
            now.halts
        };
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
        let started = started.unwrap_or_else(|_| Err("it took too long".to_owned()));
        match &started {
            Ok(id) => span.set("mimir.machine", id),
            Err(why) => span.broke(why),
        }
        drop(span);
        let at = self.time();
        let mut now = lock(&self.now);
        match started {
            Ok(id) => {
                log::info("gpucloud: started", &[("machine", (&id).into())]);
                self.claims.started(self.slot, &config, &id);
                if now.halts == halts {
                    now.follow(Found::sure(id), config, false, at);
                } else {
                    // Someone stopped it while it was being started.
                    now.leave(id, config);
                    now.rest(at);
                    now.retry.soon(at);
                }
            }
            Err(error) => {
                // It may have been made all the same, or be on its way.
                if let Some(place) = now.look_at(&config) {
                    place.doubt = true;
                    place.again.soon(at);
                }
                now.fail(format!("{} didn't start the machine: {error}", p.name), at);
            }
        }
    }

    /// Follows a running machine: notes when its worker joins, notices
    /// when it stops or never joins, and lets it go once it is no longer
    /// wanted or its hours are up.
    async fn watch(&self, cloud: &impl Rents, console: &impl Console, rented: &Rented) {
        let (config, id) = (&rented.config, rented.machine.id.as_str());
        let about = [
            ("provider", (&config.provider).into()),
            ("machine", id.into()),
        ];
        let exited = match cloud.exited(config, id).await {
            Ok(exited) => exited,
            // It is judged by what is known here: one whose hours are up has
            // to go even so.
            Err(error) => {
                let mut about = about.to_vec();
                about.push(("error", error.into()));
                log::warn("gpucloud: ask about the machine", &about);
                None
            }
        };
        let online = if rented.machine.shared {
            // Another worker may be the one that learns on it.
            let mut workers = self.claims.may_be_on(config).into_iter();
            workers.any(|w| console.online(&w))
        } else {
            console.online(&config.worker_id)
        };
        let logs = provider(&config.provider).map_or("", |p| p.logs);
        match self.judge(id, exited.is_some(), online) {
            Verdict::Keep => {}
            Verdict::Stopped { early: false } => {
                log::info("gpucloud: the GPU stopped", &about);
                self.part(id, true, None);
            }
            Verdict::Stopped { early: true } => {
                let how = match exited {
                    Some(Some(code)) => format!("stopped (exit code {code})"),
                    _ => "stopped".to_owned(),
                };
                let error = format!("the machine {how} before it joined; {logs}");
                self.part(id, true, Some(error));
            }
            Verdict::NeverJoined => {
                let error = format!(
                    "the machine didn't join within {}; check that it can reach {}, and {logs}",
                    go_duration(self.options.connect_timeout),
                    config.console_url,
                );
                self.part(id, false, Some(error));
            }
            Verdict::OutOfHours(hours) => {
                log::info("gpucloud: the machine reached its time limit", &about);
                console.leaving(&config.worker_id, Some(hours));
                self.part(id, false, None);
            }
            Verdict::Remove(why) => {
                log::info(&format!("gpucloud: {why}"), &about);
                console.leaving(&config.worker_id, None);
                self.part(id, false, None);
            }
        }
    }

    /// Notes what was seen of machine `id`, and says what to do about it.
    fn judge(&self, id: &str, exited: bool, online: bool) -> Verdict {
        let at = self.time();
        let mut now = lock(&self.now);
        let now = &mut *now;
        let Some(rented) = now.rented.as_mut().filter(|r| r.machine.id == id) else {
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
        let hours = Duration::from_secs(hours.saturating_mul(3600));
        let verdict = if exited {
            Verdict::Stopped {
                early: !rented.joined && !rented.found,
            }
        } else if !now.config.enabled || now.config.provider != rented.config.provider {
            // Its runs go back in the queue.
            Verdict::Remove("renting was turned off or moved; removing the machine")
        } else if now.config.worker_id != rented.config.worker_id {
            Verdict::Remove("its worker was removed; removing the machine")
        } else if !rented.joined && ran > self.options.connect_timeout {
            Verdict::NeverJoined
        } else if away > GONE_GRACE {
            // The worker stopped when idle, and the machine stays.
            Verdict::Remove("the worker left; removing its machine")
        } else if ran.saturating_add(EARLY) >= hours {
            Verdict::OutOfHours(hours)
        } else {
            Verdict::Keep
        };
        if arrived {
            now.retry = Again::default();
            now.set(State::Running, String::new(), at);
        }
        verdict
    }

    /// Follows machine `id` no longer: it stopped by itself, or has to go.
    /// `wrong` says what went wrong, if anything did.
    fn part(&self, id: &str, stopped: bool, wrong: Option<String>) {
        let at = self.time();
        let mut now = lock(&self.now);
        let Some(rented) = now.rented.take_if(|r| r.machine.id == id) else {
            return; // someone stopped it meanwhile
        };
        let own_timeout = provider(&rented.config.provider).is_some_and(|p| p.own_timeout);
        if stopped && own_timeout {
            self.claims.gone(&rented.config, id);
            // There may be another, from a start that seemed to fail.
            now.look_at(&rented.config);
        } else {
            // Of one that stopped something may be left, such as its disk.
            now.leave(rented.machine.id, rented.config);
        }
        match wrong {
            Some(error) => now.fail(error, at),
            None => now.rest(at),
        }
    }

    /// Removes the machines that have to go, but for those that couldn't be
    /// just now.
    async fn clear(&self, cloud: &impl Rents) {
        let at = self.time();
        let due: Vec<(String, Config)> = {
            let now = lock(&self.now);
            let due = now.leaving.iter().filter(|m| m.again.due(at));
            due.map(|m| (m.id.clone(), m.config.clone())).collect()
        };
        for (id, config) in due {
            let removed = self.remove(cloud, &config, &id).await;
            let at = self.time();
            let mut now = lock(&self.now);
            let about = [
                ("provider", (&config.provider).into()),
                ("machine", (&id).into()),
            ];
            match removed {
                Ok(()) => {
                    log::info("gpucloud: removed the machine", &about);
                    now.leaving.retain(|m| !m.is(&id, &config));
                    self.claims.gone(&config, &id);
                    // There may be another, from a start that seemed to fail.
                    now.look_at(&config);
                }
                Err(error) => {
                    let mut about = about.to_vec();
                    about.push(("error", error.to_string().into()));
                    log::warn("gpucloud: stop the machine", &about);
                    let machine = now.leaving.iter_mut().find(|m| m.is(&id, &config));
                    if let Some(machine) = machine {
                        machine.again.later(at);
                        machine.error = error;
                    }
                }
            }
        }
    }

    /// Removes a machine by what it was rented with. A key that no longer
    /// works may have been replaced since, so then the new one is tried.
    async fn remove(&self, cloud: &impl Rents, config: &Config, id: &str) -> Result<(), String> {
        let first = cloud.stop(config, id).await;
        let renewed = {
            let now = &lock(&self.now).config;
            let same = now.token_id == config.token_id && now.token_secret == config.token_secret;
            (now.provider == config.provider && !same).then(|| Config {
                token_id: now.token_id.clone(),
                token_secret: now.token_secret.clone(),
                ..config.clone()
            })
        };
        match (first, renewed) {
            (Err(_), Some(renewed)) => cloud.stop(&renewed, id).await,
            (first, _) => first,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_fails_is_tried_again_later_each_time() {
        let start = SystemTime::UNIX_EPOCH + Duration::from_secs(1 << 30);
        let (mut again, mut now) = (Again::default(), start);
        assert!(again.due(now) && !again.keeps_failing());
        for minutes in [1, 2, 4, 8, 16, 30, 30] {
            again.later(now);
            let wait = Duration::from_secs(minutes * 60);
            assert!(!again.due(now + wait - Duration::from_secs(1)));
            now += wait;
            assert!(again.due(now), "{minutes}");
        }
        assert!(again.keeps_failing());
        // The clock was put back by more than any wait.
        again.later(now);
        assert!(again.due(start));
        again.at_once();
        assert!(again.due(now) && again.keeps_failing());
    }
}
