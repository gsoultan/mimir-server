// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What is told of a run before it is made is what the run then does.
#![allow(clippy::unwrap_used, clippy::panic)]

mod common;

use std::fmt::Write;

use common::example::{example, Shape};
use common::{kind, settings, table, task};
use mimir_arch::{registry, Architecture};
use mimir_os::cpus;
use mimir_training::foresee::{
    by_reading, by_record, made_up_beside, reads_cells, split_to_fit, tells, Foreseen, Known, Place,
};
use mimir_training::memory::{Plan, Size};
use mimir_training::narrow::Picked;
use mimir_training::{fit, Nobody, Report, Settings, Source};

fn place(budget: i64) -> Place {
    Place {
        budget,
        cpus: cpus::count(),
    }
}

/// The report of a run that may use so much memory, or why it failed.
fn made(a: &Architecture, src: &Source, s: &Settings, budget: i64) -> Result<Report, String> {
    let s = Settings {
        budget,
        ..s.clone()
    };
    let done = fit(&task(&a.name, src, s), &Nobody);
    let report = done.map(|o| o.report.unwrap_or_default());
    report.map_err(|e| e.to_string())
}

/// A table for each of these kinds that is quick to learn from, of more rows
/// than are learned from however little memory there is.
fn small(name: &str) -> Shape {
    // These learn for long from columns of words.
    let slow = [
        "discount-response",
        "few-answers",
        "find-groups",
        "forecast",
        "look-alike",
        "multi-label",
        "plan-ahead",
        "text-topics",
    ];
    Shape::new(2400, usize::from(!slow.contains(&name)), 1)
}

/// Every fourth kind that reads a table's cells, from this one.
fn kinds_of_cells(from: usize) {
    let all = registry::all().iter().filter(|a| reads_cells(a));
    for a in all.skip(from).step_by(4) {
        let of = small(&a.name);
        let (src, s) = example(&a.name, of);
        let tell = |budget| by_reading(&src, a, &s, &[place(budget)], &Nobody).unwrap()[0];
        assert!(tells(a), "{}", a.name);

        // Where not all of the rows fit it says what they would take.
        let all = tell(1).need;
        let plenty = tell(all);
        assert_eq!((plenty.keep, plenty.need), (None, all), "{}", a.name);

        let [most, least] = [all - 1, 1].map(|budget| {
            let told = tell(budget);
            let r = made(a, &src, &s, budget).unwrap();
            let what = format!("{} in {budget} bytes: {told:?}", a.name);
            let learned = of.rows - r.left;
            // A table is said to have as many rows as say what is asked for:
            // of this kind's every other one doesn't.
            let few = a.name == "few-answers";
            let (say, off) = if few { (learned / 2, 5) } else { (learned, 0) };
            let keep = told.keep.unwrap();
            assert!(keep.abs_diff(say) <= off, "{what}: {say}");
            assert_eq!(told.need, all, "{what}");
            learned
        });
        // However little there is, it learns from about two thousand, or from
        // fewer when each becomes as many numbers as a text does.
        assert!(
            (1000..=2000).contains(&least) && (2001..of.rows).contains(&most),
            "{}: {least} to {most} rows",
            a.name
        );
    }
}

#[test]
fn a_kind_of_cells_does_what_was_told() {
    kinds_of_cells(0);
}

#[test]
fn and_so_does_another() {
    kinds_of_cells(1);
}

#[test]
fn and_a_third() {
    kinds_of_cells(2);
}

#[test]
fn and_a_fourth() {
    kinds_of_cells(3);
}

/// A table of so many rows with a common answer and two rarer ones.
fn rare(rows: usize) -> Source {
    let mut csv = String::from("size,city,weight,answer\n");
    for i in 0..rows {
        let n = i * 7919 % 1000;
        let answer = match n {
            0..50 => "late",
            50..200 => "lost",
            _ => "fine",
        };
        let city = ["Solo", "Medan", "Garut"][i % 3];
        writeln!(csv, "{n},{city},{},{answer}", i % 89).unwrap();
    }
    table(csv, "answer")
}

/// What is known of a table once it is stored.
fn known(a: &Architecture, src: &Source, s: &Settings) -> Known {
    let t = src.table().unwrap();
    let answers = t.classes.as_ref().map_or(0, Vec::len);
    Known {
        rows: t.rows,
        size: Size::of(a, &t.columns, t.features.len(), answers),
        wanted: made_up_beside(src, a, s).unwrap(),
    }
}

fn near(a: usize, b: usize) -> bool {
    a.abs_diff(b) <= 5 + a.max(b) / 20
}

#[test]
fn a_kind_of_numbers_does_what_was_told() {
    let (rows, of_numbers) = (4000, example("number-boost", Shape::new(4000, 1, 2)).0);
    let of_answers = rare(rows);
    for name in ["table-boost", "table-linear", "table-mlp", "number-boost"] {
        let a = kind(name);
        assert!(tells(a) && !reads_cells(a));
        let number = name == "number-boost";
        let src = if number { &of_numbers } else { &of_answers };
        for (balance, learn_all) in [(false, false), (true, false), (true, true)] {
            let s = Settings {
                balance,
                learn_all,
                ..settings(1, 32, 0.01, 0.2)
            };
            let known = known(a, src, &s);
            assert_eq!(known.wanted > 0, balance && !number, "{name}");
            let tell = |budget| by_record(a, &s, &known, &place(budget));
            let (ten, all) = (Plan::of(a, 10, known.size).least(), tell(1).need);
            let shares: &[f64] = match name {
                "table-boost" => &[1.0, 0.8, 0.1],
                _ => &[0.8],
            };
            for &share in shares {
                let budget = ten + ((all - ten) as f64 * share).ceil() as i64;
                let told = tell(budget);
                let r = made(a, src, &s, budget).unwrap();
                let what = format!("{name} {balance} {learn_all} {share}: {told:?}");
                // It tells of the rows of all answers together, and the run takes
                // whole ones of each: three, or up to 69 different numbers.
                let left = told.keep.map_or(0, |n| rows - n);
                let off = if number { 69 } else { 3 };
                assert!(left.abs_diff(r.left) <= off, "{what}: {}", r.left);
                let short = told.keep.is_some() || told.made < told.wanted;
                assert_eq!(short, share < 1.0, "{what}");
                // The run says how many were made up beside the rows that its
                // scored model learned from.
                let made = if learn_all {
                    told.made.min(told.wanted * 4 / 5)
                } else {
                    told.made
                };
                assert!(near(made, r.made), "{what}: {}", r.made);
                assert!(share == 1.0 || !balance || number || told.made < told.wanted);
                let picked = if number { Picked::Any } else { Picked::Answers };
                assert_eq!(told.picked, picked);
                assert!(told.need > budget || share == 1.0, "{what}");
            }
        }
    }
}

#[test]
fn workers_that_share_a_run_need_less_each() {
    let src = rare(20_000);
    let plain = settings(1, 32, 0.01, 0.2);
    let balanced = Settings {
        balance: true,
        ..plain.clone()
    };
    let a = kind("table-boost");
    let least = |s: &Settings| {
        let known = known(a, &src, s);
        let all = by_record(a, s, &known, &place(1)).need;
        let fewest = |budget| split_to_fit(a, s, &known, &place(budget), 16);
        assert_eq!(
            (fewest(all), fewest(all - 1), fewest(1)),
            (Some(2), Some(2), None)
        );
        // With less memory each, more of them together learn from all rows.
        let ten = Plan::of(a, 10, known.size).least();
        let workers = fewest(ten + (all - ten) * 3 / 10).unwrap();
        assert!((3..16).contains(&workers), "{workers} workers");
        all
    };
    assert!(least(&balanced) > least(&plain));
    // One that can't be split.
    let (a, known) = (kind("table-svm"), known(kind("table-svm"), &src, &plain));
    assert_eq!(split_to_fit(a, &plain, &known, &place(1 << 40), 16), None);
}

#[test]
fn nothing_is_told_of_kinds_that_learn_otherwise() {
    for name in [
        "find-pretrained",
        "find-things",
        "outline-pretrained",
        "outline-things",
        "speech-to-text",
        "text-embedding",
    ] {
        assert!(!tells(kind(name)), "{name}");
    }
    let (src, s) = example("look-alike", small("look-alike"));
    // One that learns from numbers is told of without reading its table.
    let told = by_reading(&src, kind("table-boost"), &s, &[place(1)], &Nobody);
    assert_eq!(told.unwrap(), Vec::<Foreseen>::new());
    assert_eq!(made_up_beside(&src, kind("look-alike"), &s).unwrap(), 0);
}
