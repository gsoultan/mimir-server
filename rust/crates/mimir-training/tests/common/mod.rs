// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Tables the tests teach from, and what they ask of a run.
#![allow(dead_code, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::fmt::Write;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

use mimir_arch::{Architecture, Module};
use mimir_data::gorand::{Pcg, Rand};
use mimir_training::{
    fit, DatasetKind, Epoch, Error, Follow, Group, Nobody, Outcome, Result, Settings, Source, Task,
};

pub mod example;
pub mod media;
mod room;
#[allow(unused_imports)] // not every test has a group
pub use room::together;

/// What a run said: the epochs done, the steps of the next and of how many,
/// and every epoch so far.
pub type Said = (usize, usize, usize, Vec<Epoch>);

pub fn kind(name: &str) -> &'static Architecture {
    mimir_arch::lookup(name).unwrap()
}

/// A table with an answer column.
pub fn table(csv: impl Into<Vec<u8>>, target: &str) -> Source {
    Source {
        kind: DatasetKind::Table,
        file: csv.into().into(),
        target: target.into(),
        ..Source::default()
    }
}

pub fn settings(epochs: usize, batch: usize, rate: f64, aside: f64) -> Settings {
    Settings {
        epochs,
        batch_size: batch,
        learning_rate: rate,
        hold_out: aside,
        ..Settings::default()
    }
}

pub fn task<'a>(name: &str, source: &'a Source, settings: Settings) -> Task<'a> {
    Task {
        arch: kind(name),
        source,
        settings,
        history: Vec::new(),
        checkpoints: None,
        base: None,
        ready: None,
        group: None,
    }
}

pub fn taught(name: &str, source: &Source, settings: Settings) -> Outcome {
    fit(&task(name, source, settings), &Nobody).unwrap()
}

/// Opens what a run made, by its kind's name.
pub fn open(name: &str, o: &Outcome) -> std::sync::Arc<dyn Module> {
    mimir_arch::open(kind(name), &o.spec, &o.weights).unwrap()
}

/// Writes down what a run says as it goes, and stops it after so many
/// times.
#[derive(Default)]
pub struct Heard {
    pub all: Mutex<Vec<Said>>,
    pub most: Option<usize>,
    pub room: Option<usize>,
    pub calls: AtomicUsize,
}

impl Follow for Heard {
    fn progress(&self, epoch: usize, step: usize, steps: usize, history: &[Epoch]) {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let mut all = self.all.lock().unwrap();
        all.push((epoch, step, steps, history.to_vec()));
    }

    fn stopped(&self) -> bool {
        self.most
            .is_some_and(|n| self.calls.load(Ordering::SeqCst) >= n)
    }

    fn room(&self) -> Option<usize> {
        self.room
    }
}

/// A table no straight line answers well: the class is whether a and b
/// share a sign, or the number is a·b.
pub fn signs(rows: usize, target: &str, text: bool) -> Vec<u8> {
    let mut csv = format!("a,b,noise{},{target}\n", if text { ",note" } else { "" });
    for i in 0..rows {
        let (a, b) = ((i % 23) as i64 - 11, ((i * 7) % 19) as i64 - 9);
        write!(csv, "{a},{b},{}", (i * 13) % 5).unwrap();
        if text {
            write!(
                csv,
                ",the customer {} on visit {i} and then {} again",
                ["called twice", "paid late", "asked for help"][i % 3],
                ["waited", "left", "smiled"][i % 7 % 3]
            )
            .unwrap();
        }
        match target {
            "label" => {
                let same = (a > 0) == (b > 0);
                writeln!(csv, ",{}", if same { "yes" } else { "no" }).unwrap();
            }
            _ => writeln!(csv, ",{}", a * b).unwrap(),
        }
    }
    csv.into_bytes()
}

/// A table of 16 numbers and a colour, with one of three answers.
pub fn large(rows: usize) -> Vec<u8> {
    let mut r = Rand::new(Pcg::new(1, 2));
    let mut b = String::new();
    for j in 0..16 {
        write!(b, "f{j},").unwrap();
    }
    b.push_str("color,label\n");
    for _ in 0..rows {
        let mut s = 0.0;
        for j in 0..16 {
            let v = r.norm_float64() * 10.0 + f64::from(j);
            if j < 4 {
                s += v - f64::from(j);
            }
            write!(b, "{v:.3},").unwrap();
        }
        let c = r.int_n(4);
        s += c as f64 * 5.0;
        let label = if s > 15.0 {
            "high"
        } else if s > -5.0 {
            "mid"
        } else {
            "low"
        };
        writeln!(b, "{},{label}", ["red", "green", "blue", "gray"][c]).unwrap();
    }
    b.into_bytes()
}

/// The words of an error for the person who uploaded the table.
pub fn table_error(e: Error) -> String {
    match e {
        Error::Table(m) => m,
        e => panic!("{e:?} isn't about the table"),
    }
}

/// Shops with a yes or no that follows their region exactly, or a count of
/// orders that grows with their visits and jumps with the region.
pub fn regions(rows: usize, seed: u64, target: &str) -> Vec<u8> {
    let mut r = Rand::new(Pcg::new(seed, 1));
    let mut b = format!("region,visits,{target}\n");
    for _ in 0..rows {
        let (region, visits) = (r.int_n(12), r.float64() * 4.0);
        let mean = (-1.0 + 0.4 * visits + 0.8 * (region % 2) as f64).exp();
        let mut orders = 0;
        let mut p = r.float64();
        while p > (-mean).exp() {
            orders += 1;
            p *= r.float64();
        }
        write!(b, "region-{region:02},{visits:.2},").unwrap();
        match target {
            "label" => writeln!(b, "{}", ["no", "yes"][usize::from(region % 3 == 1)]),
            _ => writeln!(b, "{orders}"),
        }
        .unwrap();
    }
    b.into_bytes()
}
