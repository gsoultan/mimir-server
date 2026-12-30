// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Rows sampled, made up and compared, against the Go code's own answers
//! in testdata/sample.json, testdata/synth.json and testdata/drift.json.
//! The tables are made on both sides from the same stream of numbers.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::{int, sum, text, yes, Lcg};
use mimir_data::grid::Grid;
use mimir_data::schema;
use mimir_visits::daysoff::date;
use mimir_visits::drift;
use mimir_visits::sample::{align, group_key, Columns, Part, Plan, Report, Sampler, SEED};
use mimir_visits::synth::{balance, Group, Model, Rows, TooFew};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

fn read(t: &str) -> Value {
    serde_json::from_str(t).unwrap()
}

fn list(v: &Value) -> &Vec<Value> {
    v.as_array().unwrap()
}

fn strings(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| (*s).to_owned()).collect()
}

fn lines<'a>(rows: impl IntoIterator<Item = &'a Vec<String>>) -> String {
    rows.into_iter().map(|r| r.join("|") + "\n").collect()
}

const SALES: [&str; 6] = ["Sale_ID", "customer", "day", "amount", "outcome", "city"];

/// Row i of a made-up table about `who` customers.
fn sale(r: &mut Lcg, i: i64, who: i64, classes: i64) -> Vec<String> {
    let c = r.n(who);
    let whole = 10 + (c * 37) % 900 + r.n(100);
    let mut amount = format!("{whole}.{}", r.n(10));
    if r.n(40) == 0 {
        amount.clear();
    }
    let mut day = date(20000 + r.n(700));
    if r.n(50) == 0 {
        day = "soon".into();
    }
    let mut k = r.n(classes);
    if classes == 3 {
        k = [0, 0, 0, 0, 0, 0, 0, 1, 1, 2][r.n(10) as usize];
        if k == 2 && r.n(20) > 0 {
            k = 0;
        }
    }
    let city = ["Solo", "Bogor", "Garut "][r.n(3) as usize];
    vec![
        format!("S{i}"),
        format!("C{c}"),
        day,
        amount,
        format!("o{k}"),
        city.into(),
    ]
}

fn report(r: &Report) -> Value {
    let checks: Vec<Value> = r
        .checks
        .iter()
        .map(|c| {
            json!({"Column": c.column, "Value": c.value, "All": c.all, "Kept": c.kept, "OK": c.ok})
        })
        .collect();
    json!({
        "Method": r.method, "Seen": r.seen, "Kept": r.kept, "Limit": r.limit,
        "LimitBy": r.limit_by, "Memory": r.memory, "RowBytes": r.row_bytes, "Fits": r.fits,
        "Max": r.max, "Groups": r.groups, "GroupsKept": r.groups_kept, "From": r.from,
        "Copies": r.copies, "IDColumn": r.id_column, "Capped": r.capped,
        "Threshold": r.threshold, "Answer": r.answer, "Who": r.who, "When": r.when,
        "Checks": checks, "Matches": r.matches,
    })
}

/// Go's own JSON with every number a float and no list where Go had nil,
/// so that whole ones compare.
fn plainly(v: &Value) -> Value {
    match v {
        Value::Number(n) => json!(n.as_f64()),
        Value::Null => json!([]),
        Value::Array(a) => a.iter().map(plainly).collect(),
        Value::Object(m) => {
            let m = m.iter().map(|(k, v)| (k.clone(), plainly(v)));
            Value::Object(m.collect())
        }
        v => v.clone(),
    }
}

#[test]
fn samples_the_rows_go_samples() {
    let all = read(include_str!("../testdata/sample.json"));
    for (i, want) in list(&all["cases"]).iter().enumerate() {
        let c = &want["in"];
        let mut cols = strings(&SALES);
        if yes(c, "NoID") {
            cols[0] = "ref".into();
        }
        let asked = Arc::new(AtomicUsize::new(0));
        let mut plan = Plan {
            max: int(c, "Max") as usize,
            memory: int(c, "Memory"),
            columns: Columns {
                answer: text(c, "Answer").into(),
                who: text(c, "By").into(),
                when: text(c, "When").into(),
            },
            seed: c["PlanSeed"].as_u64().unwrap(),
            newest: yes(c, "Newest"),
            decide: None,
        };
        if yes(c, "Decide") {
            let asked = asked.clone();
            plan.decide = Some(Box::new(move |cols, rows| {
                asked.store(rows.len(), Ordering::Relaxed);
                Columns {
                    answer: cols[4].clone(),
                    ..Columns::default()
                }
            }));
        }
        let mut s = Sampler::new(cols, plan);
        let mut r = Lcg(int(c, "Seed") as u64);
        let copies = int(c, "Copies");
        for k in 0..int(c, "Rows") {
            let row = sale(&mut r, k, int(c, "Who"), int(c, "Classes"));
            s.add(row.clone());
            if copies > 0 && r.n(copies) == 0 {
                s.add(row);
            }
        }
        let (rows, r) = s.done();
        assert_eq!(plainly(&report(&r)), plainly(&want["report"]), "report {i}");
        let got = sum(&format!("s{i}"), lines(&rows).as_bytes());
        assert_eq!(got, text(want, "rows"), "rows {i}");
        assert_eq!(json!(asked.load(Ordering::Relaxed)), want["asked"], "{i}");
    }
    for (newest, want) in list(&all["aligned"]).iter().enumerate() {
        lines_up(newest == 1, want);
    }
    let keys = ["", "C1", "pelanggan é"].map(|id| group_key(SEED, id));
    assert_eq!(json!(keys), all["keys"]);
}

fn lines_up(newest: bool, want: &Value) {
    let cols = strings(&SALES);
    let mut tables = Vec::new();
    for seed in 0..3u64 {
        let plan = Plan {
            max: 3000 + 2000 * seed as usize,
            columns: Columns {
                who: "customer".into(),
                when: "day".into(),
                ..Columns::default()
            },
            newest,
            ..Plan::default()
        };
        let mut s = Sampler::new(cols.clone(), plan);
        let mut r = Lcg(seed + 50);
        for k in 0..12000 {
            s.add(sale(&mut r, k, 900, 3));
        }
        tables.push(s.done());
    }
    let part = |(rows, report)| Part {
        columns: &cols,
        rows,
        report,
        who: "customer",
        when: "day",
    };
    let mut parts: Vec<Part> = tables.iter_mut().map(|(a, b)| part((a, b))).collect();
    align(&mut parts, 0);
    for (j, (rows, r)) in tables.iter().enumerate() {
        assert_eq!(json!(r.kept), want[j]["kept"], "kept {newest} {j}");
        let got = sum(&format!("a{newest}{j}"), lines(rows).as_bytes());
        assert_eq!(got, text(&want[j], "rows"), "rows {newest} {j}");
    }
}

const MIXED: [&str; 15] = [
    "id", "Email", "amount", "count", "city", "joined", "seen_at", "month", "paid", "note",
    "blank", "code", "ratio", "born", "phone",
];

/// A table with a column of each sort.
fn mixed(seed: i64, n: i64) -> Vec<Vec<String>> {
    let mut r = Lcg(seed as u64);
    let row = |i: i64| {
        let k = r.n(100);
        let c = r.n(5) as usize;
        let mut row = vec![format!("CUST-{i:04}"), format!("u{i}@example.com")];
        let whole = k * 13 + r.n(50);
        row.push(format!("{whole}.{:02}", r.n(100)));
        row.push((k / 9).to_string());
        row.push(["Solo", "Bogor", "Garut", "Tuban", "Kudus"][c].into());
        row.push(date(18000 + k * 7 + r.n(30)));
        let day = date(20000 + r.n(90));
        let (h, m, s) = (r.n(24), r.n(60), r.n(60));
        row.push(format!("{day} {h:02}:{m:02}:{s:02}"));
        let year = 2020 + r.n(5);
        row.push(format!("{year}-{:02}", 1 + r.n(12)));
        row.push(["yes", "no"][r.n(2) as usize].into());
        row.push(format!("  call {} back ", r.n(30)));
        row.push(String::new());
        row.push((1000 + i).to_string());
        row.push(format!("0.{:03}", r.n(1000)));
        let (day, month) = (1 + r.n(28), 1 + r.n(12));
        row.push(format!("{day:02}/{month:02}/{}", 1960 + r.n(40)));
        row.push(format!("08{}", 1_000_000 + i * 7));
        if r.n(8) == 0 {
            row[2].clear();
        }
        if r.n(20) == 0 {
            row[4].clear();
        }
        if r.n(30) == 0 {
            row.truncate(8);
        }
        row
    };
    (0..n).map(row).collect()
}

#[test]
fn makes_up_the_rows_go_makes_up() {
    let all = read(include_str!("../testdata/synth.json"));
    let kinds: HashMap<String, String> = [
        ("id", "key"),
        ("amount", "number"),
        ("count", "category"),
        ("city", "category"),
        ("joined", "date"),
        ("paid", "yesno"),
        ("note", "text"),
        ("code", "number"),
        ("ratio", "number"),
    ]
    .iter()
    .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
    .collect();
    for (i, want) in list(&all["tables"]).iter().enumerate() {
        let at = |k: usize| want["in"][k].as_i64().unwrap();
        let kinds = if at(2) == 1 {
            kinds.clone()
        } else {
            HashMap::new()
        };
        let mut rows = Grid::default();
        for row in mixed(at(0), at(1)) {
            rows.push(row.iter().map(String::as_str)).unwrap();
        }
        let seed = at(0) as u64 * 1_234_567_890_123;
        let m = match Model::fit(&strings(&MIXED), &rows, &kinds, seed) {
            Err(TooFew) => {
                assert!(text(want, "error").contains("too few rows"));
                continue;
            }
            Ok(m) => m,
        };
        let made: Vec<Vec<String>> = m.rows(at(3) as usize, 42).collect();
        assert_eq!(json!(made[..2]), want["first"], "first {i}");
        let got = sum(&format!("m{i}"), lines(&made).as_bytes());
        assert_eq!(got, text(want, "rows"), "rows {i}");
    }
}

#[test]
fn balances_answers() {
    let all = read(include_str!("../testdata/synth.json"));
    const WIDTH: usize = 7;
    let group = |width, blend| Group { width, blend };
    for (i, want) in list(&all["balanced"]).iter().enumerate() {
        let at = |k: usize| want["in"][k].as_i64().unwrap();
        let mut r = Lcg(at(0) as u64);
        let groups = if i == 3 {
            vec![group(4, false), group(3, false)]
        } else {
            vec![
                group(1, true),
                group(3, false),
                group(2, true),
                group(1, false),
            ]
        };
        let (mut x, mut y, mut rows) = (Vec::new(), Vec::new(), Vec::new());
        for k in 0..at(1) {
            for _ in 0..WIDTH {
                x.push(r.n(1000) as f32 / 8.0);
            }
            y.push((r.n(at(2) * 4) - at(2) * 3).max(0) as i32);
            if r.n(10) > 0 {
                rows.push(k as usize);
            }
        }
        let t = Rows {
            x: &x,
            width: WIDTH,
            y: &y,
            groups: &groups,
            scale: &[0.5, 1.0, 1.0, 1.0, 0.0, 0.01],
        };
        let (mx, my) = balance(&t, &rows, at(3) as usize, at(0) as u64);
        assert_eq!(json!(my.len()), want["made"], "{i}");
        let bits = mx.iter().flat_map(|v| v.to_le_bytes());
        let hex: String = bits.map(|b| format!("{b:02x}")).collect();
        assert_eq!(
            sum(&format!("b{i}"), hex.as_bytes()),
            text(want, "x"),
            "{i}"
        );
        let y: Vec<String> = my.iter().map(i32::to_string).collect();
        let y = format!("[{}]", y.join(" "));
        assert_eq!(sum(&format!("y{i}"), y.as_bytes()), text(want, "y"), "{i}");
    }
}

/// Question k of a check, changed in one of a few ways.
fn change(how: usize, k: usize, q: &mut HashMap<String, String>) {
    let mut set = |c: &str, v: String| q.insert(c.to_owned(), v);
    match how {
        2 => {
            set("amount", (5000 + k).to_string());
            set("count", format!("1.{k:03},5"));
            set("city", ["Blora", " Demak \"kota\"", "Solo"][k % 3].into());
        }
        3 => {
            set("paid", "perhaps".into());
            set("ratio", "many".into());
            q.remove("amount");
        }
        4 => {
            if k.is_multiple_of(2) {
                set("amount", " ".into());
                set("note", String::new());
            }
            set("city", "Tuban".into());
            set("paid", "yes".into());
        }
        5 => {
            set("ratio", "0.0001234".into());
            set("paid", "no".into());
            set("blank", "7".into());
        }
        6 => {
            set("amount", "-999.96".into());
        }
        _ => {}
    }
}

#[test]
fn tells_drift() {
    let col = |name: &str, kind: &str| schema::Column {
        name: name.into(),
        kind: kind.into(),
        ..schema::Column::default()
    };
    let mut cols = vec![
        col("amount", "number"),
        col("count", "number"),
        col("city", "category"),
        col("paid", "yesno"),
        col("note", "text"),
        col("photo", "photo"),
        col("blank", "number"),
        col("ratio", "number"),
        col("joined", "date"),
    ];
    cols[1].reads = "usual".into();
    cols[2].values = strings(&["Bogor", "Garut", "Kudus", "Solo", "Tuban"]);
    let at = [2, 3, 4, 8, 9, 10, 10, 12, 5];
    let all = read(include_str!("../testdata/drift.json"));
    for want in list(&all) {
        let mut b = drift::Builder::new(&cols);
        for row in mixed(int(want, "seed"), int(want, "rows")) {
            let cells = at.map(|k| row.get(k).map_or("", String::as_str));
            b.add(&cells);
        }
        let base = b.columns();
        let got: Vec<Value> = base.iter().map(drift::Column::to_json).collect();
        let columns = &want["columns"];
        assert_eq!(plainly(&json!(got)), plainly(columns), "{}", want["rows"]);
        let kept: Vec<_> = columns
            .as_array()
            .into_iter()
            .flatten()
            .map(drift::Column::from_json)
            .collect();
        assert_eq!(kept, base);
        for (how, want) in list(&want["checks"]).iter().enumerate() {
            let n = [99, 100, 500, 500, 500, 500, 140][how];
            let question = |(k, row): (usize, Vec<String>)| {
                let cells = cols.iter().zip(at);
                let cell =
                    |(c, k): (&schema::Column, usize)| Some((c.name.clone(), row.get(k)?.clone()));
                let mut q: HashMap<String, String> = cells.filter_map(cell).collect();
                change(how, k, &mut q);
                q
            };
            let recent = mixed(100 + how as i64, n).into_iter().enumerate();
            let questions: Vec<_> = recent.map(question).collect();
            let got: Vec<Value> = drift::compare(&base, &questions)
                .iter()
                .map(drift::Change::to_json)
                .collect();
            assert_eq!(plainly(&json!(got)), plainly(want), "check {how}");
        }
    }
}
