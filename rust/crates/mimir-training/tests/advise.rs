// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Which kind of model suits a table, tried quickly.
#![allow(clippy::unwrap_used)]

mod common;

use std::fmt::Write;

use common::{kind, regions, settings, signs, table, taught, Heard};
use mimir_runtime::Map;
use mimir_training::advise::{profile_of, quick_test};
use mimir_training::renew::score_base;
use mimir_training::report::Story;
use mimir_training::{Base, Error, Nobody, Outcome, Report};

#[test]
fn kinds_are_tried_on_a_few_rows() {
    let src = table(signs(3000, "label", false), "label");
    let p = profile_of(&src, false).unwrap();
    assert_eq!((p.rows, p.inputs, p.labels), (3000, 3, 2));
    assert!(p.rare > 0.0 && p.rare <= 0.5, "{}", p.rare);

    let r = quick_test(&src, false, &Nobody).unwrap();
    assert_eq!((r.of, r.tries.len()), (3000, 6));
    assert!(r.rows <= 2200 && r.baseline > 0.0, "{r:?}");
    for q in &r.tries {
        assert!(!q.failed && !q.arch.is_empty(), "{q:?}");
        assert!(q.low <= q.plain && q.plain <= q.high, "{q:?}");
    }
    assert!(r.tries.is_sorted_by(|a, b| a.plain >= b.plain), "{r:?}");
    assert!(r.tries[0].plain >= 0.85, "{:?}", r.tries[0]);

    let src = table(signs(1500, "amount", false), "amount");
    let r = quick_test(&src, true, &Nobody).unwrap();
    assert!(r.number && r.tries.len() == 5, "{r:?}");
    assert!(r.tries[0].plain >= 0.5, "{:?}", r.tries[0]);
}

#[test]
fn a_quick_test_can_be_stopped() {
    let src = table(signs(3000, "label", false), "label");
    let stopped = Heard {
        most: Some(0),
        ..Heard::default()
    };
    let e = quick_test(&src, false, &stopped).unwrap_err();
    assert_eq!(e, Error::Stopped);
}

/// The model a pass continued from is scored on the rows the pass is: on
/// those its own run kept aside, it gets its own score.
#[test]
fn the_version_before_is_scored_on_the_same_rows() {
    let src = table(regions(1200, 3, "label"), "label");
    for name in ["table-boost", "table-mlp"] {
        let s = settings(8, 32, 5e-3, 0.2);
        let made = taught(name, &src, s.clone());
        let mut base = base_of(&made);
        let score = |b: &Base, made: Option<&Report>| {
            score_base(&src, kind(name), &s, b, made, &Nobody).unwrap()
        };
        let own = made.history.last().unwrap().accuracy;
        let run = made.report.unwrap();
        for made in [Some(&run), None] {
            let got = score(&base, made).unwrap();
            assert!((got - own).abs() < 1e-9, "{name}: {got} and {own}");
        }
        // Other columns or answers, and there is nothing to compare.
        base.features.pop();
        assert_eq!(score(&base, Some(&run)), None);
        base.features = made.features;
        base.labels.reverse();
        assert_eq!(score(&base, Some(&run)), None);
        base.labels.reverse();

        // Nor is there when it knows the rows: it learned from all of them in
        // the end, its run parted them another way, or nobody knows how.
        let all = Report {
            learned_all: true,
            ..run.clone()
        };
        let before = Report {
            last_ticket: 0,
            ..run
        };
        for made in [all, before, Report::default()] {
            assert_eq!(score(&base, Some(&made)), None, "{name}");
        }
    }
}

/// What a run made, for a later pass to go on from.
fn base_of(made: &Outcome) -> Base {
    Base {
        weights: Map::from_bytes(&made.weights).unwrap(),
        labels: made.spec.labels.clone(),
        features: made.features.clone(),
        adapter: Vec::new(),
    }
}

/// Of rows with dates the latest are kept aside now. A version whose run picked
/// rows at random learned from most of these, so its own score is the one to go
/// by. So it is when nobody knows which rows the run picked.
#[test]
fn a_version_is_scored_on_the_latest_rows_when_its_run_was() {
    let rows = String::from_utf8(regions(300, 3, "label")).unwrap();
    for (name, says_when) in [("signup", false), ("signup_date", true)] {
        let mut csv = String::new();
        for (i, row) in rows.lines().enumerate() {
            match i {
                0 => writeln!(csv, "{name},{row}"),
                _ => writeln!(csv, "2025-{:02}-{:02},{row}", i / 28 + 1, i % 28 + 1),
            }
            .unwrap();
        }
        let src = table(csv, "label");
        let s = settings(1, 32, 5e-3, 0.2);
        let made = taught("table-boost", &src, s.clone());
        let base = base_of(&made);
        let own = made.history.last().unwrap().accuracy;
        let run = made.report.unwrap();
        assert_eq!((&*run.kept_by, run.examples), (name, 60));

        // A report from before it was noted has only its story to say so, and
        // not every kind has one. The name of the column is all there is then.
        let before = |by: Option<&str>| Report {
            kept_by: String::new(),
            story: by.map(|by| Story {
                kept_by: by.into(),
                ..Story::default()
            }),
            ..run.clone()
        };
        for (what, made, scored) in [
            ("the run itself", run.clone(), true),
            ("by dates", before(Some(name)), true),
            ("at random", before(Some("")), false),
            ("unknown", before(None), says_when),
        ] {
            let got = score_base(&src, kind("table-boost"), &s, &base, Some(&made), &Nobody);
            let got = got.unwrap();
            assert_eq!(got.is_some(), scored, "{name}: {what}");
            assert!(got.is_none_or(|got| (got - own).abs() < 1e-9), "{what}");
        }
    }
}
