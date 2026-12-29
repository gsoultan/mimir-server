// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Several workers teaching one model together.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::{large, table, task, taught, together, Heard};
use mimir_arch::Tensors;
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
