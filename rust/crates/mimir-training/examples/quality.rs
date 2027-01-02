// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! How honest a run's score is: each table is split once more before a run
//! sees it, and the model the run makes is scored again on rows that no part
//! of the run, not even its choices, ever read.
//!
//! ```text
//! scripts/quality-data.sh /tmp/quality
//! cargo run --release -p mimir-training --example quality -- /tmp/quality [kind ...]
//! ```
//!
//! For each table and kind it prints the score the run reports, the score on
//! the untouched rows, and for models that pick a category their
//! calibration error: how far the chances they give are from how often they
//! are right. A run whose reported score is far above the untouched one made
//! its choices on the rows it was scored on.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::print_stdout
)]

use std::collections::HashMap;
use std::fmt::Write as _;
use std::time::Instant;

use mimir_arch::ask::{encode, Files};
use mimir_data::gorand::{Pcg, Rand};
use mimir_training::settings::{DatasetKind, Settings};
use mimir_training::task::{fit, Task};
use mimir_training::{Nobody, Source};

/// One table: its header, rows, answer column, and how its untouched rows
/// are picked.
struct Table {
    name: &'static str,
    header: Vec<String>,
    rows: Vec<Vec<String>>,
    target: &'static str,
    number: bool,
    untouched: Untouched,
    /// The setting a run may use to keep rows of one value together.
    together: &'static str,
}

enum Untouched {
    /// A share picked at random.
    Random,
    /// The latest rows by this column.
    Latest(&'static str),
    /// Every row of some values of this column, so none of them was seen.
    Unseen(&'static str),
}

const SHARE: f64 = 0.2;
const SEED: u64 = 20_270_101;

fn read_csv(text: &str) -> (Vec<String>, Vec<Vec<String>>) {
    let mut lines = text.lines().filter(|l| !l.trim().is_empty());
    let header = lines
        .next()
        .unwrap()
        .split(',')
        .map(|c| c.trim().to_owned())
        .collect();
    let rows = lines
        .map(|l| l.split(',').map(|c| c.trim().to_owned()).collect())
        .collect();
    (header, rows)
}

fn adult(dir: &str) -> Table {
    let raw = std::fs::read_to_string(format!("{dir}/adult.data")).unwrap();
    let header = [
        "age",
        "workclass",
        "fnlwgt",
        "education",
        "education_num",
        "marital",
        "occupation",
        "relationship",
        "race",
        "sex",
        "capital_gain",
        "capital_loss",
        "hours",
        "country",
        "income",
    ]
    .map(String::from)
    .to_vec();
    let mut rows: Vec<Vec<String>> = raw
        .lines()
        .map(|l| {
            l.split(',')
                .map(|c| c.trim().to_owned())
                .collect::<Vec<_>>()
        })
        .filter(|r: &Vec<String>| r.len() == header.len())
        .collect();
    // 10,000 rows keep a run of every kind within a few minutes on a laptop.
    let order = Rand::new(Pcg::new(SEED, 1)).perm(rows.len());
    rows = order
        .into_iter()
        .take(10_000)
        .map(|i| rows[i].clone())
        .collect();
    Table {
        name: "adult income (10,000 rows, 2 answers)",
        header,
        rows,
        target: "income",
        number: false,
        untouched: Untouched::Random,
        together: "",
    }
}

fn penguins(dir: &str) -> Table {
    let (header, rows) = read_csv(&std::fs::read_to_string(format!("{dir}/penguins.csv")).unwrap());
    let rows = rows
        .into_iter()
        .filter(|r| r.len() == header.len() && r.iter().all(|c| !c.is_empty() && c != "NA"))
        .collect();
    Table {
        name: "penguins (333 rows, 3 answers)",
        header,
        rows,
        target: "species",
        number: false,
        untouched: Untouched::Random,
        together: "",
    }
}

fn bikes(dir: &str) -> Table {
    let (header, rows) = read_csv(&std::fs::read_to_string(format!("{dir}/day.csv")).unwrap());
    // casual and registered add up to the answer, and instant counts the days.
    let keep: Vec<usize> = (0..header.len())
        .filter(|&i| !["instant", "casual", "registered"].contains(&header[i].as_str()))
        .collect();
    let pick = |r: &Vec<String>| keep.iter().map(|&i| r[i].clone()).collect::<Vec<_>>();
    Table {
        name: "bike rentals per day (731 rows, a number)",
        header: pick(&header),
        rows: rows.iter().map(pick).collect(),
        target: "cnt",
        number: true,
        untouched: Untouched::Latest("dteday"),
        together: "",
    }
}

/// Made up: 300 customers of 12 visits each. Whether a customer buys is
/// mostly their own habit, which their fixed details only partly give away,
/// so a model that has met a customer knows more than it can know of a new
/// one.
fn customers() -> Table {
    let mut r = Rand::new(Pcg::new(SEED, 7));
    let header = [
        "customer",
        "age",
        "region",
        "plan",
        "visit_minutes",
        "discount",
        "bought",
    ]
    .map(String::from)
    .to_vec();
    let mut rows = Vec::new();
    for c in 0..300 {
        let age = 20 + r.int_n(50);
        let region = ["north", "south", "east", "west"][r.int_n(4)];
        let plan = ["basic", "plus", "pro"][r.int_n(3)];
        let habit = r.norm_float64() * 1.6 + if plan == "pro" { 0.6 } else { 0.0 };
        for _ in 0..12 {
            let minutes = 2.0 + r.float64() * 20.0;
            let discount = [0, 5, 10, 20][r.int_n(4)];
            let z = habit + 0.06 * (minutes - 12.0) + 0.04 * f64::from(discount) - 0.4
                + r.norm_float64() * 0.5;
            rows.push(vec![
                format!("C{c:04}"),
                age.to_string(),
                region.into(),
                plan.into(),
                format!("{minutes:.1}"),
                discount.to_string(),
                if z > 0.0 { "yes" } else { "no" }.into(),
            ]);
        }
    }
    Table {
        name: "repeat customers, made up (3,600 rows, 2 answers)",
        header,
        rows,
        target: "bought",
        number: false,
        untouched: Untouched::Unseen("customer"),
        together: "customer",
    }
}

/// The rows a run may see and the untouched ones.
fn part(t: &Table) -> (Vec<Vec<String>>, Vec<Vec<String>>) {
    let col = |name: &str| t.header.iter().position(|h| h == name).unwrap();
    let mut seen = Vec::new();
    let mut untouched = Vec::new();
    match t.untouched {
        Untouched::Random => {
            let order = Rand::new(Pcg::new(SEED, 2)).perm(t.rows.len());
            let n = (t.rows.len() as f64 * SHARE) as usize;
            for (k, i) in order.into_iter().enumerate() {
                if k < n { &mut untouched } else { &mut seen }.push(t.rows[i].clone());
            }
        }
        Untouched::Latest(c) => {
            let c = col(c);
            let mut rows = t.rows.clone();
            rows.sort_by(|a, b| a[c].cmp(&b[c]));
            let n = rows.len() - (rows.len() as f64 * SHARE) as usize;
            untouched = rows.split_off(n);
            seen = rows;
        }
        Untouched::Unseen(c) => {
            let c = col(c);
            let mut values: Vec<&String> = t.rows.iter().map(|r| &r[c]).collect();
            values.sort();
            values.dedup();
            let order = Rand::new(Pcg::new(SEED, 3)).perm(values.len());
            let n = (values.len() as f64 * SHARE) as usize;
            let out: std::collections::HashSet<&String> =
                order.iter().take(n).map(|&i| values[i]).collect();
            for r in &t.rows {
                if out.contains(&r[c]) {
                    &mut untouched
                } else {
                    &mut seen
                }
                .push(r.clone());
            }
        }
    }
    (seen, untouched)
}

fn csv(header: &[String], rows: &[Vec<String>]) -> Vec<u8> {
    let mut s = header.join(",");
    s.push('\n');
    for r in rows {
        s.push_str(&r.join(","));
        s.push('\n');
    }
    s.into_bytes()
}

/// Scores on the untouched rows: accuracy or MAE, log loss and the
/// calibration error of the likeliest answer over ten bins.
struct Scored {
    main: f64,
    log_loss: f64,
    ece: f64,
}

fn chances(out: &[f32]) -> Vec<f64> {
    let sum: f64 = out.iter().map(|&v| f64::from(v)).sum();
    let all_chances = out.iter().all(|&v| (0.0..=1.0).contains(&v)) && (sum - 1.0).abs() < 1e-3;
    if all_chances {
        return out.iter().map(|&v| f64::from(v)).collect();
    }
    let most = out.iter().copied().fold(f32::MIN, f32::max);
    let e: Vec<f64> = out.iter().map(|&v| f64::from(v - most).exp()).collect();
    let s: f64 = e.iter().sum();
    e.into_iter().map(|v| v / s).collect()
}

fn score(
    t: &Table,
    task: &Task<'_>,
    o: &mimir_training::task::Outcome,
    rows: &[Vec<String>],
) -> Scored {
    let model = mimir_arch::open(task.arch, &o.spec, &o.weights).unwrap();
    let target = t.header.iter().position(|h| h == t.target).unwrap();
    let (mut hits, mut loss, mut err) = (0.0, 0.0, 0.0);
    let mut bins = [(0.0f64, 0.0f64, 0usize); 10];
    for r in rows {
        let fields: HashMap<String, String> = t
            .header
            .iter()
            .zip(r)
            .filter(|(h, _)| *h != t.target)
            .map(|(h, v)| (h.clone(), v.clone()))
            .collect();
        let x = encode(
            task.arch,
            &o.columns,
            &o.features,
            &fields,
            Files::default(),
        )
        .unwrap();
        let out = model.ask(&x).unwrap();
        if t.number {
            let truth: f64 = r[target].parse().unwrap();
            err += (f64::from(out[0]) - truth).abs();
            continue;
        }
        let p = chances(&out);
        let (best, &conf) = p
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.total_cmp(b.1))
            .unwrap();
        let right = o.spec.labels.get(best).is_some_and(|l| *l == r[target]);
        let truth = o.spec.labels.iter().position(|l| *l == r[target]);
        hits += f64::from(u8::from(right));
        loss -= truth.map_or(1e-15, |k| p[k].max(1e-15)).ln();
        let b = ((conf * 10.0) as usize).min(9);
        bins[b].0 += conf;
        bins[b].1 += f64::from(u8::from(right));
        bins[b].2 += 1;
    }
    let n = rows.len() as f64;
    if t.number {
        return Scored {
            main: err / n,
            log_loss: f64::NAN,
            ece: f64::NAN,
        };
    }
    let ece = bins
        .iter()
        .filter(|b| b.2 > 0)
        .map(|b| (b.0 - b.1).abs() / n)
        .sum();
    Scored {
        main: hits / n,
        log_loss: loss / n,
        ece,
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let dir = args
        .first()
        .expect("the folder scripts/quality-data.sh filled");
    let mut only: Vec<&str> = args.iter().skip(1).map(String::as_str).collect();
    let mut tables = vec![adult(dir), penguins(dir), bikes(dir), customers()];
    if only.contains(&"rolling") {
        // The latest days of a few years: one cut alone can be a lucky one.
        only.retain(|k| *k != "rolling");
        let until = |days: usize| {
            let mut b = bikes(dir);
            b.rows.truncate(days);
            b
        };
        tables = [731, 660, 590, 520, 450, 380].map(until).into();
    }
    let mut out = String::from(
        "| table | kind | reported | untouched | gap | untouched log loss | calibration error | seconds |\n| --- | --- | --- | --- | --- | --- | --- | --- |\n",
    );
    for t in &tables {
        let kinds: &[&str] = if t.number {
            &[
                "number-boost",
                "number-mlp",
                "number-either",
                "number-linear",
            ]
        } else {
            &[
                "table-boost",
                "table-mlp",
                "table-either",
                "table-linear",
                "table-auto",
            ]
        };
        let (seen, untouched) = part(t);
        let source = Source {
            kind: DatasetKind::Table,
            file: csv(&t.header, &seen).into(),
            target: t.target.into(),
            ..Source::default()
        };
        for &k in kinds.iter().filter(|k| only.is_empty() || only.contains(k)) {
            let mut settings = Settings::for_rows(DatasetKind::Table, seen.len() as i64);
            settings.keep_together = t.together.into();
            let task = Task {
                arch: mimir_arch::lookup(k).unwrap(),
                source: &source,
                settings,
                history: Vec::new(),
                checkpoints: None,
                base: None,
                ready: None,
                group: None,
            };
            let start = Instant::now();
            let o = match fit(&task, &Nobody) {
                Ok(o) => o,
                Err(e) => {
                    println!("{} {k}: {e}", t.name);
                    continue;
                }
            };
            let secs = start.elapsed().as_secs_f64();
            let r = o.report.clone().unwrap_or_default();
            let reported = if t.number { r.mae } else { r.accuracy };
            let s = score(t, &task, &o, &untouched);
            let gap = if t.number {
                s.main - reported
            } else {
                reported - s.main
            };
            let line = format!(
                "| {} | {k} | {reported:.3} | {:.3} | {gap:+.3} | {:.3} | {:.3} | {secs:.0} |\n",
                t.name, s.main, s.log_loss, s.ece
            );
            print!("{line}");
            out.push_str(&line);
        }
    }
    let _ = writeln!(out, "\nReported is what the run says on its own held-out rows; untouched is on rows kept from the run entirely. For a number the score is MAE, and a positive gap means the run looked better than it is.");
    let path = std::env::var("QUALITY_OUT").unwrap_or_else(|_| "quality.md".into());
    std::fs::write(&path, out).unwrap();
    println!("written to {path}");
}
