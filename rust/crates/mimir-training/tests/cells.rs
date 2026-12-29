// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Grouping, finding the odd ones out, and tables whose answer follows a
//! category: taught, opened again, and asked by column name.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::collections::HashMap;
use std::fmt::Write;

use common::{kind, open, regions, settings, table, table_error, task, taught};
use mimir_arch::ask::{encode, Files};
use mimir_data::gorand::{Pcg, Rand};
use mimir_training::{fit, Nobody, Outcome, Settings};

/// Asks what a run made, with cells by column name.
fn ask(name: &str, got: &Outcome, fields: &[(&str, &str)]) -> Vec<f32> {
    let fields: HashMap<String, String> = fields
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect();
    let row = encode(
        kind(name),
        &got.columns,
        &got.features,
        &fields,
        Files::default(),
    );
    open(name, got).ask(&row.unwrap()).unwrap()
}

fn top(scores: &[f32]) -> usize {
    (0..scores.len())
        .max_by(|&a, &b| scores[a].total_cmp(&scores[b]))
        .unwrap()
}

/// Customers of three kinds, a third of the rows each.
fn customers(rows: usize) -> String {
    let mut csv = String::from("spend,visits,plan\n");
    let mut r = Rand::new(Pcg::new(1, 2));
    for i in 0..rows {
        let (spend, visits, plan) = CENTRES[i % 3];
        let mut near = |v: f64| v * (1.0 + 0.08 * r.norm_float64());
        writeln!(csv, "{:.2},{:.1},{plan}", near(spend), near(visits)).unwrap();
    }
    csv
}

const CENTRES: [(f64, f64, &str); 3] = [
    (10.0, 1.0, "basic"),
    (200.0, 4.0, "pro"),
    (50.0, 20.0, "basic"),
];

#[test]
fn groups_are_found_and_told_apart() {
    let src = table(customers(600), "plan");
    let got = taught("find-groups", &src, settings(1, 0, 0.0, 0.0));
    let labels = &got.spec.labels;
    assert!(
        labels.len() == 3 && labels[0].starts_with("Group 1"),
        "{labels:?}"
    );
    let mut seen: Vec<usize> = CENTRES
        .iter()
        .map(|(spend, visits, plan)| {
            let (spend, visits) = (spend.to_string(), visits.to_string());
            let fields = [("spend", &*spend), ("visits", &*visits), ("plan", plan)];
            top(&ask("find-groups", &got, &fields))
        })
        .collect();
    seen.sort_unstable();
    assert_eq!(seen, [0, 1, 2]);

    // The report says how the groups came out, for the run's pictures.
    let r = got.report.unwrap();
    assert!(r.kind == "groups" && r.on_training && r.size_bytes > 0);
    assert_eq!(r.examples, 600);
    let g = serde_json::to_value(r.groups.unwrap()).unwrap();
    assert_eq!(
        (g["rows"].as_u64(), g["chosen"].as_u64()),
        (Some(600), Some(3))
    );
    let fits = g["fits"].as_array().unwrap();
    assert_eq!(fits.len(), 7);
    let best = fits[1]["score"].as_f64().unwrap();
    for f in fits.iter().filter(|f| f["k"] != 3) {
        assert!(f["score"].as_f64().unwrap() < best, "{f} beats 3 groups");
    }
    assert_eq!(g["points"].as_array().unwrap().len(), 400);
    for (g, name) in g["groups"].as_array().unwrap().iter().zip(labels) {
        assert_eq!(
            (&g["rows"], g["name"].as_str()),
            (&200.into(), Some(&**name))
        );
        assert!(!g["traits"].as_array().unwrap().is_empty());
    }
}

#[test]
fn as_many_groups_as_asked_for() {
    let src = table(customers(300), "plan");
    let s = Settings {
        groups: 5,
        ..settings(1, 0, 0.0, 0.0)
    };
    let got = taught("find-groups", &src, s);
    assert_eq!(got.spec.labels.len(), 5);
    let g = serde_json::to_value(got.report.unwrap().groups.unwrap()).unwrap();
    assert!(g["forced"] == true && g["fits"].as_array().unwrap().len() == 7);
}

#[test]
fn an_odd_reading_stands_out() {
    let mut csv = String::from("machine,temp_c,vibration\n");
    let mut r = Rand::new(Pcg::new(3, 4));
    for i in 0..2000 {
        let (temp, shake) = (60.0 + r.norm_float64(), 0.3 + 0.02 * r.norm_float64());
        writeln!(csv, "press-{},{temp:.2},{shake:.3}", i % 3).unwrap();
    }
    let got = taught("odd-one", &table(csv, ""), settings(1, 0, 0.0, 0.0));
    assert_eq!((got.spec.labels.len(), got.columns.len()), (1, 3));
    let of = |temp, shake| {
        let fields = [
            ("machine", "press-1"),
            ("temp_c", temp),
            ("vibration", shake),
        ];
        ask("odd-one", &got, &fields)[0]
    };
    let (usual, odd) = (of("60.2", "0.31"), of("95", "1.4"));
    assert!(usual < 0.55 && odd > 0.65, "usual {usual}, odd {odd}");
}

/// Small shops order a little and alike, distributors a lot and very
/// differently: an order of 30 is odd for a shop, though nearer the shops
/// than many distributors are to one another.
#[test]
fn odd_is_told_among_neighbours() {
    let mut csv = String::from("kind,units,lines\n");
    let mut r = Rand::new(Pcg::new(11, 12));
    for i in 0..1200 {
        if i % 2 == 0 {
            let units = 10.0 + r.norm_float64();
            writeln!(csv, "shop,{units:.1},{}", 3 + r.int_n(2)).unwrap();
        } else {
            let units = 400.0 + 150.0 * r.norm_float64();
            writeln!(csv, "distributor,{units:.0},{}", 10 + r.int_n(30)).unwrap();
        }
    }
    let got = taught("odd-one-local", &table(csv, ""), settings(1, 0, 0.0, 0.0));
    let of = |kind, units, lines| {
        let fields = [("kind", kind), ("units", units), ("lines", lines)];
        ask("odd-one-local", &got, &fields)[0]
    };
    let usual = (of("shop", "10", "3"), of("distributor", "450", "20"));
    let odd = of("shop", "30", "4");
    assert!(
        usual.0 < 0.6 && usual.1 < 0.6 && odd > 0.7,
        "{usual:?} {odd}"
    );
}

#[test]
fn trees_read_categories() {
    let src = table(regions(1500, 2, "label"), "label");
    for name in ["table-boost", "table-forest"] {
        let got = taught(name, &src, settings(1, 0, 0.0, 0.2));
        assert!(got.history[0].accuracy >= 0.98, "{name}: {:?}", got.history);
        let yes = got.spec.labels.iter().position(|l| l == "yes").unwrap();
        for region in 0..12 {
            let place = format!("region-{region:02}");
            let says = ask(name, &got, &[("region", &place), ("visits", "2")]);
            assert_eq!(top(&says) == yes, region % 3 == 1, "{name}: {place}");
        }
        // One it never saw is answered all the same.
        let says = ask(name, &got, &[("region", "elsewhere"), ("visits", "2")]);
        assert_eq!(says.len(), 2);
    }
}

#[test]
fn counts_never_go_below_zero() {
    let src = table(regions(2000, 3, "orders"), "orders");
    let got = taught("number-counts", &src, settings(1, 0, 0.0, 0.2));
    assert!(got.history[0].mae < 1.2, "{:?}", got.history);
    let of = |place, visits| {
        ask(
            "number-counts",
            &got,
            &[("region", place), ("visits", visits)],
        )[0]
    };
    for visits in ["0", "2", "4", "40"] {
        assert!(of("region-00", visits) > 0.0 && of("region-01", visits) > 0.0);
    }
    // More visits, more orders; an odd region orders more.
    let (low, high) = (of("region-00", "0.5"), of("region-00", "3.5"));
    assert!(high > 1.5 * low && of("region-01", "0.5") > low);
    let src = table(
        "x,y\n1,2\n2,-1\n3,4\n4,0\n5,1\n6,2\n7,0\n8,3\n9,1\n10,0\n",
        "y",
    );
    let e = fit(
        &task("number-counts", &src, settings(1, 0, 0.0, 0.0)),
        &Nobody,
    );
    assert!(table_error(e.unwrap_err()).contains("below 0"));
}
