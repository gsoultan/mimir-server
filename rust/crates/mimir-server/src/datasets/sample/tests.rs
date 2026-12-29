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

fn fnv(rows: &[Vec<String>]) -> String {
    let mut h = 14_695_981_039_346_656_037_u64;
    for row in rows {
        for b in row[0].bytes().chain(*b",") {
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
