// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Counters and histograms by label, written the way Prometheus reads
//! them. Every core adds to the same ones: finding a series takes a read
//! lock, adding to it none.
//!
//! What bounds them is their labels: every value comes from a fixed set, so
//! a caller can't add series by making things up.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, PoisonError, RwLock};

use mimir_data::gomath;

/// Labels and their values, in the order of the labels' names.
pub type Labels<'a> = &'a [(&'a str, &'a str)];

/// The upper bounds of `prometheus.DefBuckets`, for seconds.
pub const SECONDS: &[f64] = &[
    0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0,
];

/// The series of one metric, by their labels as they are written.
#[derive(Debug)]
struct Family<T> {
    name: &'static str,
    help: &'static str,
    series: RwLock<BTreeMap<String, Arc<T>>>,
}

impl<T> Family<T> {
    fn new(name: &'static str, help: &'static str) -> Family<T> {
        Family {
            name,
            help,
            series: RwLock::default(),
        }
    }

    /// The series with these labels, made at its first use.
    fn series(&self, labels: Labels<'_>, make: impl FnOnce() -> T) -> Arc<T> {
        let key = written(labels);
        let found = self
            .series
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&key)
            .cloned();
        found.unwrap_or_else(|| {
            let mut all = self.series.write().unwrap_or_else(PoisonError::into_inner);
            all.entry(key).or_insert_with(|| Arc::new(make())).clone()
        })
    }

    /// Writes the metric and its series; nothing while it has none.
    fn write(&self, kind: &str, out: &mut String, one: impl Fn(&mut String, &str, &T)) {
        let all = self.series.read().unwrap_or_else(PoisonError::into_inner);
        if all.is_empty() {
            return;
        }
        head(out, self.name, self.help, kind);
        for (labels, series) in all.iter() {
            one(out, labels, series);
        }
    }
}

/// Counts that only go up.
#[derive(Debug)]
pub struct Counters(Family<AtomicU64>);

impl Counters {
    pub fn new(name: &'static str, help: &'static str) -> Counters {
        Counters(Family::new(name, help))
    }

    pub fn add(&self, labels: Labels<'_>, n: u64) {
        self.0
            .series(labels, AtomicU64::default)
            .fetch_add(n, Ordering::Relaxed);
    }

    /// The count at these labels.
    pub fn get(&self, labels: Labels<'_>) -> u64 {
        let all = self.0.series.read().unwrap_or_else(PoisonError::into_inner);
        all.get(&written(labels))
            .map_or(0, |n| n.load(Ordering::Relaxed))
    }

    pub fn write(&self, out: &mut String) {
        self.0.write("counter", out, |out, labels, n| {
            let n = number(n.load(Ordering::Relaxed));
            let _ = writeln!(out, "{}{{{labels}}} {n}", self.0.name);
        });
    }
}

/// How values are spread over ranges.
#[derive(Debug)]
pub struct Histograms {
    family: Family<Spread>,
    bounds: &'static [f64],
}

/// One series' values: how many fell in each range, the last one without a
/// bound, and their sum.
#[derive(Debug)]
struct Spread {
    counts: Vec<AtomicU64>,
    /// The bits of an f64.
    sum: AtomicU64,
}

impl Histograms {
    pub fn new(name: &'static str, help: &'static str, bounds: &'static [f64]) -> Histograms {
        Histograms {
            family: Family::new(name, help),
            bounds,
        }
    }

    pub fn observe(&self, labels: Labels<'_>, values: impl IntoIterator<Item = f64>) {
        let spread = self.family.series(labels, || Spread {
            counts: (0..=self.bounds.len()).map(|_| AtomicU64::new(0)).collect(),
            sum: AtomicU64::new(0f64.to_bits()),
        });
        for value in values {
            let at = self.bounds.partition_point(|bound| *bound < value);
            if let Some(count) = spread.counts.get(at) {
                count.fetch_add(1, Ordering::Relaxed);
            }
            let add = |sum: u64| Some((f64::from_bits(sum) + value).to_bits());
            // The function always gives a value, so this can't fail.
            let _ = spread
                .sum
                .try_update(Ordering::Relaxed, Ordering::Relaxed, add);
        }
    }

    pub fn write(&self, out: &mut String) {
        let name = self.family.name;
        self.family.write("histogram", out, |out, labels, spread| {
            let mut so_far = 0u64;
            let comma = if labels.is_empty() { "" } else { "," };
            let last = std::iter::once(f64::INFINITY);
            let bounds = self.bounds.iter().copied().chain(last);
            for (bound, count) in bounds.zip(&spread.counts) {
                so_far = so_far.saturating_add(count.load(Ordering::Relaxed));
                let (le, n) = (gomath::g(bound), number(so_far));
                let _ = writeln!(out, "{name}_bucket{{{labels}{comma}le=\"{le}\"}} {n}");
            }
            let sum = gomath::g(f64::from_bits(spread.sum.load(Ordering::Relaxed)));
            let _ = writeln!(out, "{name}_sum{{{labels}}} {sum}");
            let _ = writeln!(out, "{name}_count{{{labels}}} {}", number(so_far));
        });
    }
}

/// Writes a metric of one value, read as it is written.
pub fn single(out: &mut String, name: &str, help: &str, kind: &str, value: f64) {
    head(out, name, help, kind);
    let _ = writeln!(out, "{name} {}", gomath::g(value));
}

fn head(out: &mut String, name: &str, help: &str, kind: &str) {
    let _ = writeln!(out, "# HELP {name} {help}\n# TYPE {name} {kind}");
}

/// A count as Go writes it: as a float.
#[allow(clippy::cast_precision_loss)] // Prometheus keeps floats
fn number(n: u64) -> String {
    gomath::g(n as f64)
}

/// `name="value"` for each label.
fn written(labels: Labels<'_>) -> String {
    let mut out = String::with_capacity(64);
    for (i, (name, value)) in labels.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        let _ = write!(out, "{name}=\"");
        for c in value.chars() {
            match c {
                '\\' => out.push_str("\\\\"),
                '"' => out.push_str("\\\""),
                '\n' => out.push_str("\\n"),
                c => out.push(c),
            }
        }
        out.push('"');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counters_are_written_as_go_writes_them() {
        let c = Counters::new("made_total", "Things made.");
        let mut out = String::new();
        c.write(&mut out);
        assert_eq!(out, "", "no series, no metric");
        c.add(&[("code", "200"), ("route", "ui")], 2);
        c.add(&[("code", "200"), ("route", "rpc")], 1_000_000);
        c.add(&[("code", "4\"\\\n"), ("route", "ui")], 1);
        c.write(&mut out);
        assert_eq!(
            out,
            "# HELP made_total Things made.\n\
             # TYPE made_total counter\n\
             made_total{code=\"200\",route=\"rpc\"} 1e+06\n\
             made_total{code=\"200\",route=\"ui\"} 2\n\
             made_total{code=\"4\\\"\\\\\\n\",route=\"ui\"} 1\n"
        );
        assert_eq!(c.get(&[("code", "200"), ("route", "ui")]), 2);
        assert_eq!(c.get(&[("code", "500"), ("route", "ui")]), 0);
    }

    #[test]
    fn histograms_count_up_to_each_bound() {
        let h = Histograms::new("took_seconds", "Time taken.", &[0.00005, 0.1, 1.0]);
        h.observe(&[("route", "ui")], [0.1, 0.25, 0.5, 3.0]);
        let mut out = String::new();
        h.write(&mut out);
        assert_eq!(
            out,
            "# HELP took_seconds Time taken.\n\
             # TYPE took_seconds histogram\n\
             took_seconds_bucket{route=\"ui\",le=\"5e-05\"} 0\n\
             took_seconds_bucket{route=\"ui\",le=\"0.1\"} 1\n\
             took_seconds_bucket{route=\"ui\",le=\"1\"} 3\n\
             took_seconds_bucket{route=\"ui\",le=\"+Inf\"} 4\n\
             took_seconds_sum{route=\"ui\"} 3.85\n\
             took_seconds_count{route=\"ui\"} 4\n"
        );
    }
}
