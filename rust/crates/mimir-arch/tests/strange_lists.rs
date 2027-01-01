// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Whatever a table, a question or a model file holds, the kinds that read
//! a table's cells answer or say what is wrong: they never panic and never
//! run on.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use mimir_arch::kinds::learner;
use mimir_arch::learner::{DayOff, How};
use mimir_arch::{Cells, Keeps, Module, Tensors, Unwatched};
use mimir_data::gorand::{Pcg, Rand};

/// The kinds, with the columns each needs, the answer first.
const KINDS: [(&str, &[&str]); 9] = [
    ("recommend", &["category", "customer", "rating"]),
    (
        "recommend-nearby",
        &["category", "customer", "latitude", "longitude"],
    ),
    ("forecast", &["revenue", "date", "category"]),
    ("unusual-days", &["revenue", "date", "category"]),
    ("goes-together", &["category", "order_id"]),
    ("text-topics", &["message"]),
    ("map-rows", &["revenue", "rating", "category"]),
    ("pull-details", &["customer", "message"]),
    (
        "plan-ahead",
        &["category", "customer", "revenue", "step", "left"],
    ),
];

/// What a column may be called, the way its cells are usually written, and
/// what they may hold instead.
const NAMES: [(&str, usize); 14] = [
    ("customer", 0),
    ("order_id", 0),
    ("date", 1),
    ("latitude", 2),
    ("longitude", 2),
    ("revenue", 2),
    ("rating", 3),
    ("message", 5),
    ("step", 3),
    ("left", 4),
    ("category", 6),
    ("", 7),
    ("日付", 1),
    ("n", 3),
];
const ODD: [&str; 23] = [
    "9e29",
    "",
    " ",
    "NaN",
    "inf",
    "-inf",
    "1e308",
    "-1e308",
    "1e39",
    "1e-320",
    "0",
    "-0",
    "-1",
    "yes",
    "no",
    "0001-01-01",
    "9999-12-31",
    "2026-02-30",
    "1/2/3",
    "½",
    "\u{0}",
    "İ",
    "🙂🙂🙂",
];

/// One cell: mostly what fits the column's way, one in odd something
/// strange.
fn cell(way: usize, i: usize, odd: usize, r: &mut Rand) -> String {
    if r.int_n(odd) == 0 {
        return ODD[r.int_n(ODD.len())].into();
    }
    match way {
        0 => format!("c{}", i % 25),
        1 => format!("2026-{:02}-{:02}", 1 + i / 28 % 12, 1 + i % 28),
        2 => format!("{:.3}", r.norm_float64() * 40.0),
        3 => r.int_n(6).to_string(),
        4 => ["yes", "no", "no", "no"][r.int_n(4)].into(),
        5 => format!(
            "please send order c{} to the {} before noon, thanks",
            i % 25,
            ["office", "shop", "harbour", "station"][r.int_n(4)]
        ),
        6 => ["a", "b", "c", "d"][r.int_n(4)].into(),
        _ => ODD[r.int_n(ODD.len())].into(),
    }
}

/// A table with the columns a kind needs, unless one is left out, others
/// beside them, and strange cells.
fn table(needs: &[&str], r: &mut Rand) -> Cells {
    let way = |name: &str| NAMES.iter().find(|n| n.0 == name).unwrap().1;
    let mut header: Vec<&str> = needs.to_vec();
    if r.int_n(8) == 0 {
        header.remove(r.int_n(needs.len()));
    }
    for _ in 0..r.int_n(4) {
        header.push(NAMES[r.int_n(NAMES.len())].0);
    }
    r.shuffle(&mut header);
    let usual = |n: &&str, r: &mut Rand| if r.int_n(20) == 0 { r.int_n(8) } else { way(n) };
    let ways: Vec<usize> = header.iter().map(|n| usual(n, r)).collect();
    let rows = [0, 1, 3, 40, 130, 320, 320, 320][r.int_n(8)];
    let odd = [2, 12, 60, 1 << 30][r.int_n(4)];
    let row = |i: usize, r: &mut Rand| {
        // A row may be short, or run past the header.
        let cells = if r.int_n(odd * 4) == 0 {
            r.int_n(9)
        } else {
            ways.len()
        };
        (0..cells)
            .map(|j| cell(ways.get(j).copied().unwrap_or(7), i, odd, r))
            .collect::<Vec<_>>()
    };
    let off = |r: &mut Rand| DayOff {
        first: 20_400 + r.int_n(400) as i64,
        last: 20_400 + r.int_n(400) as i64,
        name: "off".into(),
    };
    Cells {
        rows: (0..rows).map(|i| row(i, r)).collect(),
        target: needs[0].into(),
        also: (0..r.int_n(3) / 2)
            .map(|_| NAMES[r.int_n(NAMES.len())].0.to_owned())
            .collect(),
        days_off: (0..r.int_n(3)).map(|_| off(r)).collect(),
        header: header.into_iter().map(str::to_owned).collect(),
        ..Cells::default()
    }
}

/// Asks m the oddest numbers there are.
fn ask(m: &dyn Module, r: &mut Rand) {
    let odd = [
        f32::NAN,
        f32::INFINITY,
        f32::NEG_INFINITY,
        f32::MAX,
        f32::MIN,
        1e-40,
        -1.0,
        0.0,
        1.0,
        2.0,
        1e9,
    ];
    let row: Vec<f32> = (0..m.width() * 3).map(|_| odd[r.int_n(11)]).collect();
    let got = m.ask(&row).unwrap();
    assert!(got.len().is_multiple_of(m.answers()));
    // A number too few or too many is an error, or no question.
    if m.width() > 0 {
        assert!(m.ask(&row[1..]).is_err() || m.width() == 1);
    }
}

#[test]
fn any_table() {
    let mut r = Rand::new(Pcg::new(71, 72));
    for (name, needs) in KINDS {
        let l = learner(name).unwrap();
        let How::Cells(by) = l.how else { panic!() };
        let mut taught = 0;
        for _ in 0..60 {
            let c = table(needs, &mut r);
            let made = (by.makes)(&c);
            if let Keeps::Latest(of) = (by.keeps)(&c) {
                assert_eq!(of.len(), c.rows.len(), "{name}");
            }
            let Ok(got) = (by.learn)(&c, &Unwatched) else {
                continue;
            };
            taught += 1;
            let some = made.rows * made.width + made.beside;
            assert!(
                some > 0,
                "{name} says it makes nothing of a table it learns"
            );
            let t = Tensors::read(&got.model.write().unwrap()).unwrap();
            let m = (l.build)(t.shape().unwrap(), &t).unwrap();
            assert!(got.accuracy.is_finite() && got.mae.is_finite(), "{name}");
            if name != "pull-details" {
                assert_eq!(m.answers(), got.labels.len(), "{name}");
                ask(m.as_ref(), &mut r);
            }
        }
        println!("{name}: taught {taught} of 60");
    }
}

/// Another number, word or nothing in place of one of v's parts.
fn bend(v: &mut serde_json::Value, r: &mut Rand) {
    use serde_json::{json, Value};
    let size = match v {
        Value::Array(a) => a.len(),
        Value::Object(o) => o.len(),
        _ => 0,
    };
    if size == 0 || r.int_n(5) == 0 {
        let odd = [
            json!(null),
            json!(-1),
            json!(0),
            json!(1),
            json!(3),
            json!(1e300),
            json!(4_294_967_296_u64),
            json!(u64::MAX),
            json!(""),
            json!("w"),
            json!([]),
            json!({}),
            json!([1, 2, 3]),
        ];
        *v = odd[r.int_n(odd.len())].clone();
        return;
    }
    let at = r.int_n(size);
    match v {
        Value::Array(a) => bend(&mut a[at], r),
        Value::Object(o) => bend(o.values_mut().nth(at).unwrap(), r),
        _ => {}
    }
}

#[test]
fn any_file() {
    let mut r = Rand::new(Pcg::new(73, 74));
    for f in common::all() {
        let name = f.arch.name.as_str();
        if !KINDS.iter().any(|k| k.0 == name) {
            continue;
        }
        let l = learner(name).unwrap();
        let t = Tensors::read(&f.model).unwrap();
        let shape = t.shape().unwrap().to_owned();
        let mut opened = 0;
        for _ in 0..200 {
            let mut v = serde_json::from_str(&shape).unwrap();
            bend(&mut v, &mut r);
            if let Ok(m) = (l.build)(&v.to_string(), &t) {
                opened += 1;
                // One that claims to read a great many numbers holds none
                // of them, so it can't be asked here.
                if m.answers() > 0 && m.width() < 1 << 20 {
                    ask(m.as_ref(), &mut r);
                }
            }
        }
        println!("{name}: {opened} of 200 bent files open");
    }
}
