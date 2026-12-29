// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! A fit tells how far it is while it runs, and one that is stopped ends
//! then, not once it is done.

#![allow(clippy::unwrap_used, clippy::panic)]

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use mimir_arch::kinds::learner;
use mimir_arch::learner::{How, Inputs, Watch};
use mimir_arch::{Data, Error, Task};

/// Stops a fit once it says it has begun.
#[derive(Default)]
struct Impatient {
    heard: Mutex<Vec<(usize, usize)>>,
    begun: AtomicBool,
}

impl Watch for Impatient {
    fn progress(&self, done: usize, total: usize) {
        self.heard.lock().unwrap().push((done, total));
        self.begun.store(done > 0, Ordering::Relaxed);
    }

    fn stopped(&self) -> bool {
        self.begun.load(Ordering::Relaxed)
    }
}

/// So many rows of eight numbers, and which of two answers each has.
fn table(rows: usize) -> Data {
    let mut d = Data {
        features: 8,
        ..Data::default()
    };
    let mut s = 1u32;
    for _ in 0..rows {
        let mut sum = 0.0;
        for k in 0..8u8 {
            s = s.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let v = (s >> 16) as f32 / 65_536.0;
            sum += v * f32::from(k % 3);
            d.x.push(v);
        }
        d.y.push(f32::from(u8::from(sum > 3.4)));
    }
    d
}

#[test]
fn a_stopped_fit_ends_part_way() {
    // Enough rows that each takes some seconds when it is left alone.
    for (kind, rows) in [
        ("table-forest", 60_000),
        ("table-boost", 60_000),
        ("table-xgboost", 60_000),
    ] {
        let How::Table(fit) = learner(kind).unwrap().how else {
            panic!("{kind} reads cells")
        };
        let w = Impatient::default();
        let got = fit(
            &table(rows),
            Task::Classification(2),
            &Inputs::default(),
            &w,
        );
        assert_eq!(got.err(), Some(Error::Stopped), "{kind}");
        let heard = w.heard.into_inner().unwrap();
        let (done, total) = *heard.last().unwrap();
        assert!(done < total, "{kind} went on to the end: {heard:?}");
    }
}
