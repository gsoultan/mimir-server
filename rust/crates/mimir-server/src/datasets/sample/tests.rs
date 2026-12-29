// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The samples the Go server picks from the same rows (testdata/sample.json).

#![allow(clippy::unwrap_used, clippy::panic)]

use serde_json::Value;

use super::*;

/// The rows the Go side made its samples from.
fn rows(n: u64, whos: u64, dup: u64) -> Vec<Vec<String>> {
    let mut x = 12345_u64;
    let mut next = || {
        x = x
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        x >> 33
    };
    let mut out = Vec::new();
    for i in 0..n {
        let answer = match next() % 100 {
            0..3 => "rare",
            3..30 => "yes",
            _ => "no",
        };
        let day = next() % 300;
        let mut date = format!("2026-{:02}-{:02}", day / 28 % 12 + 1, day % 28 + 1);
        if next() % 50 == 0 {
            date.clear();
        }
        let who = format!("c{}", next() % whos);
        let amount = format!("{}.{:02}", next() % 500, next() % 100);
        let row = vec![i.to_string(), who, date, amount, answer.to_owned()];
        out.push(row.clone());
        if dup > 0 && i % dup == 0 {
            out.push(row);
        }
    }
    out
}

fn columns() -> Vec<String> {
    ["id", "Customer", "day", "amount", "answer"]
        .map(str::to_owned)
        .to_vec()
}

fn fnv(rows: &[Row]) -> String {
    let mut h = 14_695_981_039_346_656_037_u64;
    for row in rows {
        for b in row.cell(0).bytes().chain(*b",") {
            h = (h ^ u64::from(b)).wrapping_mul(1_099_511_628_211);
        }
    }
    format!("{h:016x}")
}

fn text(v: &Value) -> String {
    v.as_str().unwrap().to_owned()
}

#[test]
fn picks_the_rows_go_picks() {
    let want: Value = serde_json::from_str(include_str!("../../../testdata/sample.json")).unwrap();
    for w in want["cases"].as_array().unwrap() {
        let (c, r) = (&w["case"], &w["report"]);
        let name = &c["Name"];
        let mut s = Sampler::new(
            &columns(),
            Plan {
                max: usize::try_from(c["Max"].as_u64().unwrap()).unwrap(),
                memory: c["Memory"].as_i64().unwrap(),
                by: By {
                    answer: text(&c["Answer"]),
                    who: text(&c["Who"]),
                    when: text(&c["When"]),
                },
                newest: c["Newest"].as_bool().unwrap(),
                ..Plan::default()
            },
        );
        let n = |k: &str| c[k].as_u64().unwrap();
        for row in rows(n("N"), n("Whos"), n("Dup")) {
            s.add(row);
        }
        let (kept, got) = s.done();
        let checks: Vec<Check> = r["Checks"]
            .as_array()
            .unwrap_or(&Vec::new())
            .iter()
            .map(|c| Check {
                column: text(&c["Column"]),
                value: text(&c["Value"]),
                all: c["All"].as_f64().unwrap(),
                kept: c["Kept"].as_f64().unwrap(),
                ok: c["OK"].as_bool().unwrap(),
            })
            .collect();
        let n = |k: &str| r[k].as_i64().unwrap();
        let want = Report {
            method: got.method,
            seen: n("Seen"),
            kept: n("Kept"),
            limit: n("Limit"),
            limit_by: if r["LimitBy"] == "memory" {
                "memory"
            } else {
                "training"
            },
            memory: n("Memory"),
            row_bytes: n("RowBytes"),
            fits: n("Fits"),
            max: n("Max"),
            groups: n("Groups"),
            groups_kept: n("GroupsKept"),
            from: text(&r["From"]),
            copies: n("Copies"),
            id_column: text(&r["IDColumn"]),
            capped: false,
            threshold: r["Threshold"].as_f64().unwrap(),
            by: By {
                answer: text(&r["Answer"]),
                who: text(&r["Who"]),
                when: text(&r["When"]),
            },
            checks,
            matches: r["Matches"].as_bool().unwrap(),
        };
        assert_eq!(got, want, "{name}");
        assert_eq!(got.method.name(), r["Method"], "{name}");
        assert_eq!(fnv(&kept), w["hash"], "{name}");
    }
    let mut parts: Vec<Part> = [8000, 5000]
        .into_iter()
        .map(|n| {
            let by = By {
                who: "customer".into(),
                when: "day".into(),
                ..By::default()
            };
            let mut s = Sampler::new(
                &columns(),
                Plan {
                    max: 2000,
                    by: by.clone(),
                    ..Plan::default()
                },
            );
            rows(n, 600, 0).into_iter().for_each(|row| s.add(row));
            let (rows, report) = s.done();
            Part {
                columns: columns(),
                rows,
                report,
                who: by.who,
                when: by.when,
            }
        })
        .collect();
    align(&mut parts, 0);
    for (p, want) in parts.iter().zip(want["aligned"].as_array().unwrap()) {
        assert_eq!(p.report.kept, want.as_i64().unwrap());
    }
    let keys = [
        group_key(SEED, "c1"),
        group_key(7, ""),
        group_key(SEED, "é"),
    ];
    for (got, want) in keys.iter().zip(want["keys"].as_array().unwrap()) {
        assert_eq!(got.to_bits(), want.as_f64().unwrap().to_bits());
    }
}

#[test]
fn asks_what_a_big_table_is() {
    let decide: Decide = Box::new(|columns, rows| {
        assert_eq!(columns.len(), 5);
        assert!(rows.len() > 1000);
        By {
            who: "Customer".into(),
            when: "day".into(),
            ..By::default()
        }
    });
    let mut s = Sampler::new(
        &columns(),
        Plan {
            max: 1500,
            decide: Some(decide),
            ..Plan::default()
        },
    );
    rows(4000, 30, 0).into_iter().for_each(|row| s.add(row));
    let (_, report) = s.done();
    assert_eq!(report.method, Method::Recent);
    assert_eq!(report.by.who, "Customer");
}

/// Rows that get wider after the first thousand, or are few and wide from the
/// start, are held in no more than the memory meant for them.
#[test]
fn wide_rows_leave_room_for_fewer() {
    let wide = "w".repeat(1_250);
    let of = |mut plan: Plan, answers: bool, wide_from: usize, n: usize| {
        plan.memory = 8 << 20;
        let mut s = Sampler::new(&columns(), plan);
        // Twice its share of so little memory would be less than it may hold;
        // here it is that, to be quick.
        assert_eq!(s.most, MIN_HELD);
        s.most = 4 << 20;
        for (i, mut row) in rows(n as u64, 600, 0).into_iter().enumerate() {
            if i >= wide_from {
                row[3].clone_from(&wide);
                if answers {
                    row[4] = format!("answer {i}");
                }
            }
            s.add(row);
            assert!(s.bytes <= s.most, "row {i}: {} of {}", s.bytes, s.most);
        }
        // What it counts is what it holds.
        let counted = s.bytes;
        let bytes = |rows: &[Row]| rows.iter().map(|r| 3 * r.width() + 280).sum::<i64>();
        let (kept, report) = s.done();
        assert!(bytes(&kept) <= counted && kept.len() > 100, "{report:?}");
        assert_eq!(
            (report.kept, report.limit_by),
            (kept.len() as i64, "memory")
        );
        assert_eq!(report.seen, n as i64);
        // The page says what a row takes, narrow ones and wide ones together,
        // and how many fit.
        assert!(
            report.row_bytes > 1_400 && report.fits < 1_500,
            "{report:?}"
        );
        (kept, report)
    };
    let by = |answer: &str, who: &str, when: &str| Plan {
        by: By {
            answer: answer.into(),
            who: who.into(),
            when: when.into(),
        },
        ..Plan::default()
    };
    for (wide_from, n) in [(2_000, 6_000), (0, 3_000)] {
        for (plan, method) in [
            (by("", "", ""), Method::Random),
            (by("answer", "", ""), Method::Stratified),
            (by("", "Customer", "day"), Method::Whole),
        ] {
            let (_, report) = of(plan, false, wide_from, n);
            assert_eq!(report.method, method);
        }
    }
    // Most answers turn up once rows of each are already being kept aside.
    let mut plan = by("answer", "", "");
    plan.max = 1_500;
    let (_, report) = of(plan, true, 2_000, 6_000);
    assert_eq!(report.method, Method::Random);
    let mut plan = by("", "", "day");
    plan.newest = true;
    let (kept, report) = of(plan, false, 0, 3_000);
    assert_eq!(report.method, Method::Recent);
    let days = kept.iter().map(|r| r.cell(2)).filter(|day| !day.is_empty());
    assert_eq!(days.min(), Some(report.from.as_str()));
    // Every answer keeps its share.
    let (kept, _) = of(by("answer", "", ""), false, 0, 3_000);
    let rare = kept.iter().filter(|r| r.cell(4) == "rare").count();
    assert!((kept.len() / 60..kept.len() / 20).contains(&rare), "{rare}");
}

/// Short cells take little more than their text.
#[test]
fn a_row_is_held_in_little() {
    let cells: Vec<String> = ["é", "", "a,b", "", "7"].map(str::to_owned).to_vec();
    let row = Row::of(&cells);
    assert!(row.cells().eq(cells.iter().map(String::as_str)));
    assert_eq!((row.cell(2), row.cell(4), row.cell(5)), ("a,b", "7", ""));
    assert_eq!((row.cell(usize::MAX), Row::of(&[]).cell(0)), ("", ""));
    assert_eq!(row.width(), 11);
    assert_eq!(size_of_val(&*row.text) + size_of_val(&*row.ends), 6 + 5 * 4);
}
