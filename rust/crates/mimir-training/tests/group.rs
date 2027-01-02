// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Several workers teaching one model together.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::fmt::Write;

use common::example::{example, Shape};
use common::{large, table, task, taught, together, Heard};
use mimir_arch::Tensors;
use mimir_training::memory::{Plan, Size};
use mimir_training::settings::TABLE_DEFAULTS;
use mimir_training::{fit, Settings};

/// Three members teach a network from their own batches and end on the
/// same weights, which do about as well as one worker's.
#[test]
fn a_network_taught_together() {
    let src = table(large(6000), "label");
    let s = Settings {
        epochs: 4,
        ..TABLE_DEFAULTS
    };
    let alone = taught("table-mlp", &src, s.clone());
    let got = together(3, |g| {
        let mut t = task("table-mlp", &src, s.clone());
        t.group = Some(g);
        let heard = Heard::default();
        (fit(&t, &heard).unwrap(), heard.all.into_inner().unwrap())
    });
    assert!(got[1].1.is_empty() && got[2].1.is_empty());
    let batches = (6000.0 * (1.0 - s.hold_out)) as usize;
    let batches = batches.div_ceil(s.batch_size);
    assert_eq!(got[0].1[0].2, batches.div_ceil(3));
    let weights = |i: usize| Tensors::read(&got[i].0.weights).unwrap();
    assert_eq!(weights(0), weights(2));
    assert!(got[0].0.report.is_some() && got[1].0.report.is_none());
    let (one, all) = (alone.history[3].accuracy, got[0].0.history[3].accuracy);
    assert!(all >= one - 0.05, "together {all}, alone {one}");
}

/// Trees and straight lines learn in parts, and member 0 hands back one
/// model of them all, about as good as one that learned every row.
#[test]
fn tables_learned_in_parts() {
    let src = table(large(9000), "label");
    for name in ["table-forest", "table-boost", "table-linear"] {
        let alone = taught(name, &src, TABLE_DEFAULTS);
        let got = together(3, |g| {
            let mut t = task(name, &src, TABLE_DEFAULTS);
            t.group = Some(g);
            fit(&t, &mimir_training::Nobody).unwrap()
        });
        let r = got[0].report.as_ref().unwrap();
        assert_eq!(r.parts, 3, "{name}");
        assert!(r.story.as_ref().is_none_or(|s| s.rows >= 7000), "{name}");
        assert!(!got[0].weights.is_empty() && got[1].weights.is_empty());
        if common::kind(name).shares {
            // Grown together, it is one worker's size, not three.
            let (all, one) = (got[0].weights.len(), alone.weights.len());
            assert!(2 * all <= 3 * one, "{name}: {all} bytes, alone {one}");
        }
        let (one, all) = (alone.history[0].accuracy, got[0].history[0].accuracy);
        assert!(all >= one - 0.03, "{name}: in parts {all}, alone {one}");
    }
}

/// Members with unlike memory learn from the same rows, as many as the one
/// with the least can. With rows of their own they would not take as many
/// steps, and wait for each other until the run fails.
#[test]
fn members_with_little_memory_hold_back_the_others() {
    let src = table(large(6000), "label");
    for name in ["table-mlp", "table-boost", "table-linear"] {
        let a = common::kind(name);
        let t = src.table().unwrap();
        let answers = t.classes.map_or(0, |c| c.len());
        let size = Size {
            members: 3,
            ..Size::of(a, &t.columns, t.features.len(), answers)
        };
        let rows = |rows| Plan::of(a, rows, size).least();
        let budgets = [rows(5000), rows(2000), 0];
        let got = together(3, |g| {
            let s = Settings {
                budget: budgets[g.rank()],
                epochs: 2,
                ..TABLE_DEFAULTS
            };
            let mut t = task(name, &src, s);
            t.group = Some(g);
            fit(&t, &mimir_training::Nobody).unwrap()
        });
        let left = got[0].report.as_ref().unwrap().left;
        assert!((3990..=4010).contains(&left), "{name} left {left} out");
    }
}

/// The model of a group is no larger than the member with the least memory has
/// room for, whatever room the others have: each comes to the same trees, and
/// none waits for one that another didn't grow.
#[test]
fn a_group_grows_what_fits_the_least_memory() {
    let of = Shape {
        answers: 40,
        clean: true,
        ..Shape::new(6000, 0, 3)
    };
    let (src, s) = example("table-boost", of);
    let a = common::kind("table-boost");
    let t = src.table().unwrap();
    let size = Size {
        members: 3,
        ..Size::of(a, &t.columns, t.features.len(), 40)
    };
    let all = Plan::of(a, of.rows, size).least();
    let [large, small] = [[0; 3], [0, all, 0]].map(|budgets| {
        let got = together(3, |g| {
            let s = Settings {
                budget: budgets[g.rank()],
                ..s.clone()
            };
            let mut t = task("table-boost", &src, s);
            t.group = Some(g);
            fit(&t, &mimir_training::Nobody).unwrap()
        });
        assert_eq!(got[0].report.as_ref().unwrap().left, 0);
        (got[0].weights.len(), got[0].history[0].accuracy)
    });
    assert!(2 * small.0 < large.0, "{small:?} and {large:?}");
    assert!(small.1 >= large.1 - 0.05, "{small:?} and {large:?}");
}

/// What one of a group has of a table may be all 0, or all whole, when the table
/// isn't.
#[test]
fn a_group_counts_what_few_of_its_rows_have() {
    let mut csv = String::from("size,orders\n");
    for i in 0..600 {
        let orders = match i {
            100 => "3",
            400 => "1.5",
            _ => "0",
        };
        writeln!(csv, "{},{orders}", i % 97).unwrap();
    }
    let src = table(csv, "orders");
    let got = together(3, |g| {
        let mut t = task("number-counts", &src, TABLE_DEFAULTS);
        t.group = Some(g);
        fit(&t, &mimir_training::Nobody).unwrap()
    });
    assert!(!got[0].weights.is_empty());
}
