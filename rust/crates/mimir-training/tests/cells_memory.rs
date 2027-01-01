// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The kinds that learn from a table in one go keep to the memory they plan
//! with, which is what [`mimir_training::memory`] says they take.
//!
//! The system says how much a process held at most, so each run is measured in
//! one of its own: this program started again. To measure any run,
//!
//! ```text
//! RUN='{"kind":"few-answers","table":{"rows":9000,"wide":2,"plain":2,"answers":2,"clean":false},"share":0.7}' \
//!     cargo test -p mimir-training --features mimir-data/force-fma --test cells_memory -- one --ignored --nocapture
//! ```
#![cfg(target_os = "linux")]
#![allow(clippy::unwrap_used, clippy::panic)]

mod common;

use std::process::Command;

use common::example::{example, Shape};
use common::{kind, task};
use mimir_os::{cpus, heap};
use mimir_training::foresee::{by_reading, by_record, made_up_beside, reads_cells, Known, Place};
use mimir_training::memory::{need_memory, Size};
use mimir_training::{fit, Nobody};
use serde::{Deserialize, Serialize};

/// A run to measure.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Run {
    kind: String,
    table: Shape,
    /// How much it may use of the memory that is enough to learn from all of the
    /// rows; 0 when there is no limit.
    share: f64,
    #[serde(default)]
    balance: bool,
    #[serde(default)]
    learn_all: bool,
}

/// What it took, in bytes beside what any run may take.
#[derive(Debug, Serialize, Deserialize)]
struct Took {
    /// What it takes to learn from all of the rows, and what it may use.
    all: i64,
    may: i64,
    took: i64,
    /// The rows it left out, and those it made up.
    left: usize,
    made: usize,
    right: f64,
    /// How large the model's file is.
    file: usize,
    millis: u128,
}

/// What the system says of this process's memory, in bytes.
fn held(what: &str) -> i64 {
    let all = std::fs::read_to_string("/proc/self/status").unwrap();
    let line = all.lines().find_map(|l| l.strip_prefix(what)).unwrap();
    line.trim().trim_end_matches(" kB").parse::<i64>().unwrap() << 10
}

/// What f gives, and how many bytes it took at most, but for the parts of this
/// program that it ran first.
fn taking<T>(f: impl FnOnce() -> T) -> (T, i64) {
    heap::give_back();
    // 5 forgets the most it ever held.
    std::fs::write("/proc/self/clear_refs", "5").unwrap();
    let before = held("VmRSS:") - held("RssFile:");
    let got = f();
    (got, held("VmHWM:") - held("RssFile:") - before)
}

fn measured(run: &Run) -> Took {
    let (src, mut s) = example(&run.kind, run.table);
    (s.balance, s.learn_all) = (run.balance, run.learn_all);
    let a = kind(&run.kind);
    let nowhere = Place {
        budget: 1,
        cpus: cpus::count(),
    };
    let all = if reads_cells(a) {
        by_reading(&src, a, &s, &[nowhere], &Nobody).unwrap()[0]
    } else {
        let t = src.table().unwrap();
        let answers = t.classes.as_ref().map_or(0, Vec::len);
        let known = Known {
            rows: t.rows,
            size: Size::of(a, &t.columns, t.features.len(), answers),
            wanted: made_up_beside(&src, a, &s).unwrap(),
        };
        by_record(a, &s, &known, &nowhere)
    };
    let base = need_memory(a, 0, 0);
    let all = all.need - base;
    let may = (all as f64 * run.share) as i64;
    s.budget = if run.share > 0.0 { base + may } else { 0 };
    let began = std::time::Instant::now();
    let (o, took) = taking(|| fit(&task(&run.kind, &src, s), &Nobody).unwrap());
    let report = o.report.unwrap_or_default();
    Took {
        all,
        may,
        took,
        left: report.left,
        made: report.made,
        right: o.history.last().map_or(0.0, |e| e.accuracy),
        file: o.weights.len(),
        millis: began.elapsed().as_millis(),
    }
}

/// Measures the run that $RUN says.
#[test]
#[ignore = "the others start it in a process of its own"]
fn one() {
    heap::set_up();
    let run = serde_json::from_str(&std::env::var("RUN").unwrap()).unwrap();
    println!("@@{}", serde_json::to_string(&measured(&run)).unwrap());
}

/// Has this program measure a run.
fn measure(run: &Run) -> Took {
    let out = Command::new(std::env::current_exe().unwrap())
        .args(["one", "--exact", "--ignored", "--nocapture"])
        .env("RUN", serde_json::to_string(run).unwrap())
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&out.stdout);
    let took = said.lines().find_map(|l| l.split_once("@@"));
    let Some((_, took)) = took else {
        panic!("{run:?}: {}", String::from_utf8_lossy(&out.stderr));
    };
    serde_json::from_str(took).unwrap()
}

/// A run of this kind that may use this share of what all rows need.
fn run(kind: &str, table: Shape, share: f64) -> Run {
    Run {
        kind: kind.into(),
        table,
        share,
        balance: false,
        learn_all: false,
    }
}

/// A run keeps to what it may use, give or take what the system hands out at a
/// time.
fn keeps_to_it(run: &Run) -> Took {
    let got = measure(run);
    let most = got.may + (8 << 20);
    assert!(got.took <= most, "{run:?} took more: {got:?}");
    got
}

/// It does so by leaving rows out where they don't all fit.
fn leaves_some_out(run: &Run) {
    let got = keeps_to_it(run);
    assert!(got.left > 0, "{run:?} left none out: {got:?}");
}

#[test]
fn trees_on_a_tables_cells_keep_to_their_memory() {
    for kind in [
        "best-action",
        "put-in-order",
        "rating-scale",
        "several-numbers",
        "who-to-target",
        "number-range",
    ] {
        leaves_some_out(&run(kind, Shape::new(20_000, 2, 2), 0.7));
    }
}

#[test]
fn trees_grown_many_times_keep_to_their_memory() {
    for (kind, rows) in [
        ("discount-response", 20_000),
        ("multi-label", 10_000),
        ("few-answers", 10_000),
        ("time-to-event", 6000),
    ] {
        leaves_some_out(&run(kind, Shape::new(rows, 2, 2), 0.7));
    }
    leaves_some_out(&run("plan-ahead", Shape::new(2400, 0, 1), 0.7));
}

#[test]
fn kinds_that_compare_rows_keep_to_their_memory() {
    for kind in ["find-duplicates", "odd-one", "pull-details"] {
        leaves_some_out(&run(kind, Shape::new(20_000, 2, 2), 0.7));
    }
    for kind in [
        "odd-one-local",
        "map-rows",
        "forecast",
        "unusual-days",
        "goes-together",
        "recommend",
        "recommend-nearby",
    ] {
        leaves_some_out(&run(kind, Shape::new(8000, 2, 2), 0.6));
    }
    for kind in ["text-topics", "look-alike", "find-groups"] {
        leaves_some_out(&run(kind, Shape::new(4000, 1, 1), 0.6));
    }
}

#[test]
fn kinds_that_learn_from_numbers_keep_to_their_memory() {
    let of = Shape::new;
    let answers = |answers, of| Shape { answers, ..of };
    for (kind, table, share) in [
        ("table-boost", of(10_000, 2, 2), 0.7),
        ("table-boost", answers(6, of(10_000, 2, 2)), 0.45),
        ("table-linear", of(20_000, 2, 2), 0.7),
        ("table-linear", answers(6, of(5000, 10, 2)), 0.7),
        ("number-linear", of(3000, 25, 2), 0.7),
        ("table-knn", of(5000, 2, 2), 0.7),
        ("table-svm", of(4000, 1, 2), 0.7),
        ("table-bayes", of(20_000, 2, 2), 0.7),
        ("table-mlp", of(20_000, 2, 2), 0.7),
    ] {
        leaves_some_out(&run(kind, table, share));
    }
    // A forest grows smaller trees first, and a model of the best kind is as
    // large as what is left for it.
    keeps_to_it(&run("number-forest", of(20_000, 2, 2), 0.7));
    keeps_to_it(&run("table-auto", of(5000, 2, 2), 0.7));
}

/// Made-up rows of the rarer answers, and learning from every row in the end,
/// take memory too.
#[test]
fn what_is_learned_from_beside_the_rows_is_kept_to_as_well() {
    let table = Shape {
        rare: true,
        ..Shape::new(10_000, 2, 2)
    };
    for (balance, learn_all) in [(true, false), (false, true), (true, true)] {
        leaves_some_out(&Run {
            balance,
            learn_all,
            ..run("table-boost", table, 0.7)
        });
    }
    let words = Shape {
        text: 1,
        ..Shape::new(3000, 2, 2)
    };
    leaves_some_out(&run("table-boost", words, 0.7));
}
