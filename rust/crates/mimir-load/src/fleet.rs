// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Workers this program starts, kills and stops itself, so the console's
//! queue, its workers and the hand-over of new weights are under load
//! together.

use std::fs::{create_dir_all, OpenOptions};
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use kinetio::time::sleep;
use kinetio_http::client::Client;
use mimir_api::mimir::v1 as api;

use crate::call::Caller;
use crate::config::Config;
use crate::load::luck;
use crate::prepare::stamp;
use crate::say::{lock, megabytes};

/// One worker process.
struct Worker {
    name: String,
    tasks: &'static str,
    token: String,
    id: String,
    dir: PathBuf,
    now: Mutex<Now>,
}

#[derive(Default)]
struct Now {
    child: Option<Child>,
    killed: usize,
    most: f64,
    last: f64,
}

/// The workers of one load.
pub struct Fleet {
    bin: String,
    server: String,
    workers: Vec<Worker>,
}

impl Fleet {
    /// Makes a token for each worker, starts it, and waits for them all to
    /// say hello.
    pub async fn start(http: &Client, own: &Caller, c: &Config) -> Result<Fleet, String> {
        if c.worker_bin.is_empty() {
            return Err("-train-workers and -serve-workers need -worker-bin, the mimir-server binary to run them with".into());
        }
        let mut f = Fleet {
            bin: c.worker_bin.clone(),
            server: c.server.clone(),
            workers: Vec::new(),
        };
        let r = f.fill(http, own, c).await;
        if let Err(e) = r {
            f.stop(http, own).await;
            return Err(e);
        }
        Ok(f)
    }

    async fn fill(&mut self, http: &Client, own: &Caller, c: &Config) -> Result<(), String> {
        let run = stamp() / 1_000_000_000 % 1_000_000;
        for (n, tasks) in [(c.train_workers, "train"), (c.serve_workers, "serve")] {
            for i in 0..n {
                let name = format!("load-{tasks}-{i}-{run}");
                let q = api::CreateWorkerRequest {
                    name: name.clone(),
                    ..Default::default()
                };
                let made: api::CreateWorkerResponse = own
                    .call(http, "WorkerService/CreateWorker", &q)
                    .await
                    .map_err(|e| format!("create worker {name}: {e}"))?;
                let w = Worker {
                    dir: Path::new(&c.worker_logs).join(&name),
                    name,
                    tasks,
                    token: made.token,
                    id: made.worker.unwrap_or_default().id,
                    now: Mutex::default(),
                };
                let started = self.run(&w);
                self.workers.push(w);
                started?;
            }
        }
        let until = Instant::now() + Duration::from_secs(60);
        loop {
            let all: api::ListWorkersResponse = own
                .call(
                    http,
                    "WorkerService/ListWorkers",
                    &api::ListWorkersRequest::default(),
                )
                .await?;
            let online = |w: &&Worker| all.workers.iter().any(|o| o.online && o.id == w.id);
            let (n, of) = (
                self.workers.iter().filter(online).count(),
                self.workers.len(),
            );
            if n == of {
                eprintln!("{n} workers online");
                return Ok(());
            }
            if Instant::now() > until {
                return Err(format!(
                    "only {n} of {of} workers came online in a minute; see {}",
                    c.worker_logs
                ));
            }
            sleep(Duration::from_millis(500)).await;
        }
    }

    fn run(&self, w: &Worker) -> Result<(), String> {
        let failed = |e: std::io::Error| format!("start worker {}: {e}", w.name);
        create_dir_all(&w.dir).map_err(failed)?;
        let log = w.dir.with_added_extension("log");
        let log = OpenOptions::new()
            .create(true)
            .append(true)
            .open(log)
            .map_err(failed)?;
        let child = Command::new(&self.bin)
            .args(["-role=worker", "-tasks", w.tasks, "-server", &self.server])
            .args(["-token", &w.token, "-name", &w.name, "-data"])
            .arg(&w.dir)
            .stdout(log.try_clone().map_err(failed)?)
            .stderr(log)
            .spawn()
            .map_err(failed)?;
        lock(&w.now).child = Some(child);
        Ok(())
    }

    /// Kills a random worker every so often, as a machine that loses power
    /// does, and starts it again 5 seconds later.
    pub async fn churn(&self, every: Duration) {
        if every.is_zero() || self.workers.is_empty() {
            return;
        }
        let mut r = luck();
        loop {
            sleep(every).await;
            let Some(w) = self.workers.get(r.int_n(self.workers.len())) else {
                continue;
            };
            eprintln!("killing worker {}", w.name);
            {
                let mut now = lock(&w.now);
                now.killed += 1;
                if let Some(mut child) = now.child.take() {
                    let _ = child.kill();
                    let _ = child.wait();
                }
            }
            sleep(Duration::from_secs(5)).await;
            if let Err(e) = self.run(w) {
                eprintln!("{e}");
            }
        }
    }

    /// Reads each worker's memory, where the system says it.
    pub fn sample(&self) {
        for w in &self.workers {
            let mut now = lock(&w.now);
            let Some(id) = now.child.as_ref().map(Child::id) else {
                continue;
            };
            let said = std::fs::read_to_string(format!("/proc/{id}/status"));
            if let Some(b) = said.ok().as_deref().and_then(resident) {
                now.last = b;
                now.most = now.most.max(b);
            }
        }
    }

    /// Stops the workers and takes them off the server.
    pub async fn stop(&self, http: &Client, own: &Caller) {
        for w in &self.workers {
            if let Some(child) = &lock(&w.now).child {
                interrupt(child);
            }
        }
        let until = Instant::now() + Duration::from_secs(15);
        for w in &self.workers {
            let child = lock(&w.now).child.take();
            if let Some(mut child) = child {
                while matches!(child.try_wait(), Ok(None)) && Instant::now() < until {
                    sleep(Duration::from_millis(50)).await;
                }
                let _ = child.kill();
                let _ = child.wait();
            }
            if !w.id.is_empty() {
                let q = api::DeleteWorkerRequest { id: w.id.clone() };
                let _ = own
                    .call::<_, api::DeleteWorkerResponse>(http, "WorkerService/DeleteWorker", &q)
                    .await;
            }
        }
    }

    /// A line for each worker: its name, what it does and how it is.
    pub fn lines(&self) -> Vec<String> {
        let line = |w: &Worker| {
            let now = lock(&w.now);
            format!(
                "  {:<26} {:<6} RSS max {:4.0} MB, last {:4.0} MB, killed {} times",
                w.name,
                w.tasks,
                megabytes(now.most),
                megabytes(now.last),
                now.killed
            )
        };
        self.workers.iter().map(line).collect()
    }
}

/// Asks a program to stop, as Ctrl-C does.
#[cfg(unix)]
fn interrupt(child: &Child) {
    use rustix::process::{kill_process, Pid, Signal};
    if let Some(id) = Pid::from_raw(child.id() as i32) {
        let _ = kill_process(id, Signal::INT);
    }
}

/// Windows has no such way; the wait after it ends in a kill.
#[cfg(not(unix))]
fn interrupt(_: &Child) {}

/// The memory /proc/<id>/status says a program has, in bytes.
fn resident(status: &str) -> Option<f64> {
    let line = status.lines().find_map(|l| l.strip_prefix("VmRSS:"))?;
    let kb: f64 = line.trim().strip_suffix(" kB")?.parse().ok()?;
    Some(kb * 1024.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_is_read() {
        let status = "Name:\tx\nVmRSS:\t   2048 kB\nThreads:\t4\n";
        assert_eq!(resident(status), Some(2_097_152.0));
        assert_eq!(resident("Name:\tx\n"), None);
    }
}
