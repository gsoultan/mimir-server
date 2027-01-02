// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! More tables than the fixtures hold, taught to the kinds that read a
//! table's cells: several series, months and hours, days off, ratings,
//! places without a category, text among numbers, and tables each must
//! refuse. testdata/lists.json.gz holds what the Go learners made of them,
//! and pulls.json.gz the details Go pulled out of awkward texts.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeMap;
use std::fs::File;
use std::sync::Arc;

use flate2::read::GzDecoder;
use mimir_arch::kinds::details::Details;
use mimir_arch::kinds::learner;
use mimir_arch::learner::{ByCells, DayOff, How, Learned};
use mimir_arch::{Cells, Module, Tensors, Unwatched};
use mimir_data::gotime::{days_from_civil, from_unix};
use mimir_data::schema::Column;
use serde_json::Value;

/// What Go kept in the file called name.
fn kept(name: &str) -> Vec<Value> {
    let path = format!("{}/testdata/{name}", env!("CARGO_MANIFEST_DIR"));
    serde_json::from_reader(GzDecoder::new(File::open(path).unwrap())).unwrap()
}

fn strings(v: &Value) -> Vec<String> {
    serde_json::from_value(v.clone()).unwrap_or_default()
}

/// Numbers Go wrote as text, so that NaN is one too.
fn numbers(v: &Value) -> Vec<f32> {
    strings(v).iter().map(|n| n.parse().unwrap()).collect()
}

/// The table a learner was given.
fn cells(go: &Value) -> Cells {
    let csv = go["csv"].as_str().unwrap().as_bytes();
    let mut rows = mimir_data::csv::Reader::new(csv).read_all().unwrap();
    let day = |d: &Value| DayOff {
        first: d[0].as_i64().unwrap(),
        last: d[1].as_i64().unwrap(),
        name: d[2].as_str().unwrap().into(),
    };
    Cells {
        header: rows.remove(0),
        rows: rows.into_iter().collect(),
        target: go["target"].as_str().unwrap().into(),
        also: strings(&go["also"]),
        days_off: go["days_off"]
            .as_array()
            .into_iter()
            .flatten()
            .map(day)
            .collect(),
        ..Cells::default()
    }
}

/// A model taught here of a table Go taught one of.
struct Both {
    go: Value,
    mine: Learned,
    model: Arc<dyn Module>,
}

impl Both {
    /// A figure here and Go's.
    fn figure(&self, name: &str) -> (f64, f64) {
        let mine = match name {
            "mae" => self.mine.mae,
            _ => self.mine.accuracy,
        };
        (mine, self.go[name].as_f64().unwrap())
    }

    /// The most an answer is off Go's, next to how large it is.
    fn off(&self) -> f32 {
        let mut worst = 0f32;
        for q in self.go["asked"].as_array().into_iter().flatten() {
            let mine = self.model.ask(&numbers(&q["input"])).unwrap();
            let go = numbers(&q["output"]);
            assert_eq!(mine.len(), go.len());
            for (a, b) in mine.iter().zip(&go) {
                assert_eq!(a.is_nan(), b.is_nan(), "{a}, Go's {b}");
                worst = worst.max((a - b).abs() / b.abs().max(1.0));
            }
        }
        worst
    }
}

/// A column of weeks as it is named here: by its Monday. When these tables
/// were taught, Go had a week go from Thursday to Wednesday, and named one
/// the table doesn't have after its Thursday.
fn from_monday(mut c: Column) -> Column {
    if c.name != "week" {
        return c;
    }
    for name in &mut c.values {
        let part = |at: std::ops::Range<usize>| name[at].parse::<i64>().unwrap();
        let (day, month, year) = (part(0..2), part(3..5), part(6..10));
        let days = days_from_civil(year, u32::try_from(month).unwrap(), 1) + day - 1;
        // 1 January 1970 was a Thursday.
        if days.rem_euclid(7) == 0 {
            let monday = from_unix((days + 4) * 86_400, 0);
            *name = format!("{:02}.{:02}.{}", monday.day, monday.month, monday.year);
        }
    }
    c
}

/// Teaches the kind called name each of its tables, checks it refuses the
/// ones Go did in the same words, and returns the others, with the same
/// questions and answers.
fn teach(name: &str) -> Vec<Both> {
    let l = learner(name).unwrap();
    let How::Cells(ByCells { learn: fit, .. }) = l.how else {
        panic!("{name} doesn't read cells")
    };
    let mut out = Vec::new();
    for go in kept("lists.json.gz") {
        if go["arch"] != name {
            continue;
        }
        let c = cells(&go);
        let mine = match (fit(&c, &Unwatched), go["error"].as_str()) {
            (Ok(mine), None) => mine,
            (Err(e), Some(says)) => {
                assert_eq!(e.to_string(), says);
                continue;
            }
            (Ok(_), Some(says)) => panic!("{name}: Go refuses {:?}: {says}", c.header),
            (Err(e), None) => panic!("{name}: refuses {:?}: {e}", c.header),
        };
        let columns = go["columns"].as_array().unwrap().iter();
        let columns: Vec<Column> = columns.map(Column::from_json).map(from_monday).collect();
        assert_eq!(mine.columns, columns, "{name}: columns of {:?}", c.header);
        let t = Tensors::read(&mine.model.write().unwrap()).unwrap();
        let model = (l.build)(t.shape().unwrap(), &t).unwrap();
        let both = Both { go, mine, model };
        println!(
            "{name} of {:?}: accuracy {:?}, mae {:?}, answers off {}",
            c.header,
            both.figure("accuracy"),
            both.figure("mae"),
            both.off()
        );
        out.push(both);
    }
    assert!(!out.is_empty());
    out
}

/// Each table's score and answers come out.
fn same(name: &str, by: f32) {
    for b in teach(name) {
        for figure in ["accuracy", "mae"] {
            let (mine, go) = b.figure(figure);
            assert!(
                (mine - go).abs() < 1e-6,
                "{name}: {figure} {mine}, Go's {go}"
            );
        }
        assert!(b.off() < by, "{name}: off by {}", b.off());
        assert_eq!(b.mine.labels, strings(&b.go["labels"]), "{name}");
    }
}

#[test]
fn kinds_that_leave_nothing_to_chance() {
    same("recommend-nearby", 1e-6);
    same("goes-together", 1e-6);
    same("unusual-days", 1e-6);
    same("text-topics", 1e-5);
}

#[test]
fn recommend() {
    // Picks lead to the same answers wherever learning starts from; the
    // few best ratings of 150 people move by a tenth with it, in Go too.
    for (b, by) in teach("recommend").iter().zip([1e-5, 2.0]) {
        let (mine, go) = b.figure("accuracy");
        assert!(mine > go - 0.1, "{mine}, Go's {go}");
        assert!(b.off() < by, "off by {}", b.off());
        assert_eq!(b.mine.labels, strings(&b.go["labels"]));
    }
}

#[test]
fn forecast() {
    let mut alike = 0;
    for b in teach("forecast") {
        let (mine, go) = b.figure("mae");
        assert!(mine <= go * 1.1, "{mine}, Go's {go}");
        assert_eq!(b.mine.labels, strings(&b.go["labels"]));
        alike += usize::from(b.off() == 0.0);
    }
    // Where smoothing, or a slow seller's rate, does best, the forecast is
    // Go's to the last digit.
    assert_eq!(alike, 6);
}

#[test]
fn map_rows() {
    for b in teach("map-rows") {
        let (mine, go) = b.figure("accuracy");
        assert!((mine - go).abs() < 1e-6, "{mine}, Go's {go}");
        assert_eq!(b.mine.labels, strings(&b.go["labels"]));
        // Two columns weigh as much as each other on either side of the
        // map, so which one a side turns to is only rounding in Go.
        let turned = b.mine.columns.len() == 2;
        for q in b.go["asked"].as_array().unwrap() {
            let mine = b.model.ask(&numbers(&q["input"])).unwrap();
            for (a, go) in mine.iter().zip(numbers(&q["output"])) {
                let (a, go) = if turned {
                    (a.abs(), go.abs())
                } else {
                    (*a, go)
                };
                assert!((a - go).abs() < 1e-5, "{a}, Go's {go}");
            }
        }
    }
}

#[test]
fn pull_details() {
    for b in teach("pull-details") {
        let (mine, go) = b.figure("accuracy");
        assert!((mine - go).abs() < 1e-9, "{mine}, Go's {go}");
        assert_eq!(b.mine.labels, strings(&b.go["labels"]));
        // It learned the same clues, which weigh as much.
        let fields = |shape: &str| {
            let all: Value = serde_json::from_str(shape).unwrap();
            all["fields"].as_array().unwrap().clone()
        };
        let mine = fields(b.mine.model.shape().unwrap());
        for (mine, go) in mine.iter().zip(fields(b.go["shape"].as_str().unwrap())) {
            assert_eq!(mine["shapes"], go["shapes"]);
            let (mine, go) = (weights(mine), weights(&go));
            assert!(mine.keys().eq(go.keys()));
            for (clue, w) in &mine {
                assert!(
                    (w - go[clue]).abs() < 1e-9,
                    "{clue}: {w}, Go's {}",
                    go[clue]
                );
            }
        }
    }
}

/// How much each clue of a detail says, and that there is none.
fn weights(field: &Value) -> BTreeMap<String, f64> {
    let mut out: BTreeMap<String, f64> = serde_json::from_value(field["clues"].clone()).unwrap();
    out.insert("(none)".into(), field["none"].as_f64().unwrap());
    out
}

#[test]
fn plan_ahead() {
    for b in teach("plan-ahead") {
        assert_eq!(b.mine.labels, strings(&b.go["labels"]));
        let mine = |name: &str| b.mine.report[name].as_f64().unwrap();
        let go = |name: &str| b.go["plan"][name].as_f64().unwrap();
        println!("plan-ahead: {:?}, Go's {}", b.mine.report, b.go["plan"]);
        assert_eq!(mine("examples"), go("Journeys"));
        assert!((mine("plan_logged") - go("Logged")).abs() < 1e-9);
        assert!((mine("plan_steps") - go("Steps")).abs() < 1e-9);
        assert!((mine("plan_value") - go("Plan")).abs() < 0.1 * go("Plan"));
        assert!(mine("plan_low") > mine("plan_logged"));
        // It picks what Go's does wherever one action is clearly the best.
        for q in b.go["asked"].as_array().unwrap() {
            let own = b.model.ask(&numbers(&q["input"])).unwrap();
            let go = numbers(&q["output"]);
            let top = |v: &[f32]| (0..v.len()).max_by(|a, b| v[*a].total_cmp(&v[*b])).unwrap();
            let (pick, best) = (top(&own), top(&go));
            assert!(go[pick] > go[best] * 0.9, "{own:?}, Go's {go:?}");
        }
    }
}

#[test]
fn pulls_the_details_go_does() {
    for go in kept("pulls.json.gz") {
        let t = Tensors::new().with_shape(go["shape"].as_str().unwrap());
        let d = Details::read(&t.write().unwrap()).unwrap();
        for q in go["asked"].as_array().unwrap() {
            let text = q["text"].as_str().unwrap();
            let got = d.pull(text);
            for (mine, go) in got.iter().zip(q["got"].as_array().unwrap()) {
                let at = (go[0].as_str(), go[1].as_u64(), go[2].as_u64());
                let own = (
                    Some(mine.text.as_str()),
                    Some(mine.start as u64),
                    Some(mine.end as u64),
                );
                assert_eq!(own, at, "{} in {text:?}", mine.label);
                let chance = go[3].as_f64().unwrap();
                assert!(
                    (mine.chance - chance).abs() < 1e-9,
                    "{} in {text:?}: {}, Go's {chance}",
                    mine.label,
                    mine.chance
                );
            }
        }
    }
}
