// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What a worker's machine is doing, for its page on the server:
//! worker/stats.go. CPU use is the share of time busy since the last
//! reading.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use mimir_api::mimir::v1 as pb;

use crate::memguard::{field, Guard};

/// A window shorter than this is mostly noise.
const WINDOW: Duration = Duration::from_secs(2);

/// Measures the machine. Reading takes a few small files of /proc and
/// the disk's own numbers, so it runs off the core.
#[derive(Debug, Clone)]
pub(crate) struct Sampler {
    dir: PathBuf,
    started: Instant,
    memory: Guard,
    cpu: Option<Cpu>,
    at: Instant,
    last: f64,
}

/// Total and idle CPU time since the machine started, in ticks.
#[derive(Debug, Clone, Copy)]
struct Cpu {
    total: u64,
    idle: u64,
}

fn read(path: &str) -> String {
    std::fs::read_to_string(path).unwrap_or_default()
}

fn cpu_times(stat: &str) -> Option<Cpu> {
    let mut fields = stat.lines().next()?.split_whitespace();
    if fields.next() != Some("cpu") {
        return None;
    }
    let ticks: Vec<u64> = fields.map(|f| f.parse().unwrap_or(0)).collect();
    if ticks.len() < 4 {
        return None;
    }
    let sum = |v: &[u64]| v.iter().fold(0u64, |n, t| n.saturating_add(*t));
    Some(Cpu {
        total: sum(&ticks),
        idle: sum(ticks.get(3..5).or(ticks.get(3..)).unwrap_or(&[])), // idle and iowait
    })
}

impl Sampler {
    pub fn new(dir: PathBuf, memory: Guard) -> Sampler {
        let now = Instant::now();
        Sampler {
            dir,
            started: now,
            memory,
            cpu: cpu_times(&read("/proc/stat")),
            at: now,
            last: 0.0,
        }
    }

    pub fn read(&mut self) -> pb::Stats {
        self.read_cpu(cpu_times(&read("/proc/stat")));
        let meminfo = read("/proc/meminfo");
        let total = field(&meminfo, "MemTotal").unwrap_or(0);
        let free = field(&meminfo, "MemAvailable").unwrap_or(0);
        let (disk_used, disk_total) = self.disk();
        let load = read("/proc/loadavg");
        let load = load.split(' ').next().and_then(|v| v.parse().ok());
        pb::Stats {
            cpu_percent: self.last,
            memory_used_bytes: total - free,
            memory_total_bytes: total,
            disk_used_bytes: disk_used,
            disk_total_bytes: disk_total,
            uptime_seconds: i64::try_from(self.started.elapsed().as_secs()).unwrap_or(i64::MAX),
            load_average: load.unwrap_or(0.0),
            memory_pressure: self.memory.level().number(),
            memory_budget_bytes: self.memory.limit(),
        }
    }

    #[allow(clippy::cast_precision_loss)] // a share needs no exact ticks
    fn read_cpu(&mut self, now: Option<Cpu>) {
        let Some(now) = now.filter(|_| self.at.elapsed() >= WINDOW) else {
            return;
        };
        if let Some(then) = self.cpu {
            let total = now.total.saturating_sub(then.total);
            if total > 0 && now.idle >= then.idle {
                let busy = total.saturating_sub(now.idle - then.idle);
                self.last = 100.0 * busy as f64 / total as f64;
            }
        }
        self.cpu = Some(now);
        self.at = Instant::now();
    }

    /// Used and total space on the disk holding the data folder.
    fn disk(&self) -> (i64, i64) {
        let Ok(disk) = rustix::fs::statvfs(&self.dir) else {
            return (0, 0);
        };
        let bytes =
            |blocks: u64| i64::try_from(blocks.saturating_mul(disk.f_frsize)).unwrap_or(i64::MAX);
        let total = bytes(disk.f_blocks);
        (total - bytes(disk.f_bfree), total)
    }
}

/// The machine's memory in bytes, 0 where it can't be read.
pub(crate) fn machine_memory() -> i64 {
    field(&read("/proc/meminfo"), "MemTotal").unwrap_or(0)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn cpu_use_is_the_share_since_the_last_reading() {
        let mut sampler = Sampler::new(std::env::temp_dir(), Guard::default());
        sampler.cpu = cpu_times("cpu  100 0 100 700 100 0 0\ncpu0 1 2 3 4\n");
        let later = cpu_times("cpu  150 0 100 850 100 0 0\n");
        sampler.read_cpu(later); // too soon to say
        assert!(sampler.last.abs() < 1e-9);
        sampler.at -= WINDOW;
        sampler.read_cpu(later);
        assert!((sampler.last - 25.0).abs() < 1e-9);
        assert!(cpu_times("intr 1").is_none() && cpu_times("cpu 1 2").is_none());
    }

    #[test]
    fn this_machine_is_measured() {
        let stats = Sampler::new(std::env::temp_dir(), Guard::new(1 << 40)).read();
        assert!(stats.memory_used_bytes > 0 && stats.memory_total_bytes > stats.memory_used_bytes);
        assert!(stats.disk_used_bytes > 0 && stats.disk_total_bytes >= stats.disk_used_bytes);
        assert_eq!(
            (stats.memory_pressure, stats.memory_budget_bytes),
            (0, 1 << 40)
        );
        assert_eq!(stats.memory_total_bytes, machine_memory());
    }
}
