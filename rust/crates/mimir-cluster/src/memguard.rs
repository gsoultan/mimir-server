// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Keeping a process within a memory budget, so that it slows down and
//! sheds work as memory runs short instead of being killed for running
//! out: internal/memguard. The budget comes from a setting, `$GOMEMLIMIT`,
//! the container's limit or the machine's memory.

use mimir_log as log;
use std::fmt;
use std::sync::atomic::{AtomicI64, AtomicU8, Ordering};
use std::sync::Arc;
use std::time::Duration;

use crate::event::{Bell, Stop};

/// The shares of the budget from which memory counts as short and as
/// nearly spent.
const HIGH_AT: f64 = 0.80;
const CRITICAL_AT: f64 = 0.92;

/// How far under a level's threshold use must fall before it is left, so
/// that it doesn't flap at the edge.
const HYSTERESIS: f64 = 0.05;

/// The share of the container's or machine's memory taken as the budget
/// when none is set, leaving the rest for what this process doesn't
/// count: the page cache and other programs.
const SHARE: f64 = 0.85;

/// How often memory is measured.
const EVERY: Duration = Duration::from_millis(250);

/// How tight memory is.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    /// Room for anything.
    #[default]
    Ok,
    /// Getting short: new training waits, and caches give back what they
    /// can.
    High,
    /// Nearly spent: training stops and goes back in the queue, and only
    /// work already in memory is done.
    Critical,
}

impl Level {
    /// The number a worker reports it as.
    pub fn number(self) -> i32 {
        match self {
            Level::Ok => 0,
            Level::High => 1,
            Level::Critical => 2,
        }
    }
}

impl fmt::Display for Level {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Level::Ok => "ok",
            Level::High => "high",
            Level::Critical => "critical",
        })
    }
}

/// Watches memory against a budget. Clones share it. One that is off
/// always says [`Level::Ok`].
#[derive(Debug, Clone, Default)]
pub struct Guard(Option<Arc<Watched>>);

#[derive(Debug)]
struct Watched {
    limit: i64,
    level: AtomicU8,
    used: AtomicI64,
    /// Rings when the level changes.
    changed: Bell,
}

impl Guard {
    /// A guard for a budget in bytes: 0 finds one ([`detect`]), and less
    /// turns it off, as does finding none.
    pub fn new(limit: i64) -> Guard {
        if limit >= 0 && in_use().is_none() {
            // Nothing to hold a budget against: only Linux says.
            if limit > 0 {
                log::warn(
                    "memory: this system doesn't say how much the process holds, so the limit does nothing",
                    &[],
                );
            }
            return Guard(None);
        }
        let (limit, from) = match limit {
            0 => detect(),
            n => (n, "setting"),
        };
        if limit <= 0 {
            return Guard(None);
        }
        log::info(
            "memory: budget set",
            &[
                ("limit", format(limit).into()),
                ("from", from.to_string().into()),
            ],
        );
        Guard(Some(Arc::new(Watched {
            limit,
            level: AtomicU8::new(0),
            used: AtomicI64::new(0),
            changed: Bell::default(),
        })))
    }

    /// The level last measured.
    pub fn level(&self) -> Level {
        let level = self.0.as_ref().map(|w| w.level.load(Ordering::Acquire));
        match level {
            None | Some(0) => Level::Ok,
            Some(1) => Level::High,
            Some(_) => Level::Critical,
        }
    }

    /// The budget in bytes, 0 when off.
    pub fn limit(&self) -> i64 {
        self.0.as_ref().map_or(0, |w| w.limit)
    }

    /// The bytes in use when last measured.
    pub fn used(&self) -> i64 {
        self.0
            .as_ref()
            .map_or(0, |w| w.used.load(Ordering::Relaxed))
    }

    /// Measures memory until told to stop.
    pub async fn run(&self, stop: &Stop) {
        let Some(watched) = &self.0 else { return };
        while stop.asked().is_none() {
            if let Some(used) = kinetio::spawn_blocking(in_use).await {
                watched.measured(used);
            }
            let _ = kinetio::time::timeout(EVERY, stop.wait()).await;
        }
    }

    /// How often the level has changed.
    pub(crate) fn changes(&self) -> u64 {
        self.0.as_ref().map_or(0, |w| w.changed.rings())
    }

    /// Waits until the level has changed more often than `heard`; for
    /// ever when the guard is off.
    pub(crate) async fn changed(&self, heard: u64) {
        match &self.0 {
            Some(w) => w.changed.after(heard).await,
            None => std::future::pending().await,
        }
    }

    /// A guard whose memory a test says.
    #[cfg(test)]
    pub(crate) fn told(limit: i64) -> (Guard, impl Fn(i64)) {
        let guard = Guard::new(limit);
        let watched = guard.0.clone();
        (guard, move |used| {
            if let Some(w) = &watched {
                w.measured(used);
            }
        })
    }
}

impl Watched {
    fn measured(&self, used: i64) {
        self.used.store(used, Ordering::Relaxed);
        let old = self.level.load(Ordering::Acquire);
        let next = level_for(used, self.limit, old);
        if next == old {
            return;
        }
        self.level.store(next, Ordering::Release);
        let fields = [
            ("used", format(used).into()),
            ("limit", format(self.limit).into()),
        ];
        if next > old {
            log::warn(
                "memory: running low; shedding caches and holding back training",
                &fields,
            );
        } else {
            log::info("memory: easing", &fields);
        }
        self.changed.ring();
    }
}

/// The level at `used` bytes, coming from `old`: one is entered at its
/// threshold and left a little under it.
#[allow(clippy::cast_precision_loss)] // a share needs no exact bytes
fn level_for(used: i64, limit: i64, old: u8) -> u8 {
    let share = used as f64 / limit as f64;
    let critical = CRITICAL_AT - if old == 2 { HYSTERESIS } else { 0.0 };
    let high = HIGH_AT - if old >= 1 { HYSTERESIS } else { 0.0 };
    if share >= critical {
        2
    } else if share >= high {
        1
    } else {
        0
    }
}

/// The memory this process holds that only it can give back: not the
/// files mapped into it, which the system drops when it needs to.
fn in_use() -> Option<i64> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    field(&status, "RssAnon")
}

/// A "Name:   123 kB" line of a file of /proc, in bytes.
pub(crate) fn field(text: &str, name: &str) -> Option<i64> {
    let line = text
        .lines()
        .find_map(|l| l.strip_prefix(name)?.strip_prefix(':'))?;
    let number = line.trim().trim_end_matches("kB").trim();
    number.parse::<i64>().ok()?.checked_mul(1024)
}

fn machine_memory() -> i64 {
    std::fs::read_to_string("/proc/meminfo")
        .ok()
        .and_then(|text| field(&text, "MemTotal"))
        .unwrap_or(0)
}

/// The memory limit of this process's container, or 0 without one.
fn container_limit() -> i64 {
    let files = ["memory.max", "memory/memory.limit_in_bytes"];
    let said = files
        .iter()
        .find_map(|f| std::fs::read_to_string(format!("/sys/fs/cgroup/{f}")).ok());
    // Version 1 says "no limit" with a number near the largest one, and
    // version 2 with "max", which is no number.
    let limit: i64 = said.and_then(|s| s.trim().parse().ok()).unwrap_or(0);
    let machine = machine_memory();
    if limit <= 0 || (machine > 0 && limit >= machine) {
        return 0;
    }
    limit
}

#[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
fn share_of(bytes: i64, share: f64) -> i64 {
    (bytes as f64 * share) as i64
}

/// Finds a memory budget for this process and says where it came from:
/// `$GOMEMLIMIT`, else a share of the container's limit, else of the
/// machine's memory. 0 when it finds none.
pub fn detect() -> (i64, &'static str) {
    let set = std::env::var("GOMEMLIMIT").unwrap_or_default();
    if let Ok(limit @ 1..) = parse(&set) {
        return (limit, "$GOMEMLIMIT");
    }
    match (container_limit(), machine_memory()) {
        (c @ 1.., _) => (share_of(c, SHARE), "container limit"),
        (_, m @ 1..) => (share_of(m, SHARE), "machine memory"),
        _ => (0, ""),
    }
}

const UNITS: [(&str, f64); 13] = [
    ("kib", 1024.0),
    ("mib", 1_048_576.0),
    ("gib", 1_073_741_824.0),
    ("tib", 1_099_511_627_776.0),
    ("kb", 1e3),
    ("mb", 1e6),
    ("gb", 1e9),
    ("tb", 1e12),
    ("k", 1024.0),
    ("m", 1_048_576.0),
    ("g", 1_073_741_824.0),
    ("t", 1_099_511_627_776.0),
    ("b", 1.0),
];

/// Reads a budget as typed on a command line: a number of bytes with an
/// optional unit (512MiB, 4GB, 6g), a share of the container's or
/// machine's memory (75%), or "off", which is -1. Empty is 0: find it.
pub fn parse(typed: &str) -> Result<i64, String> {
    let s = typed.trim().to_lowercase();
    match s.as_str() {
        "" | "auto" => return Ok(0),
        "off" | "none" | "-1" => return Ok(-1),
        _ => {}
    }
    if let Some(share) = s.strip_suffix('%') {
        let share = match share.trim().parse::<f64>() {
            Ok(p) if p > 0.0 && p <= 100.0 => p / 100.0,
            _ => {
                return Err(format!(
                    "memory limit {s:?}: want a share between 0% and 100%"
                ))
            }
        };
        let total = match container_limit() {
            0 => machine_memory(),
            limit => limit,
        };
        if total <= 0 {
            return Err(format!("memory limit {s:?}: this machine's memory can't be read; give it in bytes, such as 4GiB"));
        }
        return Ok(share_of(total, share));
    }
    let (number, unit) = UNITS
        .iter()
        .find_map(|(suffix, unit)| Some((s.strip_suffix(suffix)?.trim(), *unit)))
        .unwrap_or((s.as_str(), 1.0));
    let bytes = match number.parse::<f64>() {
        Ok(n) if n > 0.0 && n.is_finite() => n * unit,
        _ => {
            return Err(
                "memory limit: want a size such as 4GiB or 512MiB, a share such as 75%, or off"
                    .to_owned(),
            )
        }
    };
    #[allow(clippy::cast_possible_truncation)] // a cast of a float saturates
    let bytes = bytes as i64;
    if bytes < 64 << 20 {
        return Err(format!(
            "memory limit {} is under 64 MiB, too little to run in",
            format(bytes)
        ));
    }
    Ok(bytes)
}

/// Writes a number of bytes for people, such as 1.5 GiB.
#[allow(clippy::cast_precision_loss)]
pub fn format(n: i64) -> String {
    if n < 1024 {
        return format!("{n} B");
    }
    let mut size = n as f64 / 1024.0;
    let mut left = n / 1024;
    let mut units = ["KiB", "MiB", "GiB", "TiB", "PiB", "EiB"].into_iter();
    let mut unit = units.next().unwrap_or("KiB");
    while left >= 1024 {
        let Some(next) = units.next() else { break };
        unit = next;
        size /= 1024.0;
        left /= 1024;
    }
    format!("{size:.1} {unit}")
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn budgets_as_typed() {
        assert_eq!(parse(""), Ok(0));
        assert_eq!(parse(" Off "), Ok(-1));
        assert_eq!(parse("512MiB"), Ok(512 << 20));
        assert_eq!(parse("6g"), Ok(6 << 30));
        assert_eq!(parse("4 GB"), Ok(4_000_000_000));
        assert_eq!(parse("100000000"), Ok(100_000_000));
        assert!(parse("50%").unwrap() > 0);
        assert_eq!(
            parse("1MB").unwrap_err(),
            "memory limit 976.6 KiB is under 64 MiB, too little to run in"
        );
        for bad in ["a lot", "-5g", "0", "120%", "inf"] {
            assert!(parse(bad).is_err(), "{bad}");
        }
        assert_eq!(
            [format(5), format(1536), format(3 << 30)],
            ["5 B", "1.5 KiB", "3.0 GiB"]
        );
    }

    #[test]
    fn levels_are_left_a_little_under_where_they_start() {
        let (guard, measured) = Guard::told(1000);
        let mut seen = Vec::new();
        for used in [700, 800, 760, 749, 920, 880, 869, 700] {
            measured(used);
            seen.push(guard.level().number());
        }
        assert_eq!(seen, [0, 1, 1, 0, 2, 2, 1, 0]);
        assert_eq!(guard.changes(), 5);
        assert_eq!(Guard::new(-1).level(), Level::Ok);
    }

    #[test]
    fn this_process_is_measured() {
        assert!(in_use().unwrap() > 0);
        assert!(detect().0 > 0);
    }
}
