// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Which kind of model suits a table, tried quickly.
#![allow(clippy::unwrap_used)]

mod common;

use common::{kind, regions, settings, signs, table, taught, Heard};
use mimir_runtime::Map;
use mimir_training::advise::{profile_of, quick_test};
use mimir_training::renew::score_base;
use mimir_training::{Base, Error, Nobody};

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
/// the rows it learned from itself, it gets its own score.
#[test]
fn the_version_before_is_scored_on_the_same_rows() {
    let src = table(regions(1200, 3, "label"), "label");
    for name in ["table-boost", "table-mlp"] {
        let s = settings(8, 32, 5e-3, 0.2);
        let made = taught(name, &src, s.clone());
        let mut base = Base {
            weights: Map::from_bytes(&made.weights).unwrap(),
            labels: made.spec.labels.clone(),
            features: made.features.clone(),
            adapter: Vec::new(),
        };
        let score = |b: &Base| score_base(&src, kind(name), &s, b, &Nobody).unwrap();
        let own = made.history.last().unwrap().accuracy;
        let got = score(&base).unwrap();
        assert!((got - own).abs() < 1e-9, "{name}: {got} and {own}");
        // Other columns or answers, and there is nothing to compare.
        base.features.pop();
        assert_eq!(score(&base), None);
        base.features = made.features;
        base.labels.reverse();
        assert_eq!(score(&base), None);
    }
}
