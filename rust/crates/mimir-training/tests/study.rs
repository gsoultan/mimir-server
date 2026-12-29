// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Studies: teaching over and over to see how much more rows help.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::{kind, regions, settings, table, table_error, task, Heard};
use mimir_training::report::{Report, Study};
use mimir_training::study::{fits, studyable, FOLDS, LEAST_ROWS};
use mimir_training::{fit, DatasetKind, Error, Result, Settings};

fn study(name: &str, csv: Vec<u8>, target: &str, s: Settings) -> Result<(Report, Study)> {
    let src = table(csv, target);
    let heard = Heard::default();
    let study = Settings { study: true, ..s };
    let got = fit(&task(name, &src, study), &heard)?;
    assert!(got.weights.is_empty(), "a study made a model");
    let heard = heard.all.into_inner().unwrap();
    assert!(heard
        .iter()
        .all(|&(_, step, steps, _)| steps == 1000 && step <= 1000));
    assert_eq!(heard.last().unwrap().1, 1000);
    let r = got.report.unwrap();
    assert_eq!(r.kind, "study");
    let s = r.study.clone().unwrap();
    Ok((r, s))
}

#[test]
fn a_learner_is_studied() {
    let s = settings(1, 0, 0.0, 0.2);
    let (r, s) = study("table-forest", regions(600, 3, "label"), "label", s).unwrap();
    assert_eq!(s.curve.len(), 5);
    assert_eq!((s.curve[0].rows, s.curve[4].rows), (48, 480));
    let share = |v: f64| v > 0.0 && v <= 1.0;
    assert!(s.curve.iter().all(|p| share(p.test) && share(p.learned)));
    // The answer follows the region exactly.
    assert!(s.curve[4].test >= 0.9, "{:?}", s.curve);
    assert_eq!((s.splits.len(), s.passes.len(), s.ran), (FOLDS, 0, 0));
    assert_eq!(s.fits, fits(kind("table-forest")));
    // 120 kept aside, less any exact copies of rows it learned from.
    assert!((100..=120).contains(&r.examples), "{}", r.examples);
}

#[test]
fn a_network_is_studied_pass_by_pass() {
    let s = settings(3, 32, 0.01, 0.2);
    let (_, s) = study("number-mlp", regions(300, 4, "orders"), "orders", s).unwrap();
    assert_eq!((s.ran, s.passes.len(), s.fits), (3, 6, 11));
    assert!(s.passes.iter().enumerate().all(|(i, p)| p.pass == i + 1));
}

#[test]
fn small_tables_and_odd_settings() {
    let linear = |rows, seed, s| study("table-linear", regions(rows, seed, "label"), "label", s);
    // Nothing kept aside: a fifth is, for the curve.
    let (r, s) = linear(200, 5, settings(1, 0, 0.0, 0.0)).unwrap();
    assert_eq!((r.examples, s.curve.last().unwrap().rows), (40, 160));
    // Few rows: the smallest parts are left off the curve.
    let aside = settings(1, 0, 0.0, 0.2);
    let (_, s) = linear(40, 6, aside.clone()).unwrap();
    assert!(s.curve.iter().all(|p| p.rows >= 10), "{:?}", s.curve);
    const { assert!(LEAST_ROWS > 20) };
    table_error(linear(20, 7, aside.clone()).unwrap_err());
    // A balanced run is studied on the real rows alone, and says so.
    let balance = Settings {
        balance: true,
        ..aside
    };
    assert!(linear(200, 8, balance).unwrap().1.unbalanced);
    let once = settings(1, 0, 0.0, 0.0);
    let e = study("find-groups", regions(100, 9, "label"), "label", once).unwrap_err();
    assert!(matches!(e, Error::NoStudy(_)), "{e:?}");
}

#[test]
fn what_can_be_studied() {
    let can = |name, k| studyable(kind(name), k);
    assert!(can("table-forest", DatasetKind::Table));
    assert!(can("table-mlp", DatasetKind::Table));
    assert!(!can("mnist-cnn", DatasetKind::Mnist));
    assert!(!can("find-groups", DatasetKind::Table));
    assert!(!can("find-things", DatasetKind::Photos));
}
