// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What is printed: each stretch as it ends, and the whole load.

use std::collections::BTreeMap;
use std::fmt::Write;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use kinetio::time::{sleep, timeout};
use kinetio_http::client::Client;

use crate::config::Config;
use crate::fleet::Fleet;
use crate::say::{lock, megabytes, peak, percentile, spell, Chats, Recorder, Sizes};
use crate::teach::{Progress, Runs};

/// Everything measured.
#[derive(Default)]
pub struct Report {
    parts: Mutex<BTreeMap<String, Arc<Recorder>>>,
    pub chats: Arc<Chats>,
    pub runs: Runs,
    sizes: Mutex<Sizes>,
}

/// How many of these a second.
fn rate(n: usize, during: Duration) -> f64 {
    n as f64 / during.as_secs_f64().max(1e-9)
}

impl Report {
    /// The recorder of a part of the load, which many callers share.
    pub fn part(&self, name: &str) -> Arc<Recorder> {
        lock(&self.parts)
            .entry(name.to_owned())
            .or_default()
            .clone()
    }

    fn parts(&self) -> Vec<(String, Arc<Recorder>)> {
        let all = lock(&self.parts);
        all.iter().map(|(n, r)| (n.clone(), r.clone())).collect()
    }

    /// Reads the server's memory from /metrics, and the workers', every
    /// second.
    pub async fn sample(&self, http: &Client, c: &Config, fleet: Option<&Fleet>) {
        let url = format!("{}/metrics", c.server);
        loop {
            let mut req = http.get(&url);
            if !c.metrics_token.is_empty() {
                req = req.header("authorization", &format!("Bearer {}", c.metrics_token));
            }
            let got = timeout(Duration::from_secs(5), req.send()).await;
            if let Some(f) = fleet {
                f.sample();
            }
            {
                let mut now = lock(&self.sizes);
                match got {
                    Ok(Ok(res)) if res.status().as_u16() == 200 => {
                        now.add(res.text().unwrap_or_default());
                    }
                    _ => now.failed += 1,
                }
            }
            sleep(Duration::from_secs(1)).await;
        }
    }

    /// Prints, every -report-every, how the stretch since the last print
    /// went.
    pub async fn stretches(&self, c: &Config, start: Instant, fleet: Option<&Fleet>) {
        if c.report_every.is_zero() {
            return;
        }
        let mut before: BTreeMap<String, (usize, usize)> = BTreeMap::new();
        loop {
            sleep(c.report_every).await;
            let mut out = format!("\n--- {} in\n", spell(start.elapsed()));
            for (name, r) in self.parts() {
                let from = before.entry(name.clone()).or_default();
                let (took, failed) = r.read(|w| {
                    let took = w.took.get(from.0..).unwrap_or_default().to_vec();
                    (took, w.failed())
                });
                let _ = writeln!(
                    out,
                    "{name:<22} {:>9} {:>9.1}/s p50 {:>9} p99 {:>9} max {:>9} errors {}",
                    took.len(),
                    rate(took.len(), c.report_every),
                    percentile(&took, 50),
                    percentile(&took, 99),
                    percentile(&took, 100),
                    failed - from.1
                );
                *from = (from.0 + took.len(), failed);
            }
            {
                let now = lock(&self.sizes);
                if !now.memory.is_empty() {
                    let _ = writeln!(
                        out,
                        "server RSS {:.0} MB, open files {:.0}",
                        megabytes(peak(&now.memory).1),
                        peak(&now.files).1
                    );
                }
            }
            for line in fleet.map(Fleet::lines).unwrap_or_default() {
                let _ = writeln!(out, "{line}");
            }
            {
                let now = lock(&self.runs.0);
                let _ = writeln!(
                    out,
                    "runs: {} started, {} succeeded, {} failed, {} keep-learning passes",
                    now.started,
                    now.succeeded,
                    now.failed.values().sum::<usize>(),
                    now.passes
                );
            }
            print!("{out}");
        }
    }

    /// How the whole load went.
    pub fn whole(&self, c: &Config, elapsed: Duration, trained: &Progress) -> String {
        let mut out = format!(
            "\n{} teams, {}, {} prediction callers per model, {} chat callers, {} training jobs\n\n",
            c.teams,
            spell(Duration::from_secs(elapsed.as_secs_f64().round() as u64)),
            c.predict,
            c.chat,
            c.train
        );
        let _ = writeln!(
            out,
            "{:<22} {:>9} {:>9} {:>9} {:>9} {:>9} {:>9} {:>7}",
            "", "requests", "per sec", "p50", "p90", "p99", "max", "errors"
        );
        let mut errors = Vec::new();
        let mut note = |name: &str, all: &BTreeMap<String, usize>| {
            errors.extend(all.iter().map(|(e, k)| format!("  {name}: {k} × {e}")));
            all.values().sum::<usize>()
        };
        let times = |t: &[Duration]| {
            [50, 90, 99, 100]
                .map(|p| format!("{:>9}", percentile(t, p)))
                .join(" ")
        };
        for (name, r) in self.parts() {
            let w = r.read(Clone::clone);
            let _ = writeln!(
                out,
                "{name:<22} {:>9} {:>9.1} {} {:>7}",
                w.took.len(),
                rate(w.took.len(), elapsed),
                times(&w.took),
                note(&name, &w.errors)
            );
        }
        {
            let now = lock(&self.chats.0);
            if !now.whole.is_empty() || !now.errors.is_empty() {
                let _ = writeln!(
                    out,
                    "{:<22} {:>9} {:>9.2} {} {:>7}\n{:<22} {:>9} {:>9} {}",
                    "chat (whole answer)",
                    now.whole.len(),
                    rate(now.whole.len(), elapsed),
                    times(&now.whole),
                    note("chat", &now.errors),
                    "chat (first token)",
                    "",
                    "",
                    times(&now.first)
                );
                let _ = writeln!(
                    out,
                    "chat tokens written: {} ({:.1} a second across all callers)",
                    now.tokens,
                    now.tokens as f64 / elapsed.as_secs_f64().max(1e-9)
                );
            }
        }
        if c.train > 0 && !c.churn {
            let _ = writeln!(
                out,
                "training: {} done, {} learning, {} waiting, {} failed; {} epochs in all",
                trained.done, trained.running, trained.queued, trained.failed, trained.epochs
            );
        }
        {
            let now = lock(&self.sizes);
            let ((most, last), (files, open)) = (peak(&now.memory), peak(&now.files));
            let _ = if now.memory.is_empty() {
                let n = now.failed;
                writeln!(out, "server memory: /metrics unreadable ({n} tries failed)")
            } else {
                writeln!(
                    out,
                    "server memory (RSS): max {:.0} MB, last {:.0} MB; open files max {files:.0}, last {open:.0}",
                    megabytes(most),
                    megabytes(last)
                )
            };
        }
        if !errors.is_empty() {
            errors.sort();
            let _ = writeln!(out, "errors:\n{}", errors.join("\n"));
        }
        self.trained(&mut out);
        out
    }

    /// How the runs started during the load ended.
    fn trained(&self, out: &mut String) {
        let now = lock(&self.runs.0);
        if now.started == 0 && now.passes == 0 {
            return;
        }
        let _ = writeln!(
            out,
            "runs during the load: {} started, {} succeeded (whole run p50 {}, p90 {}, max {}), {} trained on several workers, {} keep-learning passes, {} models deleted",
            now.started,
            now.succeeded,
            percentile(&now.took, 50),
            percentile(&now.took, 90),
            percentile(&now.took, 100),
            now.split,
            now.passes,
            now.deleted
        );
        for (name, n) in &now.workers {
            let _ = writeln!(out, "  trained on {name}: {n}");
        }
        for (why, n) in &now.failed {
            let _ = writeln!(out, "  run failed {n} × {why}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_report_says_how_it_went() {
        let r = Report::default();
        let part = r.part("predict mnist-mlp");
        for ms in 1..=100 {
            part.add(Duration::from_millis(ms), &Ok::<_, String>(()));
        }
        part.add(Duration::ZERO, &Err::<(), _>("internal: x"));
        let c = Config {
            train: 0,
            ..Config::default()
        };
        let got = r.whole(&c, Duration::from_secs(10), &Progress::default());
        let line = got
            .lines()
            .find(|l| l.starts_with("predict"))
            .unwrap_or_default();
        let words: Vec<&str> = line.split_whitespace().collect();
        assert_eq!(
            words,
            [
                "predict",
                "mnist-mlp",
                "100",
                "10.0",
                "50ms",
                "90ms",
                "99ms",
                "100ms",
                "1"
            ]
        );
        assert!(
            got.contains("errors:\n  predict mnist-mlp: 1 × internal: x\n"),
            "{got}"
        );
        assert!(got.contains("/metrics unreadable"), "{got}");
    }
}
