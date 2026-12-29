// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What was measured, and how it is said.

use std::collections::BTreeMap;
use std::sync::Mutex;
use std::time::Duration;

/// A time as Go writes one: 850µs, 12.3ms, 1.25s, 2m3s.
pub fn spell(d: Duration) -> String {
    let short = |v: f64, places: usize| {
        let s = format!("{v:.places$}");
        if s.contains('.') {
            s.trim_end_matches('0').trim_end_matches('.').to_owned()
        } else {
            s
        }
    };
    let s = d.as_secs_f64();
    if d.is_zero() {
        return "0s".into();
    }
    if s < 1e-3 {
        return format!("{}µs", short(s * 1e6, 0));
    }
    if s < 1.0 {
        return format!("{}ms", short(s * 1e3, 1));
    }
    let (minutes, rest) = (d.as_secs() / 60, s % 60.0);
    let rest = format!("{}s", short(rest, 2));
    match (minutes / 60, minutes % 60) {
        (0, 0) => rest,
        (0, m) => format!("{m}m{rest}"),
        (h, m) => format!("{h}h{m}m{rest}"),
    }
}

/// The time p in 100 were at most as long as, of times in any order.
pub fn percentile(all: &[Duration], p: usize) -> String {
    let mut all = all.to_vec();
    all.sort_unstable();
    let at = all.len().saturating_sub(1) * p / 100;
    all.get(at).map_or_else(|| "-".to_owned(), |d| spell(*d))
}

/// Locks m, also when a caller that held it was dropped badly.
pub fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// How the requests of one part of the load went.
#[derive(Default)]
pub struct Recorder(Mutex<Went>);

#[derive(Clone, Default)]
pub struct Went {
    pub took: Vec<Duration>,
    pub errors: BTreeMap<String, usize>,
}

impl Went {
    pub fn failed(&self) -> usize {
        self.errors.values().sum()
    }
}

impl Recorder {
    pub fn add<T, E: ToString>(&self, took: Duration, went: &Result<T, E>) {
        let mut now = lock(&self.0);
        match went {
            Ok(_) => now.took.push(took),
            Err(e) => *now.errors.entry(e.to_string()).or_default() += 1,
        }
    }

    pub fn read<T>(&self, of: impl FnOnce(&Went) -> T) -> T {
        of(&lock(&self.0))
    }
}

/// How the chats went.
#[derive(Default)]
pub struct Chats(pub Mutex<Chatted>);

#[derive(Default)]
pub struct Chatted {
    pub first: Vec<Duration>,
    pub whole: Vec<Duration>,
    pub tokens: i64,
    pub errors: BTreeMap<String, usize>,
}

/// Bytes as megabytes.
pub fn megabytes(b: f64) -> f64 {
    b / f64::from(1 << 20)
}

/// What the server said of itself, once a second.
#[derive(Default)]
pub struct Sizes {
    pub memory: Vec<f64>,
    pub files: Vec<f64>,
    pub failed: usize,
}

impl Sizes {
    /// Reads the text of /metrics.
    pub fn add(&mut self, metrics: &str) {
        for line in metrics.lines() {
            let Some((name, v)) = line.split_once(' ') else {
                continue;
            };
            let to = match name {
                "process_resident_memory_bytes" => &mut self.memory,
                "process_open_fds" => &mut self.files,
                _ => continue,
            };
            to.extend(v.trim().parse::<f64>().ok());
        }
    }
}

/// The largest and the last.
pub fn peak(all: &[f64]) -> (f64, f64) {
    let last = all.last().copied().unwrap_or(0.0);
    (all.iter().copied().fold(0.0, f64::max), last)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_are_spelled_as_go_does() {
        for (ns, want) in [
            (0, "0s"),
            (850_400, "850µs"),
            (12_340_000, "12.3ms"),
            (200_000_000, "200ms"),
            (1_250_000_000, "1.25s"),
            (60_000_000_000, "1m0s"),
            (3_723_500_000_000, "1h2m3.5s"),
        ] {
            assert_eq!(spell(Duration::from_nanos(ns)), want);
        }
    }

    #[test]
    fn percentiles_are_of_all() {
        let all: Vec<Duration> = (1..=101).rev().map(Duration::from_millis).collect();
        let got = [0, 50, 90, 99, 100].map(|p| percentile(&all, p));
        assert_eq!(got, ["1ms", "51ms", "91ms", "100ms", "101ms"]);
        assert_eq!(percentile(&[], 50), "-");
    }

    #[test]
    fn metrics_are_read() {
        let mut s = Sizes::default();
        s.add("# HELP x\nprocess_resident_memory_bytes 4.8e+07\nprocess_open_fds 12\nother 1\n");
        s.add("process_resident_memory_bytes 4.2e+07\nprocess_open_fds x\n");
        assert_eq!(
            (peak(&s.memory), peak(&s.files)),
            ((4.8e7, 4.2e7), (12.0, 12.0))
        );
    }

    #[test]
    fn requests_are_counted() {
        let r = Recorder::default();
        r.add(Duration::from_millis(3), &Ok::<_, String>(()));
        r.add(Duration::from_millis(5), &Err::<(), _>("not_found: gone"));
        assert_eq!(r.read(|w| (w.took.len(), w.failed())), (1, 1));
    }
}
