// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! How much memory a table takes while it is read. It is all one test, so
//! that nothing else runs beside what it measures.
#![cfg(target_os = "linux")]
#![allow(clippy::unwrap_used)]

mod common;

use common::{kind, signs, table, Heard};
use mimir_arch::Unwatched;
use mimir_training::advise::{profile_of, quick_test};
use mimir_training::holdout::held_out_rows;
use mimir_training::load::load;
use mimir_training::memory::need_memory;
use mimir_training::{Error, Report, Settings};

/// What the system says of this process's memory, in megabytes.
fn held(what: &str) -> u64 {
    let all = std::fs::read_to_string("/proc/self/status").unwrap();
    let line = all.lines().find_map(|l| l.strip_prefix(what)).unwrap();
    let kb = line.trim().trim_end_matches(" kB");
    kb.parse::<u64>().unwrap() >> 10
}

/// What f gives, and how many megabytes it took at most.
fn taking<T>(f: impl FnOnce() -> T) -> (T, u64) {
    // 5 forgets the most it ever held.
    std::fs::write("/proc/self/clear_refs", "5").unwrap();
    let before = held("VmRSS:");
    let got = f();
    (got, held("VmHWM:").saturating_sub(before))
}

#[test]
fn only_the_rows_used_become_numbers() {
    // A column of sentences makes a thousand numbers of each row: 120 MB of
    // these.
    let src = table(signs(30_000, "label", true), "label");
    const FEW: u64 = 60;

    let (p, took) = taking(|| profile_of(&src, false).unwrap());
    assert_eq!((p.rows, p.texts), (30_000, 1));
    assert!(took < FEW, "describing it took {took} MB");

    // Stopped once it has its rows, before the first kind learns.
    let stopped = Heard {
        most: Some(0),
        ..Heard::default()
    };
    let (e, took) = taking(|| quick_test(&src, false, &stopped).unwrap_err());
    assert_eq!(e, Error::Stopped);
    assert!(took < FEW, "a quick test took {took} MB");

    let a = kind("table-boost");
    let width = src.table().unwrap().features.len();
    assert!(width > 1000);
    let s = Settings {
        hold_out: 0.2,
        budget: need_memory(a, 5000, width),
        ..Settings::default()
    };
    let (l, took) = taking(|| load(&src, a, &s, 42, &Unwatched).unwrap());
    assert!((25_000..25_010).contains(&l.left), "{} left out", l.left);
    assert!(took < FEW, "a run that fits 5,000 rows took {took} MB");
    let made = |left, last_ticket| Report {
        left,
        last_ticket,
        ..Report::default()
    };
    let few = made(l.left, l.last_ticket());
    let columns = l.columns.clone();
    drop(l);

    // Whether the run left any out or had memory for all of them.
    for (made, kept) in [(few, 1000), (made(0, u64::MAX), 6000)] {
        let (rows, took) = taking(|| {
            let found = held_out_rows(&src, a, &s, &made, &columns, false);
            found.unwrap().unwrap().0
        });
        let about = kept * 99 / 100..=kept;
        assert!(about.contains(&rows.len()), "{} rows", rows.len());
        assert!(took < FEW, "finding its rows again took {took} MB");
    }
}
