// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Each shape of result on one list.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;

use mimir_data::gotime::days_from_civil;
use serde_json::{json, Value};

use super::super::timeline::periods_ahead;
use super::super::{given, shape_name, Lists, Shape};
use super::{make, on, shape, strings, table, Made};

/// The crates of `TestSolutionShapes`, answered: which fruit is in each,
/// and what it is worth.
const COLUMNS: [&str; 8] = [
    "crate", "width", "height", "price", "region", "day", "Fruit", "Worth",
];

fn crates() -> Vec<Vec<String>> {
    table(&[
        &[
            "A",
            "1.1",
            "0.9",
            "10",
            "north",
            "2026-01-05",
            "apple",
            "9.9",
        ],
        &[
            "B",
            "-1.2",
            "-0.8",
            "4",
            "south",
            "2026-01-05",
            "pear",
            "3.9",
        ],
        &[
            "C",
            "1.4",
            "1.2",
            "30",
            "north",
            "2026-01-06",
            "apple",
            "29.8",
        ],
        &[
            "D",
            "-0.9",
            "-1.1",
            "8",
            "south",
            "2026-01-06",
            "pear",
            "7.8",
        ],
        &[
            "E",
            "0.8",
            "1.0",
            "12",
            "north",
            "2026-01-07",
            "apple",
            "11.7",
        ],
        &[
            "F",
            "-1.5",
            "-1.4",
            "1",
            "south",
            "2026-01-07",
            "pear",
            "0.9",
        ],
    ])
}

fn ready(r: &Value) -> Result<Shape, String> {
    let columns = strings(&COLUMNS);
    Shape::new(r, &columns, 6, "Worth", Arc::new(Lists::new()))
}

fn of_crates(r: &Value) -> Made {
    make(&ready(r).unwrap(), crates()).unwrap()
}

#[test]
fn ranks_the_top_two_by_price_in_each_region() {
    let m = of_crates(&json!({
        "shape": "ranked", "by": "price", "top": 2, "group_by": "region", "keep": ["region", "price"],
    }));
    assert_eq!(m.header(), "Rank|price|region|Worth");
    assert_eq!(m.column(1), ["30", "12", "8", "4"]);
    assert_eq!(m.column(0), ["1", "2", "1", "2"]);
}

#[test]
fn sums_up_each_fruit() {
    let m = of_crates(&json!({
        "shape": "summary", "group_by": "Fruit",
        "sums": [{"how": "sum", "column": "price"}, {"how": "count"}],
    }));
    assert_eq!(m.header(), "Fruit|Total price|Rows");
    assert_eq!(
        m.rows,
        table(&[&["apple", "52", "3"], &["pear", "13", "3"]])
    );
}

#[test]
fn flags_the_cheap_pears() {
    let m = of_crates(&json!({
        "shape": "alerts", "keep": ["crate"],
        "rules": [{"label": "Cheap pear", "column": "price", "op": "under", "value": "5"}],
    }));
    assert_eq!(m.column(0), ["B", "F"]);
    assert_eq!(m.column(m.header.len() - 1), ["Cheap pear", "Cheap pear"]);
}

#[test]
fn gives_crates_to_people_and_days() {
    let people = json!([
        {"name": "Ana", "match": "north"}, {"name": "Budi", "match": "south", "limit": 2},
    ]);
    // Crates go to the person for their region, dearest first.
    let m = of_crates(&json!({
        "shape": "assign", "people": people, "match_column": "region", "by": "price",
        "keep": ["crate"],
    }));
    assert_eq!(m.column(0), ["Ana", "Ana", "Ana", "Budi", "Budi", ""]);
    assert_eq!(m.column(1), ["C", "E", "A", "D", "B", "F"]);
    assert_eq!(m.notes["left_out"], 1);
    // Two a day from a Monday.
    let m = of_crates(&json!({
        "shape": "plan", "people": people, "match_column": "region", "by": "price",
        "per_day": 2, "days": 2, "start": "2026-03-02", "keep": ["crate"],
    }));
    assert_eq!(m.header[..4], ["Person", "Day", "Stop", "crate"]);
    assert_eq!(
        m.column(1),
        [
            "2026-03-02",
            "2026-03-02",
            "2026-03-03",
            "2026-03-02",
            "2026-03-02"
        ]
    );
}

#[test]
fn recommends_the_best_crate_for_each_region() {
    let mut r = json!({
        "shape": "recommend", "key": "region", "item": "crate", "by": "Worth", "top": 1,
    });
    let m = of_crates(&r);
    assert_eq!(m.header(), "region|Rank|crate|Worth");
    assert_eq!(m.column(2), ["C", "D"]);
    r["key"] = json!("");
    let e = ready(&r).err().unwrap();
    assert_eq!(e, "Pick the id column: recommendations are for each id");
}

#[test]
fn sorts_into_two_groups_by_price() {
    let m = of_crates(&json!({
        "shape": "groups", "count": 2, "using": ["price"], "keep": ["crate"],
    }));
    assert_eq!(m.rows.len(), 6);
    let notes = m.notes.to_string();
    assert!(notes.contains(r#""name":"Group 1""#) && notes.contains("price"));
}

#[test]
fn asks_about_and_lays_out_a_timeline() {
    let sh = ready(&json!({
        "shape": "timeline", "key": "region", "date": "day", "value": "Worth",
        "every": "week", "ahead": 3,
    }))
    .unwrap();
    assert_eq!(sh.periods().len(), 3);
    let own: Vec<_> = crates().into_iter().map(|r| r[..6].to_vec()).collect();
    let mut asked = sh.expand(given(own), &on).unwrap();
    assert_eq!(asked.total, 6);
    let mut rows = Vec::new();
    while let Some(mut row) = asked.rows.next().unwrap() {
        let worth = format!("{}", rows.len());
        row.extend(["apple".into(), worth]);
        rows.push(row);
    }
    // The latest of each region: E of the north and F of the south.
    let ids: Vec<_> = rows.iter().map(|r| r[0].as_str()).collect();
    assert_eq!(ids, ["E", "E", "E", "F", "F", "F"]);
    assert_eq!(rows[1][5], sh.periods()[1]);
    let m = make(&sh, rows).unwrap();
    assert_eq!(
        m.rows,
        table(&[&["north", "0", "1", "2"], &["south", "3", "4", "5"]])
    );
    assert_eq!(m.header[1..], *sh.periods());
}

#[test]
fn periods_go_on_from_the_end_of_a_month() {
    let from = days_from_civil(2026, 1, 31);
    assert_eq!(
        periods_ahead(from, "month", 3),
        ["2026-03-03", "2026-04-03", "2026-05-03"]
    );
    assert_eq!(periods_ahead(from, "week", 1), ["2026-02-07"]);
    let end = days_from_civil(2026, 12, 31);
    assert_eq!(periods_ahead(end, "day", 1), ["2027-01-01"]);
    assert_eq!(periods_ahead(end, "month", 1), ["2027-01-31"]);
    assert_eq!(
        periods_ahead(end, "quarter", 2),
        ["2027-03-31", "2027-07-01"]
    );
    assert_eq!(periods_ahead(end, "semester", 1), ["2027-07-01"]);
    let leap = days_from_civil(2028, 2, 29);
    assert_eq!(periods_ahead(leap, "year", 2), ["2029-03-01", "2030-03-01"]);
}

#[test]
fn names_the_shapes() {
    for shape in ["ranked", "summary", "alerts", "assign", "plan", "recommend"] {
        assert!(shape_name(shape).is_some(), "{shape}");
    }
    assert_eq!(shape_name("cube"), None);
    let e = ready(&json!({"shape": "cube"})).err();
    assert!(e.is_some());
}

/// A table is as long as its rows, so its rows go through one at a time:
/// one is read from the source for each one taken.
#[test]
fn a_table_streams_a_million_rows() {
    let sh = shape(
        &json!({"shape": "table", "keep": ["b"]}),
        &["a", "b"],
        &Arc::new(Lists::new()),
    )
    .unwrap();
    let read = AtomicUsize::new(0);
    let rows = || {
        let n = read.fetch_add(1, Ordering::Relaxed);
        Ok((n < 1_000_000).then(|| vec![String::new(), n.to_string()]))
    };
    let mut made = sh.apply(Box::new(rows), &on).unwrap();
    let mut n = 0;
    while let Some(row) = made.rows.next().unwrap() {
        assert_eq!(row, [n.to_string()]);
        n += 1;
        assert_eq!(read.load(Ordering::Relaxed), n);
    }
    assert_eq!(n, 1_000_000);
}

/// Every shape gives up soon after it is told to stop, though its rows
/// never end.
#[test]
fn every_shape_stops_when_told() {
    let people = json!([{"name": "Ana"}]);
    for r in [
        json!({"shape": "table"}),
        json!({"shape": "ranked", "by": "price"}),
        json!({"shape": "summary", "group_by": "region"}),
        json!({"shape": "alerts", "rules": [{"label": "x", "column": "price", "op": "over", "value": "50"}]}),
        json!({"shape": "alerts", "by": "price", "rules": [{"label": "x", "column": "price", "op": "over", "value": "50"}]}),
        json!({"shape": "assign", "people": people}),
        json!({"shape": "plan", "people": people}),
        json!({"shape": "recommend", "key": "region", "item": "crate", "by": "price"}),
        json!({"shape": "groups", "count": 2, "using": ["price"]}),
        json!({"shape": "timeline", "key": "region", "date": "day", "value": "Worth"}),
    ] {
        let sh = ready(&r).unwrap();
        let (n, told) = (AtomicUsize::new(0), AtomicBool::new(false));
        let row = crates().remove(0);
        let rows = || {
            if n.fetch_add(1, Ordering::Relaxed) == 100_000 {
                told.store(true, Ordering::Relaxed);
            }
            Ok(Some(row.clone()))
        };
        let stop = || told.load(Ordering::Relaxed);
        let ended = sh
            .apply(Box::new(rows), &stop)
            .and_then(|mut made| super::read(&mut made).map(|rows| rows.len()));
        assert_eq!(ended, Err("stopped".into()), "{r}");
        assert!(n.load(Ordering::Relaxed) < 110_000, "{r}");
    }
}

/// An error of the rows is the result's.
#[test]
fn passes_on_why_rows_cant_be_read() {
    for shape in ["table", "summary"] {
        let sh = ready(&json!({"shape": shape})).unwrap();
        let rows = || Err("The rows can't be read.".into());
        let ended = sh
            .apply(Box::new(rows), &on)
            .and_then(|mut made| super::read(&mut made));
        assert_eq!(ended, Err("The rows can't be read.".into()), "{shape}");
    }
}
