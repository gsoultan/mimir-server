// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! A store kept in memory and a server that does as the test says, for the
//! tests of the queue.
#![allow(dead_code, clippy::unwrap_used)]

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, SystemTime};

use mimir_runtime::Map;
use mimir_training::exam::Question;
use mimir_training::jobs::{
    Benchmark, Dataset, Job, JobStatus, Level, Model, Origin, Sample, Version,
};
use mimir_training::refresh::tidy;
use mimir_training::runner::Fit;
use mimir_training::settings::TABLE_DEFAULTS;
use mimir_training::{
    DatasetKind, Datasets, Epoch, Error, Host, Jobs, Models, Places, Report, Result, Runner,
    Source, Workers,
};

/// What the store holds.
#[derive(Default)]
pub struct Shelf {
    pub jobs: Vec<Job>,
    /// When a job's next pass is due, and what its last look found.
    pub due: HashMap<String, SystemTime>,
    pub checks: HashMap<String, String>,
    pub reports: HashMap<String, Report>,
    pub workers: HashMap<String, String>,
    pub datasets: HashMap<String, (Dataset, Vec<u8>)>,
    pub benchmarks: Vec<Benchmark>,
    /// What a dataset's query gives.
    pub query: Option<(Vec<u8>, Option<Sample>)>,
    pub models: Vec<(Model, Vec<u8>)>,
    /// Newer versions: the model, whether it went live, and why.
    pub versions: Vec<(String, bool, String)>,
    pub trials: Vec<(String, i32)>,
    pub questions: Vec<Question>,
}

/// What a test does at some point, once.
pub type Then = Mutex<Option<Box<dyn FnOnce() + Send>>>;

fn then(what: &Then) {
    let what = what.lock().unwrap().take();
    if let Some(what) = what {
        what();
    }
}

/// A store and a server in one.
pub struct Office {
    shelf: Mutex<Shelf>,
    /// How often the queue was looked at, and the jobs that ended.
    pub looks: AtomicUsize,
    pub done: Mutex<Vec<JobStatus>>,
    /// Whether runs are taught here, and how many workers one is split
    /// between.
    pub local: AtomicBool,
    pub group: AtomicUsize,
    /// Whether memory is free, the most the server may use, 0 for no limit,
    /// and how far the clock is ahead.
    pub free: AtomicBool,
    pub limit: AtomicI64,
    pub ahead: AtomicUsize,
    /// The ends the store won't take, whether the answer to the next claim
    /// is lost, and whether there is no room for another model.
    pub refuses: Mutex<HashSet<JobStatus>>,
    pub loses: AtomicBool,
    /// Where jobs have their folders, if they have any.
    pub folders: Mutex<Option<PathBuf>>,
    pub full: AtomicBool,
    /// What happens when a job is back in the queue, before the runner
    /// hears that it is, and while everyone is told that one is over.
    pub back: Then,
    pub telling: Then,
}

impl Default for Office {
    fn default() -> Office {
        Office {
            shelf: Mutex::default(),
            looks: AtomicUsize::new(0),
            done: Mutex::default(),
            local: AtomicBool::new(true),
            group: AtomicUsize::new(1),
            free: AtomicBool::new(true),
            limit: AtomicI64::new(0),
            ahead: AtomicUsize::new(0),
            refuses: Mutex::default(),
            loses: AtomicBool::new(false),
            folders: Mutex::default(),
            full: AtomicBool::new(false),
            back: Mutex::default(),
            telling: Mutex::default(),
        }
    }
}

impl Office {
    pub fn shelf(&self) -> MutexGuard<'_, Shelf> {
        self.shelf.lock().unwrap()
    }

    /// A store with a dataset called d.
    pub fn with(csv: impl Into<Vec<u8>>, target: &str, origin: Origin) -> Arc<Office> {
        let office = Office::default();
        let mut d = Dataset {
            id: "d".into(),
            target: target.into(),
            origin,
            ..Dataset::default()
        };
        let csv = csv.into();
        let (rows, known) = tidy(&csv, &d);
        let found = mimir_data::table::parse_table(&rows, target, &HashMap::new(), &known);
        let found = found.unwrap().describe();
        d.rows = found.rows;
        d.columns = found.columns;
        office.shelf().datasets.insert("d".into(), (d, rows));
        Arc::new(office)
    }

    /// Queues a job on d and gives its id.
    pub fn queue(&self, architecture: &str, but: impl FnOnce(&mut Job)) -> String {
        let mut shelf = self.shelf();
        let mut j = Job {
            id: format!("j{}", shelf.jobs.len() + 1),
            name: "Sorter".into(),
            architecture: architecture.into(),
            dataset_id: "d".into(),
            status: JobStatus::Queued,
            settings: TABLE_DEFAULTS,
            ..Job::default()
        };
        but(&mut j);
        let id = j.id.clone();
        shelf.jobs.push(j);
        id
    }

    pub fn status(&self, id: &str) -> JobStatus {
        self.job(id).unwrap().status
    }

    pub fn runner(self: &Arc<Self>, workers: Option<Arc<dyn Workers>>) -> Runner {
        Runner::new(Places {
            jobs: self.clone(),
            datasets: self.clone(),
            models: self.clone(),
            host: self.clone(),
            workers,
        })
    }

    pub fn taught_by(self: &Arc<Self>, fit: Box<Fit>) -> Runner {
        self.runner(None).taught_by(fit)
    }

    pub fn later(&self, d: Duration) {
        let secs = usize::try_from(d.as_secs()).unwrap();
        self.ahead.fetch_add(secs, Ordering::SeqCst);
    }

    fn change(&self, id: &str, to: impl FnOnce(&mut Job)) -> Result<()> {
        let mut shelf = self.shelf();
        let j = shelf.jobs.iter_mut().find(|j| j.id == id);
        to(j.ok_or(Error::NotFound)?);
        Ok(())
    }
}

impl Host for Office {
    fn trains_here(&self) -> bool {
        self.local.load(Ordering::SeqCst)
    }

    fn group_workers(&self) -> usize {
        self.group.load(Ordering::SeqCst)
    }

    fn now(&self) -> SystemTime {
        let ahead = self.ahead.load(Ordering::SeqCst) as u64;
        SystemTime::now() + Duration::from_secs(ahead)
    }

    fn admit(&self, _need: i64) -> bool {
        self.free.load(Ordering::SeqCst)
    }

    fn memory_limit(&self) -> Option<i64> {
        Some(self.limit.load(Ordering::SeqCst)).filter(|&n| n > 0)
    }

    fn done(&self, job: &Job) {
        self.done.lock().unwrap().push(job.status);
        then(&self.telling);
    }

    fn log(&self, level: Level, job: &str, what: &str) {
        println!("{level:?} {job}: {what}");
    }
}

impl Jobs for Office {
    fn reset_running(&self, but: &[String]) -> Result<()> {
        for j in &mut self.shelf().jobs {
            if j.status == JobStatus::Running && !but.contains(&j.id) {
                j.status = JobStatus::Queued;
            }
        }
        Ok(())
    }

    fn claim(&self, but: &[String]) -> Result<Option<Job>> {
        self.looks.fetch_add(1, Ordering::SeqCst);
        let mut shelf = self.shelf();
        let queued = |j: &&mut Job| j.status == JobStatus::Queued && !but.contains(&j.id);
        let claimed = shelf.jobs.iter_mut().find(queued).map(|j| {
            j.status = JobStatus::Running;
            j.clone()
        });
        if self.loses.swap(false, Ordering::SeqCst) {
            return Err(Error::other("the store went away"));
        }
        Ok(claimed)
    }

    fn claim_due(&self, now: SystemTime, lease: Duration, most: usize) -> Result<Vec<Job>> {
        let mut shelf = self.shelf();
        let over = [
            JobStatus::Succeeded,
            JobStatus::Failed,
            JobStatus::Cancelled,
        ];
        let start =
            now - Duration::from_secs(u64::try_from(self.ahead.load(Ordering::SeqCst)).unwrap());
        let Shelf { jobs, due, .. } = &mut *shelf;
        let mut claimed = Vec::new();
        for j in jobs
            .iter()
            .filter(|j| j.repeat_seconds > 0 && over.contains(&j.status))
        {
            let every = Duration::from_secs(u64::try_from(j.repeat_seconds).unwrap());
            let at = due.entry(j.id.clone()).or_insert(start + every);
            if *at <= now && claimed.len() < most {
                *at = now + lease;
                claimed.push(j.clone());
            }
        }
        Ok(claimed)
    }

    fn job(&self, id: &str) -> Result<Job> {
        let shelf = self.shelf();
        let j = shelf.jobs.iter().find(|j| j.id == id);
        j.cloned().ok_or(Error::NotFound)
    }

    fn set_status(&self, id: &str, status: JobStatus, error: &str, model: &str) -> Result<()> {
        if self.refuses.lock().unwrap().contains(&status) {
            return Err(Error::other("the store won't take it"));
        }
        self.change(id, |j| {
            j.status = status;
            j.error = error.into();
            j.model_id = model.into();
        })
    }

    fn move_on(&self, id: &str, from: JobStatus, to: JobStatus) -> Result<bool> {
        if self.refuses.lock().unwrap().contains(&to) {
            return Err(Error::other("the store won't take it"));
        }
        let mut shelf = self.shelf();
        let mut there = shelf.jobs.iter_mut().filter(|j| j.status == from);
        let moved = there.find(|j| j.id == id).map(|j| j.status = to);
        drop(shelf);
        if to == JobStatus::Queued {
            then(&self.back);
        }
        Ok(moved.is_some())
    }

    fn set_worker(&self, id: &str, worker: &str) -> Result<()> {
        self.shelf().workers.insert(id.into(), worker.into());
        Ok(())
    }

    fn set_note(&self, id: &str, note: &str) -> Result<()> {
        self.change(id, |j| j.note = note.into())
    }

    fn set_report(&self, id: &str, report: &Report) -> Result<()> {
        self.shelf().reports.insert(id.into(), report.clone());
        Ok(())
    }

    fn report(&self, id: &str) -> Result<Report> {
        let shelf = self.shelf();
        shelf.reports.get(id).cloned().ok_or(Error::NotFound)
    }

    fn progress(&self, id: &str, _: usize, _: usize, _: usize, history: &[Epoch]) {
        if !history.is_empty() {
            self.change(id, |j| j.history = history.to_vec()).unwrap();
        }
    }

    fn set_check(&self, id: &str, note: &str, next: SystemTime) -> Result<()> {
        let mut shelf = self.shelf();
        shelf.checks.insert(id.into(), note.into());
        shelf.due.insert(id.into(), next);
        Ok(())
    }

    fn hand_over(&self, from: &Job, mut next: Job) -> Result<Job> {
        self.change(&from.id, |j| j.repeat_seconds = 0)?;
        let mut shelf = self.shelf();
        next.id = format!("j{}", shelf.jobs.len() + 1);
        shelf.jobs.push(next.clone());
        Ok(next)
    }

    fn folder(&self, id: &str) -> Option<PathBuf> {
        let folder = self.folders.lock().unwrap().as_ref()?.join(id);
        std::fs::create_dir_all(&folder).unwrap();
        Some(folder)
    }

    fn remove_folder(&self, id: &str) {
        if let Some(all) = &*self.folders.lock().unwrap() {
            let _ = std::fs::remove_dir_all(all.join(id));
        }
    }
}

impl Datasets for Office {
    fn dataset(&self, id: &str) -> Result<Dataset> {
        let shelf = self.shelf();
        let d = shelf.datasets.get(id).map(|(d, _)| d.clone());
        d.ok_or(Error::NotFound)
    }

    fn source(&self, d: &Dataset) -> Result<Source> {
        let shelf = self.shelf();
        let (_, file) = shelf.datasets.get(&d.id).ok_or(Error::NotFound)?;
        Ok(Source {
            kind: DatasetKind::Table,
            file: file.clone().into(),
            target: d.target.clone(),
            columns: d.columns.clone(),
            ..Source::default()
        })
    }

    fn benchmarks(&self, _: &str) -> Result<Vec<Benchmark>> {
        Ok(self.shelf().benchmarks.clone())
    }

    fn fetch(&self, _: &Dataset, _: &Dataset) -> Result<(Vec<u8>, Option<Sample>)> {
        let rows = self.shelf().query.clone();
        rows.ok_or_else(|| Error::other("no such host"))
    }

    fn keep_raw(&self, _: &Dataset, _: &[u8]) -> Result<()> {
        Ok(())
    }

    fn replace(&self, d: Dataset, rows: &[u8]) -> Result<Dataset> {
        let mut shelf = self.shelf();
        let kept = (d.clone(), rows.to_vec());
        shelf.datasets.insert(d.id.clone(), kept);
        Ok(d)
    }

    fn create(&self, mut d: Dataset, _: &Dataset, rows: &[u8]) -> Result<Dataset> {
        d.id = d.name.clone();
        self.replace(d, rows)
    }
}

impl Models for Office {
    fn model(&self, id: &str) -> Result<Model> {
        let shelf = self.shelf();
        let m = shelf.models.iter().find(|(m, _)| m.id == id);
        m.map(|(m, _)| m.clone()).ok_or(Error::NotFound)
    }

    fn weights(&self, id: &str) -> Result<Map> {
        let shelf = self.shelf();
        let m = shelf.models.iter().find(|(m, _)| m.id == id);
        let (_, w) = m.ok_or(Error::NotFound)?;
        Ok(Map::from_bytes(w)?)
    }

    fn create(&self, m: &Model, weights: &[u8]) -> Result<String> {
        if self.full.load(Ordering::SeqCst) {
            return Err(Error::other("no space left on device"));
        }
        let mut shelf = self.shelf();
        let id = format!("m{}", shelf.models.len() + 1);
        let m = Model {
            id: id.clone(),
            ..m.clone()
        };
        shelf.models.push((m, weights.to_vec()));
        Ok(id)
    }

    fn add_version(
        &self,
        id: &str,
        m: &Model,
        weights: &[u8],
        live: bool,
        note: &str,
    ) -> Result<Version> {
        let mut shelf = self.shelf();
        let held = shelf.models.iter_mut().find(|(m, _)| m.id == id);
        let held = held.ok_or(Error::NotFound)?;
        if live {
            let was = held.0.clone();
            *held = (
                Model {
                    id: was.id,
                    cutoff: was.cutoff,
                    new_version_share: was.new_version_share,
                    ..m.clone()
                },
                weights.to_vec(),
            );
        }
        shelf.versions.push((id.into(), live, note.into()));
        let number = shelf.versions.iter().filter(|v| v.0 == id).count() + 1;
        Ok(Version {
            id: format!("{id}-v{number}"),
            number: i64::try_from(number).unwrap(),
        })
    }

    fn start_trial(&self, _: &str, version: &str, share: i32) -> Result<()> {
        self.shelf().trials.push((version.into(), share));
        Ok(())
    }

    fn questions(&self, _: &str) -> Result<Vec<Question>> {
        Ok(self.shelf().questions.clone())
    }
}

/// How these jobs ended, each way once.
pub fn ends(office: &Office, ids: &[String]) -> HashSet<JobStatus> {
    ids.iter().map(|id| office.status(id)).collect()
}
