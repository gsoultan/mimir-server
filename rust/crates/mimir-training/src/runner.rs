// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The queue of jobs: it takes queued jobs, several at once, has each taught
//! here or by a worker, and notes how each ended. Jobs that keep learning get
//! their next pass once it is due.
//!
//! It works on threads of its own and blocks, so a server gives it one
//! thread to [`Runner::run`] on. What it stores and asks goes through the
//! traits in [`crate::jobs`]; what one job does is in `pass.rs`.
//!
//! Memory: one run at a time is taught in this process, at most
//! [`REFRESHES_AT_ONCE`] datasets are fetched at once, and at most
//! [`DUE_AT_ONCE`] due jobs wait to be.

use std::any::Any;
use std::collections::{HashMap, VecDeque};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::{Builder, Scope};
use std::time::{Duration, Instant, SystemTime};

use mimir_arch::{starting, Architecture};

use crate::error::{Error, Result};
use crate::group::{splits, splittable};
use crate::jobs::{Datasets, Host, Job, JobStatus, Jobs, Level, Models, Origin, Workers};
use crate::refresh::{
    fetch_need, next_job, refresh, waits, CLAIM_LEASE, MEMORY_RETRY, REFRESHES_AT_ONCE,
};
use crate::settings::{DatasetKind, Epoch};
use crate::task::{self, Follow, Outcome, Task};
use crate::tries::Try;
pub use crate::tries::MAX_SERVER_STOPS;

/// The fewest jobs that run at once when no number is set.
pub const DEFAULT_JOBS: usize = 2;

/// How long memory may stay critical before a server should call
/// [`Runner::stop_for_memory`]. Until then runs here go on in smaller
/// pieces (see [`Host::room`]).
pub const DEFAULT_STOP_AFTER: Duration = Duration::from_secs(60);

/// How many times a run may be stopped for memory before it fails: one
/// that needs more than the machine can spare would otherwise start over
/// for ever.
pub const MAX_LOW_MEMORY_STOPS: usize = 3;

/// How many times a run may lose the worker teaching it before it fails.
/// One that takes its worker down with it, or that no worker stays for long
/// enough, would otherwise be taught from the beginning for ever. A worker
/// the server let go itself doesn't count, nor does the server stopping.
pub const MAX_LOST_WORKERS: usize = 3;

/// How long a run may find no memory to be sent to a worker: there may never
/// be as much. From then on it is taught here, or fails where that isn't
/// wanted. The time that other runs learn doesn't count, for what they hold
/// comes free when they end.
pub const MAX_WITHOUT_ROOM: Duration = Duration::from_secs(30 * 60);

/// How long nothing new is taught here after a run was stopped for memory,
/// so that answering questions gets the memory back first.
const MEMORY_PAUSE: Duration = Duration::from_secs(60);

/// How often the queue is looked at when nothing asks for it.
const TICK: Duration = Duration::from_secs(5);

/// How long a thread waits for another before it looks again whether the
/// server is stopping or allows more at once.
const LOOK_AGAIN: Duration = Duration::from_secs(1);

/// The most due jobs claimed at a time.
pub const DUE_AT_ONCE: usize = 100;

/// What a job's page says when its run broke in a way it never should.
const BROKE: &str = "Training stopped with an internal error. It has been logged; try again, and report it if it keeps happening.";

/// What teaches a task in this process: [`task::fit`], but in tests.
pub type Fit = dyn Fn(&Task<'_>, &dyn Follow) -> Result<Outcome> + Send + Sync;

/// The places a queue works with. One type may be several of them.
#[derive(Clone)]
pub struct Places {
    pub jobs: Arc<dyn Jobs>,
    pub datasets: Arc<dyn Datasets>,
    pub models: Arc<dyn Models>,
    pub host: Arc<dyn Host>,
    /// None when no other machine can teach.
    pub workers: Option<Arc<dyn Workers>>,
}

/// Takes queued jobs and has them taught, several at once.
pub struct Runner {
    pub(crate) at: Places,
    at_once: usize,
    /// The most threads a run here computes on; 0 for one a CPU.
    threads: usize,
    fit: Box<Fit>,
    stopping: AtomicBool,
    state: Mutex<State>,
    /// Something in state changed, or the server is stopping.
    changed: Condvar,
}

#[derive(Default)]
struct State {
    /// Someone asked for the queue to be looked at.
    kicked: bool,
    /// Some jobs may be marked running that don't run: a server that
    /// stopped left them, or the answer to a claim was lost on its way
    /// here.
    lost: bool,
    /// Jobs holding a slot, and those that run.
    active: usize,
    running: HashMap<String, Arc<Run>>,
    /// The job taught in this process now. Only one is at a time: each
    /// uses every core, so more would only add memory.
    here: Option<String>,
    /// What each queued job was stopped by so far.
    stops: HashMap<String, Stops>,
    /// Jobs that came back to the queue, which aren't claimed again at
    /// once.
    cooling: HashMap<String, Pause>,
    /// Set when a run is stopped for memory: nothing starts here.
    paused: Option<Pause>,
    /// Jobs whose next pass is to be prepared, and the threads that do.
    due: VecDeque<Job>,
    refreshing: usize,
}

impl State {
    /// Whether this is the run of its job that runs now: the job may have
    /// been resumed since.
    fn runs(&self, job: &str, run: &Arc<Run>) -> bool {
        let now = self.running.get(job);
        now.is_some_and(|now| Arc::ptr_eq(now, run))
    }

    /// Forgets what a job was stopped by: it is over, or starts afresh.
    fn forget(&mut self, job: &str) {
        self.stops.remove(job);
        self.cooling.remove(job);
    }
}

/// How often a job went back in the queue for each reason that fails it in
/// the end.
#[derive(Default)]
struct Stops {
    /// It was stopped for memory.
    memory: usize,
    /// Its worker went away.
    worker: usize,
    /// There was no memory to send it to one, for the first time then.
    no_room: Option<SystemTime>,
    /// There never was, so this process teaches it.
    stays_here: bool,
}

/// A while that began at some time.
#[derive(Clone, Copy)]
struct Pause {
    from: SystemTime,
    lasts: Duration,
}

impl Pause {
    /// Whether it still lasts. It is over, too, when the clock was put
    /// back to before it began.
    fn on(&self, now: SystemTime) -> bool {
        now.duration_since(self.from)
            .is_ok_and(|past| past < self.lasts)
    }
}

/// A job that runs.
#[derive(Default)]
struct Run {
    /// A person stopped it. That stands, whatever else stops it.
    cancelled: AtomicBool,
    /// It was stopped to get its memory back.
    short: AtomicBool,
    /// It has begun to learn.
    learns: AtomicBool,
    /// This try of it, until its end is stored or the server is told to stop.
    tried: Mutex<Option<Try>>,
}

impl Run {
    fn tried(&self) -> MutexGuard<'_, Option<Try>> {
        self.tried.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Whatever happens to the server from here on isn't held against it.
    fn forget_try(&self) {
        *self.tried() = None;
    }
}

/// While this is there, a run only waits, and the server going down isn't held
/// against it.
pub(crate) struct Waits<'a>(&'a Run);

impl Drop for Waits<'_> {
    fn drop(&mut self) {
        if let Some(tried) = &*self.0.tried() {
            tried.go_on();
        }
    }
}

/// Follows a job's run for the queue.
#[derive(Clone, Copy)]
pub(crate) struct Following<'a> {
    runner: &'a Runner,
    job: &'a str,
    run: &'a Run,
    /// What it learned is here, and only has to be stored.
    learned: bool,
}

impl Following<'_> {
    /// The same run once it has learned, which may have taken days. From
    /// here on only a person stops it: storing takes a moment, for which a
    /// server that stops waits.
    pub fn storing(self) -> Self {
        Following {
            learned: true,
            ..self
        }
    }

    /// To be held while the run waits for its turn, or for a worker to teach
    /// it.
    pub fn waits(&self) -> Waits<'_> {
        if let Some(tried) = &*self.run.tried() {
            tried.rest();
        }
        Waits(self.run)
    }
}

impl Follow for Following<'_> {
    fn progress(&self, epoch: usize, step: usize, steps: usize, history: &[Epoch]) {
        self.run.learns.store(true, Ordering::Relaxed);
        let jobs = &self.runner.at.jobs;
        jobs.progress(self.job, epoch, step, steps, history);
    }

    fn stopped(&self) -> bool {
        let told = |stop: &AtomicBool| stop.load(Ordering::Relaxed);
        let stops = || told(&self.run.short) || self.runner.is_stopping();
        told(&self.run.cancelled) || (!self.learned && stops())
    }

    fn room(&self) -> Option<usize> {
        self.runner.at.host.room()
    }
}

/// A job's place among those that run at once, given back when dropped.
struct Slot<'a>(&'a Runner);

impl Drop for Slot<'_> {
    fn drop(&mut self) {
        self.0.state().active -= 1;
        self.0.changed.notify_all();
    }
}

/// The turn to teach in this process, given back when dropped.
struct Turn<'a>(&'a Runner);

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        self.0.state().here = None;
        self.0.changed.notify_all();
    }
}

/// How a job that has ended is left.
struct End {
    status: JobStatus,
    error: String,
    model: String,
}

impl End {
    fn new(status: JobStatus, error: impl Into<String>) -> End {
        End {
            status,
            error: error.into(),
            model: String::new(),
        }
    }
}

impl Runner {
    /// A queue over these places, for as many jobs at once as the workers
    /// have room for and one here, and at least [`DEFAULT_JOBS`].
    pub fn new(at: Places) -> Runner {
        Runner {
            at,
            at_once: 0,
            threads: 0,
            fit: Box::new(task::fit),
            stopping: AtomicBool::new(false),
            state: Mutex::default(),
            changed: Condvar::new(),
        }
    }

    /// The same queue for this many jobs at once, 0 for the usual number.
    #[must_use]
    pub fn jobs_at_once(mut self, n: usize) -> Runner {
        self.at_once = n;
        self
    }

    /// The same queue with each run here computing on at most this many
    /// threads, 0 for one a CPU, so that a server keeps some of its CPUs
    /// for answering.
    #[must_use]
    pub fn threads(mut self, n: usize) -> Runner {
        self.threads = n;
        self
    }

    /// The same queue with something else to teach the runs here, for
    /// tests.
    #[must_use]
    pub fn taught_by(mut self, fit: Box<Fit>) -> Runner {
        self.fit = fit;
        self
    }

    /// Works the queue until [`Runner::stop`] is called, then waits for
    /// the jobs that run, which stop where they are and go back in the
    /// queue for the next start.
    pub fn run(&self) {
        self.state().lost = true;
        std::thread::scope(|scope| {
            while !self.is_stopping() {
                self.put_back_lost();
                self.schedule(scope);
                // Jobs set aside because nobody can run them now are
                // looked at again next time.
                self.drain(scope, &mut Vec::new());
                self.rest();
            }
        });
    }

    /// Prepares the passes that are due, runs every queued job once and
    /// waits for them.
    pub fn tick(&self) {
        std::thread::scope(|scope| self.schedule(scope));
        let mut aside = Vec::new();
        std::thread::scope(|scope| {
            while !self.drain(scope, &mut aside) {
                self.wait_for_slot();
            }
        });
    }

    /// Has [`Runner::run`] return once the jobs that run have stopped. A
    /// runner that was stopped doesn't start again.
    pub fn stop(&self) {
        // Set while the state is held, so no thread misses it between
        // looking and waiting.
        let state = self.state();
        self.stopping.store(true, Ordering::Release);
        let runs: Vec<_> = state.running.values().cloned().collect();
        drop(state);
        self.changed.notify_all();
        // One that takes longer to notice than the server waits for it is cut
        // off, which says nothing about it.
        for run in runs {
            run.forget_try();
        }
    }

    pub(crate) fn is_stopping(&self) -> bool {
        self.stopping.load(Ordering::Acquire)
    }

    /// Asks for the queue to be looked at now, as when a job was added or
    /// a worker connected.
    pub fn kick(&self) {
        self.state().kicked = true;
        self.changed.notify_all();
    }

    /// Stops a job that runs, for a person, and says whether it did run. What
    /// one that waits was stopped by so far doesn't count any more, should it
    /// be resumed.
    pub fn cancel(&self, job: &str) -> bool {
        let runs = self.stop_job(job, |run| &run.cancelled);
        if !runs {
            self.state().forget(job);
        }
        runs
    }

    /// Stops the run taught in this process, if any, and puts it back in
    /// the queue, to carry on from its checkpoint once there is memory. A
    /// server that watches its memory calls this when it has stayed
    /// critical for [`DEFAULT_STOP_AFTER`]. Runs on workers are left
    /// alone; each worker watches its own.
    pub fn stop_for_memory(&self) {
        let Some(job) = self.state().here.clone() else {
            return;
        };
        let what = "memory stayed critical; stopping the run here, which goes back in the queue";
        self.log(Level::Warn, &job, what);
        self.stop_job(&job, |run| &run.short);
    }

    fn stop_job(&self, job: &str, why: impl Fn(&Run) -> &AtomicBool) -> bool {
        let state = self.state();
        let run = state.running.get(job);
        if let Some(run) = run {
            why(run).store(true, Ordering::Relaxed);
        }
        self.changed.notify_all();
        run.is_some()
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn wait<'a>(&'a self, state: MutexGuard<'a, State>, most: Duration) -> MutexGuard<'a, State> {
        let woken = self.changed.wait_timeout(state, most);
        woken.unwrap_or_else(PoisonError::into_inner).0
    }

    pub(crate) fn log(&self, level: Level, job: &str, what: &str) {
        self.at.host.log(level, job, &format!("training: {what}"));
    }

    /// Notes something about a job. That it can't be is only logged: the
    /// run itself goes on.
    pub(crate) fn note(&self, job: &str, what: &str, noted: Result<()>) {
        if let Err(e) = noted {
            self.log(Level::Warn, job, &format!("couldn't store {what}: {e}"));
        }
    }

    /// Stores how a job is left, and says whether it is. An end the store
    /// refuses, such as one with words it can't hold, becomes a failure of
    /// the server's.
    fn set_status(&self, job: &str, end: &mut End) -> bool {
        let set = |end: &End| {
            let jobs = &self.at.jobs;
            let set = match end.status {
                // Unless a person has cancelled it.
                JobStatus::Queued => jobs
                    .move_on(job, JobStatus::Running, end.status)
                    .map(|_| ()),
                status => jobs.set_status(job, status, &end.error, &end.model),
            };
            let stored = set.is_ok();
            self.note(job, "the run's status", set);
            stored
        };
        if set(end) {
            return true;
        }
        if end.status == JobStatus::Queued || self.is_stopping() {
            return false;
        }
        *end = End::new(JobStatus::Failed, BROKE);
        set(end)
    }

    /// Stores how a run ended and takes it off the list of those that run,
    /// and says whether that is stored: else its job, which still counts as
    /// running, goes back in the queue. To be called before anyone is told:
    /// that may take minutes, and a person may resume the job meanwhile.
    fn close(&self, job: &str, run: &Arc<Run>, end: &mut End) -> bool {
        let stored = self.set_status(job, end);
        let waits = end.status == JobStatus::Queued;
        run.forget_try();
        self.leave(job, run, waits);
        // Said once it isn't on the list: until then it isn't put back.
        let mut state = self.state();
        state.lost |= !stored;
        if stored && !waits {
            state.forget(job);
        }
        stored
    }

    /// Takes a run off the list of those that run. Nobody stops it from here
    /// on, and whoever did while its job went back to where it waits doesn't
    /// want it taught again.
    fn leave(&self, job: &str, run: &Arc<Run>, waits: bool) {
        let mut state = self.state();
        if state.runs(job, run) {
            state.running.remove(job);
        }
        drop(state);
        if waits && run.cancelled.load(Ordering::Relaxed) {
            let (from, to) = (JobStatus::Queued, JobStatus::Cancelled);
            let moved = self.at.jobs.move_on(job, from, to);
            self.note(job, "that the run is cancelled", moved.map(|_| ()));
        }
    }

    /// Puts jobs that are marked running and don't run back in the queue,
    /// when there may be some.
    fn put_back_lost(&self) {
        let mut state = self.state();
        // Taken before it is looked who runs: a run lost from here on says
        // so again.
        if !std::mem::take(&mut state.lost) {
            return;
        }
        let running: Vec<String> = state.running.keys().cloned().collect();
        drop(state);
        if let Err(e) = self.at.jobs.reset_running(&running) {
            self.state().lost = true;
            self.log(Level::Error, "", &format!("reset running jobs: {e}"));
        }
    }

    /// Waits for a kick, the server to stop, or [`TICK`].
    fn rest(&self) {
        let until = Instant::now() + TICK;
        let mut state = self.state();
        while !state.kicked && !self.is_stopping() {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            state = self.wait(state, left);
        }
        state.kicked = false;
    }

    /// Waits until a job may start, or the server is stopping.
    fn wait_for_slot(&self) {
        while !self.is_stopping() {
            let most = self.limit();
            let state = self.state();
            if state.active < most {
                return;
            }
            drop(self.wait(state, LOOK_AGAIN));
        }
    }

    /// How many jobs may run at once now.
    fn limit(&self) -> usize {
        if self.at_once > 0 {
            return self.at_once;
        }
        let there = self.at.workers.as_ref().map_or(0, |w| w.slots());
        let here = usize::from(self.at.host.trains_here());
        there.saturating_add(here).max(DEFAULT_JOBS)
    }

    fn slot(&self) -> Option<Slot<'_>> {
        let most = self.limit();
        let mut state = self.state();
        let free = state.active < most;
        if free {
            state.active += 1;
        }
        drop(state);
        free.then(|| Slot(self))
    }

    /// Starts queued jobs, each on a thread of its own, and says whether
    /// it came to the end of the queue: else every slot is taken. Jobs
    /// nobody can run now go on `aside`, so that one waiting for a worker
    /// that is away doesn't hold up the rest.
    fn drain<'scope, 'env>(
        &'env self,
        scope: &'scope Scope<'scope, 'env>,
        aside: &mut Vec<String>,
    ) -> bool {
        while !self.is_stopping() {
            let Some(slot) = self.slot() else {
                return false;
            };
            // Runs just handed back for memory are left alone too. They
            // come back while this goes on, so they are read each time.
            let mut but = self.cooling();
            but.extend_from_slice(aside);
            // Another server started on this database by mistake puts what
            // runs here back in the queue.
            but.extend(self.state().running.keys().cloned());
            let j = match self.at.jobs.claim(&but) {
                Ok(Some(j)) => j,
                Ok(None) => return true,
                Err(e) => {
                    self.state().lost = true;
                    self.log(Level::Error, "", &format!("claim job: {e}"));
                    return true;
                }
            };
            let id = j.id.clone();
            if !self.can_run(&j) {
                if !self.set_status(&id, &mut End::new(JobStatus::Queued, "")) {
                    self.state().lost = true;
                }
                aside.push(id);
            } else if !self.start(scope, j, slot) {
                aside.push(id);
            }
        }
        true
    }

    /// Whether someone can run j now. Else it stays queued for when a
    /// worker connects or comes free, or there is memory here.
    fn can_run(&self, j: &Job) -> bool {
        let workers = self.workers_for(&j.id);
        (j.run_on.is_empty() && self.ready_here())
            || workers.is_some_and(|w| w.can_train(&j.architecture, &j.run_on))
    }

    /// The workers that may teach a job, if there are any.
    pub(crate) fn workers_for(&self, job: &str) -> Option<&dyn Workers> {
        let workers = self.at.workers.as_deref()?;
        let stays_here = self.state().stops.get(job).is_some_and(|s| s.stays_here);
        (!stays_here).then_some(workers)
    }

    /// Whether a run may start in this process now.
    fn ready_here(&self) -> bool {
        let host = &self.at.host;
        if !host.trains_here() || !host.admit(0) {
            return false;
        }
        let paused = self.state().paused;
        !paused.is_some_and(|p| p.on(host.now()))
    }

    /// The jobs that came back just now, which stay in the queue for a
    /// while: claimed again at once, a run handed back by a worker short
    /// on memory, or one nobody is free for, would go round and round.
    fn cooling(&self) -> Vec<String> {
        let now = self.at.host.now();
        let mut state = self.state();
        state.cooling.retain(|_, p| p.on(now));
        state.cooling.keys().cloned().collect()
    }

    /// Leaves a job that came back alone for a while.
    fn cool(&self, job: &str, lasts: Duration) -> Pause {
        let from = self.at.host.now();
        let pause = Pause { from, lasts };
        self.state().cooling.insert(job.to_owned(), pause);
        pause
    }

    /// Runs j on a thread of its own; false when none can be had, and j is
    /// back in the queue.
    fn start<'scope, 'env>(
        &'env self,
        scope: &'scope Scope<'scope, 'env>,
        j: Job,
        slot: Slot<'env>,
    ) -> bool {
        let id = j.id.clone();
        let run = Arc::new(Run::default());
        self.state().running.insert(id.clone(), Arc::clone(&run));
        let ours = Arc::clone(&run);
        let work = move || {
            let ran = catch_unwind(AssertUnwindSafe(|| self.work(&j, &run)));
            if let Err(p) = ran {
                // A run that breaks fails alone; the rest carries on.
                self.log(Level::Error, &j.id, &format!("broke: {}", said(&*p)));
                // One that broke when its end was stored keeps that end.
                if self.state().runs(&j.id, &run) {
                    self.close(&j.id, &run, &mut End::new(JobStatus::Failed, BROKE));
                }
            }
            drop(slot);
            // Jobs set aside while everyone was busy may run now.
            self.kick();
        };
        match Builder::new()
            .name("training".into())
            .spawn_scoped(scope, work)
        {
            Ok(_) => true,
            Err(e) => {
                self.log(Level::Error, &id, &format!("no thread to run it on: {e}"));
                self.close(&id, &ours, &mut End::new(JobStatus::Queued, ""));
                false
            }
        }
    }

    /// Whether a job is still to run. A person may have cancelled it when it
    /// was claimed and nothing ran yet that could be stopped.
    fn wanted(&self, job: &str) -> bool {
        match self.at.jobs.job(job) {
            Ok(j) => j.status == JobStatus::Running,
            Err(e) => e != Error::NotFound,
        }
    }

    /// Runs j to its end and notes how it ended.
    fn work(&self, j: &Job, run: &Arc<Run>) {
        if !self.wanted(&j.id) {
            // Its job says how it is, and may be anyone's by now.
            self.log(Level::Info, &j.id, "cancelled before it began");
            self.leave(&j.id, run, true);
            return;
        }
        let mut end = match self.tries(j, run) {
            true => self.run_job(j, run),
            false => {
                let what = "failed: the server kept going down with it";
                self.log(Level::Error, &j.id, what);
                End::new(JobStatus::Failed, format!("The server stopped {MAX_SERVER_STOPS} times during this run, so it wasn't started again. It may need more memory than there is: train it on a worker with more memory, or use fewer rows or a smaller model. If something else stopped the server, resume the run."))
            }
        };
        if !self.close(&j.id, run, &mut end) {
            // It runs again from its checkpoint, and finds the model it
            // made. The store may need a moment first.
            self.cool(&j.id, TICK);
            return;
        }
        if end.status == JobStatus::Queued {
            return;
        }
        let made = end.status == JobStatus::Succeeded;
        if let Some(workers) = &self.at.workers {
            workers.settled(&j.id, made);
        }
        if made {
            self.at.jobs.remove_folder(&j.id);
        }
        if j.study_of.is_empty() {
            if let Ok(done) = self.at.jobs.job(&j.id) {
                self.at.host.done(&done);
            }
        }
    }

    /// Counts one more try of j until its end is stored, and says whether it
    /// may be tried: false when the server went down in too many before.
    fn tries(&self, j: &Job, run: &Run) -> bool {
        let folder = self.at.jobs.folder(&j.id);
        let mut tried = run.tried();
        let Some(begun) = Try::begin(folder.as_deref(), j.history.len()) else {
            return false;
        };
        // None is counted that the server is told to stop in.
        *tried = (!self.is_stopping()).then_some(begun);
        true
    }

    /// Has j's model made, and says how that leaves its job.
    fn run_job(&self, j: &Job, run: &Run) -> End {
        self.log(Level::Info, &j.id, "start");
        let follow = Following {
            runner: self,
            job: &j.id,
            run,
            learned: false,
        };
        let made = match self.threads {
            0 => self.traced(j, &follow),
            n => looma::with_max_threads(n, || self.traced(j, &follow)),
        };
        self.end(j, run, made)
    }

    /// Runs j as a trace of its own: reading the examples, where it is
    /// taught, and keeping the model.
    fn traced(&self, j: &Job, follow: &Following<'_>) -> Result<String> {
        let about = [
            ("mimir.job_id", (&j.id).into()),
            ("mimir.architecture", (&j.architecture).into()),
        ];
        let mut span = mimir_trace::start("training run", &about);
        let made = span.within(|| self.train(j, follow));
        span.set("mimir.model_id", made.as_deref().unwrap_or_default());
        if let Err(e) = &made {
            span.broke(e);
        }
        made
    }

    /// How a run that made this, or failed to, leaves its job.
    fn end(&self, j: &Job, run: &Run, made: Result<String>) -> End {
        let e = match made {
            Ok(model) => {
                let made = match model.is_empty() {
                    true => "done".to_owned(), // a study
                    false => format!("done: model {model}"),
                };
                self.log(Level::Info, &j.id, &made);
                return End {
                    model,
                    ..End::new(JobStatus::Succeeded, "")
                };
            }
            Err(e) => e,
        };
        if run.cancelled.load(Ordering::Relaxed) {
            self.log(Level::Info, &j.id, "cancelled");
            return End::new(JobStatus::Cancelled, "");
        }
        let queued = |level, why: &str| {
            let what = format!("{why}; back in the queue");
            self.log(level, &j.id, &what);
            End::new(JobStatus::Queued, "")
        };
        let soon = |level, why: &str| {
            self.cool(&j.id, TICK);
            queued(level, why)
        };
        let short = run.short.load(Ordering::Relaxed) || matches!(e, Error::LowMemory(_));
        let without_room = self.without_room(&j.id, &e);
        match e {
            // With its checkpoint, the next start picks it up.
            _ if self.is_stopping() => queued(Level::Info, "the server is stopping"),
            _ if short => {
                let stops = self.stopped_for_memory(&j.id);
                if stops < MAX_LOW_MEMORY_STOPS {
                    // It carries on from its checkpoint once there is room.
                    return queued(Level::Warn, "stopped to keep memory for serving");
                }
                self.log(Level::Error, &j.id, "failed: kept running out of memory");
                End::new(JobStatus::Failed, format!("This run needed more memory than could be spared, and was stopped {stops} times to keep the server answering. Train it on a worker with more memory, use fewer rows or a smaller model, or raise -memory-limit."))
            }
            Error::HeldBack => soon(Level::Info, "memory is short here"),
            Error::NoRoom(need) => {
                if without_room < MAX_WITHOUT_ROOM {
                    return soon(Level::Info, "no memory to send it to a worker");
                }
                // Slower, but better than never. The code of a custom kind
                // is only on the workers.
                let known = mimir_arch::lookup(&j.architecture).is_some();
                if known && j.run_on.is_empty() && self.at.host.trains_here() {
                    self.state()
                        .stops
                        .entry(j.id.clone())
                        .or_default()
                        .stays_here = true;
                    return soon(
                        Level::Warn,
                        "never memory to send it to a worker, so it is taught here",
                    );
                }
                let what = "failed: no memory to send it to a worker";
                self.log(Level::Error, &j.id, what);
                End::new(JobStatus::Failed, format!("Sending this run to a worker takes about {need} of the server's memory, and there hasn't been that much for half an hour. Raise -memory-limit or give the server more memory, or use fewer rows or a smaller model, then train again."))
            }
            Error::WorkerLost(_) => {
                let lost = self.lost_its_worker(&j.id);
                if lost < MAX_LOST_WORKERS {
                    return soon(Level::Warn, "the worker went away");
                }
                self.log(Level::Error, &j.id, "failed: kept losing its worker");
                End::new(JobStatus::Failed, format!("The worker teaching this run went away {lost} times before it was done. Check under Settings → Workers that the worker stays on, keeps its connection and has enough memory, then train again."))
            }
            Error::LetGo => soon(Level::Info, "its worker was let go"),
            // A worker could take it when it was claimed, but another job
            // got there first or the worker left.
            Error::NoWorker => soon(Level::Info, "no worker free"),
            e => {
                self.log(Level::Error, &j.id, &format!("failed: {e}"));
                End::new(JobStatus::Failed, friendly(&e))
            }
        }
    }

    /// Counts a stop of a job for memory, holds back teaching here for a
    /// while, and gives how many stops it has had.
    fn stopped_for_memory(&self, job: &str) -> usize {
        let pause = self.cool(job, MEMORY_PAUSE);
        let mut state = self.state();
        state.paused = Some(pause);
        let stops = state.stops.entry(job.to_owned()).or_default();
        stops.memory += 1;
        stops.memory
    }

    /// For how long there has been no memory to send a job to a worker, when
    /// its run ended with e; no time at all when it ended for another reason
    /// or others learn now.
    fn without_room(&self, job: &str, e: &Error) -> Duration {
        let now = self.at.host.now();
        let mut state = self.state();
        match e {
            Error::NoRoom(_) => {}
            // A worker that leaves before it is asked for room says nothing
            // about that: machines that come and go would have it wait for
            // ever.
            Error::NoWorker => return Duration::ZERO,
            _ => {
                if let Some(stops) = state.stops.get_mut(job) {
                    stops.no_room = None;
                }
                return Duration::ZERO;
            }
        }
        let mut others = state.running.iter().filter(|(id, _)| *id != job);
        let learns = others.any(|(_, run)| run.learns.load(Ordering::Relaxed));
        let stops = state.stops.entry(job.to_owned()).or_default();
        let since = stops.no_room.filter(|_| !learns).unwrap_or(now);
        stops.no_room = Some(since);
        now.duration_since(since).unwrap_or_default()
    }

    /// Counts a worker that went away while it taught a job, and gives how
    /// many did.
    fn lost_its_worker(&self, job: &str) -> usize {
        let mut state = self.state();
        let stops = state.stops.entry(job.to_owned()).or_default();
        stops.worker += 1;
        stops.worker
    }

    /// Teaches t in this process, when it is its turn and memory allows.
    pub(crate) fn teach_here(
        &self,
        job: &str,
        t: &Task<'_>,
        follow: &Following<'_>,
    ) -> Result<Outcome> {
        let mut span = mimir_trace::start("train here", &[("mimir.job_id", job.into())]);
        let taught = span.within(|| self.teach_in_turn(job, t, follow));
        if let Err(e) = &taught {
            span.broke(e);
        }
        taught
    }

    fn teach_in_turn(&self, job: &str, t: &Task<'_>, follow: &Following<'_>) -> Result<Outcome> {
        let _turn = self.turn(job, follow)?;
        // Memory may have run short while it waited.
        if !self.ready_here() {
            return Err(Error::HeldBack);
        }
        if t.source.kind == DatasetKind::Mnist {
            self.at.host.digits(&t.source.digits, follow)?;
        }
        let ready = starting::of(&t.arch.name)
            .map(|known| self.at.host.ready_made(known, follow))
            .transpose()?;
        let t = &Task {
            ready: ready.as_deref(),
            ..t.clone()
        };
        catch_unwind(AssertUnwindSafe(|| (self.fit)(t, follow))).unwrap_or_else(|p| {
            let what = said(&*p);
            self.log(Level::Error, job, &format!("broke: {what}"));
            Err(Error::Broke(what.to_owned()))
        })
    }

    /// Waits for the turn to teach in this process.
    fn turn(&self, job: &str, follow: &Following<'_>) -> Result<Turn<'_>> {
        if let Some(turn) = self.take_turn(self.state(), job) {
            return Ok(turn);
        }
        let _waits = follow.waits();
        let mut state = self.state();
        while state.here.is_some() {
            if follow.stopped() {
                return Err(Error::Stopped);
            }
            state = self.wait(state, LOOK_AGAIN);
        }
        self.take_turn(state, job).ok_or(Error::Stopped)
    }

    /// The turn, when nobody has it.
    fn take_turn(&self, mut state: MutexGuard<'_, State>, job: &str) -> Option<Turn<'_>> {
        let free = state.here.is_none();
        if free {
            state.here = Some(job.to_owned());
        }
        drop(state);
        free.then(|| Turn(self))
    }

    /// How many workers j, of kind a on a table of so many rows, is split
    /// between, and whether it asked for that many itself: else it is the
    /// server's number, when the table is big enough for it to help. Below
    /// 2 it isn't split.
    pub(crate) fn group_size(&self, j: &Job, a: &Architecture, rows: usize) -> (usize, bool) {
        match j.settings.workers {
            _ if !splittable(a) => (1, false),
            0 if splits(a, rows) => (self.at.host.group_workers(), false),
            0 => (1, false),
            n => (n, n > 1),
        }
    }

    /// Claims the keep-learning jobs whose next pass is due and prepares
    /// each beside the queue, so that a slow database never holds it up.
    fn schedule<'scope, 'env>(&'env self, scope: &'scope Scope<'scope, 'env>) {
        let now = self.at.host.now();
        let due = match self.at.jobs.claim_due(now, CLAIM_LEASE, DUE_AT_ONCE) {
            Ok(due) => due,
            Err(e) => {
                self.log(Level::Error, "", &format!("due jobs: {e}"));
                Vec::new()
            }
        };
        let mut state = self.state();
        state.due.extend(due);
        let free = REFRESHES_AT_ONCE.saturating_sub(state.refreshing);
        let more = state.due.len().min(free);
        state.refreshing += more;
        drop(state);
        for _ in 0..more {
            let thread = Builder::new().name("new-rows".into());
            if let Err(e) = thread.spawn_scoped(scope, || self.prepare_due()) {
                self.state().refreshing -= 1;
                self.log(Level::Error, "", &format!("no thread to fetch on: {e}"));
            }
        }
    }

    /// Prepares passes until none is due.
    fn prepare_due(&self) {
        while let Some(j) = self.next_due() {
            if let Err(p) = catch_unwind(AssertUnwindSafe(|| self.next_pass(&j))) {
                let what = format!("preparing the next pass broke: {}", said(&*p));
                self.log(Level::Error, &j.id, &what);
            }
        }
    }

    fn next_due(&self) -> Option<Job> {
        let mut state = self.state();
        // The claims of those left when the server stops run out, and the
        // next start does them.
        let next = state.due.pop_front().filter(|_| !self.is_stopping());
        if next.is_none() {
            state.refreshing -= 1;
        }
        next
    }

    /// Fetches a keep-learning job's examples again and queues its next
    /// pass or, when it waits for new rows that haven't come, notes what
    /// it found and when it looks again.
    fn next_pass(&self, j: &Job) {
        let (rows, stale) = match self.new_rows(j) {
            Some(found) => found,
            None => {
                self.log(
                    Level::Warn,
                    &j.id,
                    "short of memory to fetch new rows; trying again soon",
                );
                let says = "The server was short of memory to fetch new rows, so it will look again in a few minutes.";
                return self.look_again(j, says, MEMORY_RETRY);
            }
        };
        if self.is_stopping() {
            return;
        }
        if let Some(why) = waits(j, rows, stale.as_ref()) {
            let every = u64::try_from(j.repeat_seconds).unwrap_or(0);
            return self.look_again(j, &why, Duration::from_secs(every));
        }
        let next = match self.at.jobs.hand_over(j, next_job(j, rows)) {
            Ok(next) => next,
            // Someone deleted it, or taught its model, while its rows were
            // fetched.
            Err(Error::NotFound) => return,
            Err(e) => return self.log(Level::Error, &j.id, &format!("queue next pass: {e}")),
        };
        if let Some(e) = stale {
            let says =
                format!("Couldn't fetch new rows ({e}), so it learned from the rows already here.");
            let noted = self.at.jobs.set_note(&next.id, &says);
            self.note(&next.id, "the run's note", noted);
        }
        self.log(
            Level::Info,
            &j.id,
            &format!("next pass queued: {}", next.id),
        );
        self.kick();
    }

    /// How many rows j's dataset has once they are fetched again, and why
    /// they couldn't be; it then learns from those already here. None when
    /// memory is too short to fetch them.
    fn new_rows(&self, j: &Job) -> Option<(i64, Option<Error>)> {
        let datasets = &*self.at.datasets;
        let Ok(d) = datasets.dataset(&j.dataset_id) else {
            return Some((j.trained_rows, None));
        };
        let rows = d.rows;
        if d.origin == Origin::Upload {
            return Some((rows, None));
        }
        if !self.at.host.admit(fetch_need(&d)) {
            return None;
        }
        match refresh(datasets, d) {
            Ok(d) => Some((d.rows, None)),
            Err(e) => {
                let what = format!("refresh before next pass: {e}");
                self.log(Level::Warn, &j.id, &what);
                Some((rows, Some(e)))
            }
        }
    }

    fn look_again(&self, j: &Job, why: &str, after: Duration) {
        let now = self.at.host.now();
        let next = now.checked_add(after).unwrap_or(now);
        let noted = self.at.jobs.set_check(&j.id, why, next);
        self.note(&j.id, "what it found", noted);
    }
}

/// An error in words for the job's page.
fn friendly(e: &Error) -> String {
    match e {
        Error::Table(_) => e.to_string(),
        Error::TimedOut => "Training took too long and was stopped.".to_owned(),
        Error::OutOfHours(hours) => {
            let limit = match hours {
                1 => "1 hour".to_owned(),
                n => format!("{n} hours"),
            };
            format!("The rented GPU reached its limit of {limit} before this run was done. Raise \"Longest per machine\" under Settings → Workers, pick a faster GPU, or learn from fewer rows or in fewer passes, then train again.")
        }
        Error::Broke(_) => BROKE.to_owned(),
        e => format!("Training stopped with an error: {e}"),
    }
}

/// What a panic said.
fn said(p: &(dyn Any + Send)) -> &str {
    let text = p.downcast_ref::<String>().map(String::as_str);
    text.or_else(|| p.downcast_ref::<&str>().copied())
        .unwrap_or("no message")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_are_put_in_words() {
        let of = |e: Error| friendly(&e);
        assert_eq!(
            of(Error::table("too few rows")),
            "training: bad table: too few rows"
        );
        assert_eq!(
            of(Error::TimedOut),
            "Training took too long and was stopped."
        );
        assert_eq!(of(Error::Broke("index".into())), BROKE);
        let hours = |n| of(Error::OutOfHours(n));
        assert_eq!(hours(6), "The rented GPU reached its limit of 6 hours before this run was done. Raise \"Longest per machine\" under Settings → Workers, pick a faster GPU, or learn from fewer rows or in fewer passes, then train again.");
        assert!(
            hours(1).contains("its limit of 1 hour before"),
            "{}",
            hours(1)
        );
        assert_eq!(
            of(Error::other("the disk is full")),
            "Training stopped with an error: the disk is full"
        );
    }
}
