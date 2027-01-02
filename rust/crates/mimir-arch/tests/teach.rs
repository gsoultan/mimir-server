// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Kinds taught here from the tables the Go server taught them from, which
//! must do as well on the rows kept aside.

#![allow(clippy::unwrap_used, clippy::panic)]

mod common;

use common::{all, Fixture};
use mimir_arch::kinds::auto::{best, pick_of};
use mimir_arch::kinds::learner;
use mimir_arch::learner::{How, Inputs, Learner};
use mimir_arch::{Data, Task, Unwatched};

/// What a kind got right on rows it didn't learn from: the share right, or
/// R².
fn score(l: &Learner, f: &Fixture, train: &Data, held: &Data, task: Task) -> f64 {
    let How::Table(fit) = l.how else {
        panic!("{} reads cells", f.arch.name)
    };
    let of = Inputs {
        columns: &f.columns,
        ..Inputs::default()
    };
    let t = fit(train, task, &of, &Unwatched).unwrap();
    if f.arch.name.ends_with("-auto") {
        let p = pick_of(t.shape().unwrap()).unwrap();
        println!("{} kept {:?} of {:?}", f.arch.name, p.parts, p.tried);
    }
    // As it is opened again from its file.
    let t = mimir_arch::Tensors::read(&t.write().unwrap()).unwrap();
    let m = (l.build)(t.shape().unwrap(), &t).unwrap();
    let y = m.ask(&held.x).unwrap();
    match task {
        Task::Regression => {
            let mean = held.values().iter().sum::<f64>() / held.rows() as f64;
            let of = |v: f64| held.values().iter().map(|y| (y - v).powi(2)).sum::<f64>();
            let off: f64 = y
                .iter()
                .zip(&held.y)
                .map(|(a, b)| f64::from(a - b).powi(2))
                .sum();
            1.0 - off / of(mean)
        }
        Task::Classification(k) => {
            let right = y
                .chunks(k)
                .zip(held.labels())
                .filter(|(p, l)| best(p) == *l);
            right.count() as f64 / held.rows() as f64
        }
    }
}

#[test]
fn learns_as_well_as_the_go_server() {
    let mut worse = Vec::new();
    for f in all() {
        let Some(l) = learner(&f.arch.name) else {
            continue;
        };
        if f.arch.rival {
            continue; // Go kept the network it taught beside the trees
        }
        let (go, task) = match (f.report["accuracy"].as_f64(), f.report["r2"].as_f64()) {
            (Some(a), _) => (a, "right"),
            (_, Some(r)) => (r, "R²"),
            _ => continue,
        };
        if !matches!(l.how, How::Table(_)) || f.report["examples"].as_u64() < Some(100) {
            continue;
        }
        let (d, what) = f.numbers();
        // As good as Go on average over a few ways of parting the rows.
        let mine = (1..=3)
            .map(|seed| {
                let (train, held) = d.split(0.2, seed);
                score(l, &f, &train, &held, what)
            })
            .sum::<f64>()
            / 3.0;
        println!("{}: {mine:.4} {task}, Go's {go:.4}", f.arch.name);
        if mine < go - 0.035 {
            worse.push(format!("{}: {mine:.4} {task}, Go's {go:.4}", f.arch.name));
        }
    }
    assert!(worse.is_empty(), "{}", worse.join("\n"));
}

/// Draws whole numbers below n.
struct Draw(u32);

impl Draw {
    fn below(&mut self, n: usize) -> usize {
        self.0 = self.0.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (self.0 >> 16) as usize % n
    }
}

/// How many of d's rows straight lines get right that learned from them.
fn lines_get_right(d: &Data, answers: usize) -> usize {
    let l = learner("table-linear").unwrap();
    let How::Table(fit) = l.how else { panic!() };
    let task = Task::Classification(answers);
    let t = fit(d, task, &Inputs::default(), &Unwatched).unwrap();
    let m = (l.build)(t.shape().unwrap(), &t).unwrap();
    let y = m.ask(&d.x).unwrap();
    let right = y.chunks(answers).zip(d.labels());
    right.filter(|(p, l)| best(p) == *l).count()
}

/// More than a thousand numbers are walked to. Every step makes the lines better
/// by less than the one before, in the end by less than their numbers show, and
/// that must be enough.
#[test]
fn straight_lines_are_found_for_many_answers_and_columns() {
    let mut draw = Draw(1);
    // Ten columns of forty words each, whose first mostly says the answer.
    let (words, answers) = (40, 6);
    let mut d = Data {
        features: 10 * words,
        ..Data::default()
    };
    for _ in 0..2000 {
        let row: Vec<usize> = (0..10).map(|_| draw.below(words)).collect();
        for &word in &row {
            d.x.extend((0..words).map(|w| f32::from(u8::from(w == word))));
        }
        let mostly = draw.below(10) >= 3;
        let said = if mostly {
            row[0] * answers / words
        } else {
            draw.below(answers)
        };
        d.y.push(said as f32);
    }
    let right = lines_get_right(&d, answers);
    assert!(right > 1500, "{right} of 2000");

    // Columns that all say nearly the same.
    let answers = 10;
    let mut d = Data {
        features: 110,
        ..Data::default()
    };
    for _ in 0..100 {
        let first = draw.below(1000);
        d.x.push(first as f32);
        d.x.extend((1..110).map(|_| (first * 10 + draw.below(5)) as f32));
        d.y.push((first * answers / 1000) as f32);
    }
    let right = lines_get_right(&d, answers);
    assert!(right > 90, "{right} of 100");
}
