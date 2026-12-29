// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Visit plans against the Go code's own: testdata/plans.json, with the
//! SHA-256 of the customers' tables, made on both sides, and of each
//! plan's days. The models that rank customers are pretend ones that
//! answer from a hash of what they are asked, on both sides.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::fmt::Write;
use std::hash::Hasher;
use std::sync::Arc;

use common::{int, messy, sum, text, Lcg};
use mimir_visits::forecast::{read_promos, History};
use mimir_visits::plan::{
    self, check_salespeople, day_off_json, plan_dates, read_salespeople, Answer, Answers, Fields,
    Input, Outcome, Ranker, Settings, Start,
};
use serde_json::{json, Value};

/// The day every plan is made on, a Sunday.
const TODAY: i64 = 20814;

/// A customers' table from a seed; `bits` says which columns it has.
fn table(seed: u64, n: i64, people: i64, bits: i64) -> String {
    let mut r = Lcg(seed);
    let has = |i: usize| bits >> i & 1 == 1;
    let mut head = vec!["Customer_ID", "name", "latitude", "longitude"];
    let names = [
        "salesperson_id",
        "visit_minutes",
        "open_minute",
        "close_minute",
        "must_visit",
        "priority",
        "order_value",
        "days_since_last_visit",
        "category",
        "branch",
        "visit_window_days",
        "channel",
    ];
    head.extend(
        names
            .iter()
            .enumerate()
            .filter(|(i, _)| has(*i))
            .map(|(_, n)| *n),
    );
    let mut out = head.join(",") + "\n";
    for i in 0..n {
        let mut id = format!("K{i:03}");
        match r.n(40) {
            0 => id.clear(),
            1 => id = format!("K{:03}", r.n(n)),
            _ => {}
        }
        let mut lat = format!("-6.{:04}", r.n(9000));
        let mut lon = format!(" 106.{:04}", 5000 + r.n(5000));
        match r.n(50) {
            0 => lat = "north".into(),
            1 => {
                lat = "0".into();
                lon = "0".into();
            }
            2 => lon = "190.5".into(),
            _ => {}
        }
        let mut row = vec![id, format!("\"Toko {i}, \"\"{}\"\"\"", r.n(9)), lat, lon];
        let mut sp = format!("S{}", 1 + r.n(people));
        if r.n(30) == 0 {
            sp = ["", "s1", "\"Budi \"\"X\""][r.n(3) as usize].into();
        }
        let mut pick = |of: Vec<String>, among: i64| of[r.n(among) as usize].clone();
        let s = |x: &[&str]| x.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        let mut cells = vec![sp];
        cells.push(pick(s(&["", "15", "45", "00:20", "900", "x"]), 6));
        cells.push(pick(s(&["", "08:30", "600", "09:00"]), 4));
        cells.push(pick(s(&["", "12:00", "960", "08:00"]), 4));
        cells.push(pick(s(&["", "no", "yes", "0", "", "", "", "Ya"]), 8));
        let own = [
            String::new(),
            format!("0.{:02}", r.n(100)),
            r.n(5).to_string(),
            "-1".into(),
            "nan".into(),
            "high".into(),
            format!("0.{:03}", r.n(1000)),
        ];
        cells.push(own[r.n(7) as usize].clone());
        let value = [
            String::new(),
            format!("{}000", r.n(900)),
            format!("\"{},000,500\"", 1 + r.n(9)),
            "-5".into(),
            "inf".into(),
            format!("{}.5", r.n(900)),
        ];
        cells.push(value[r.n(6) as usize].clone());
        let since = [
            "".into(),
            r.n(30).to_string(),
            "-1".into(),
            "2.5".into(),
            "inf".into(),
        ];
        cells.push(since[r.n(5) as usize].clone());
        cells.push(["", "warung", "Cafe", "toko"][r.n(4) as usize].into());
        cells.push(["", "Bandung", "Jakarta"][r.n(3) as usize].into());
        cells.push(r.n(20).to_string());
        cells.push(["", "online", "shop "][r.n(3) as usize].into());
        row.extend(
            cells
                .into_iter()
                .enumerate()
                .filter(|(i, _)| has(*i))
                .map(|(_, c)| c),
        );
        if r.n(60) == 0 {
            row.truncate(2 + r.n(3) as usize);
        }
        out += &(row.join(",") + "\n");
    }
    out
}

/// A JSON value as lines, numbers by their bits, as the Go side wrote it.
fn flat(out: &mut String, path: &str, v: &Value) {
    match v {
        Value::Object(m) => {
            writeln!(out, "{path}{{{}", m.len()).unwrap();
            let mut keys: Vec<&String> = m.keys().collect();
            keys.sort();
            for k in keys {
                flat(out, &format!("{path}.{k}"), &m[k]);
            }
        }
        Value::Array(a) => {
            writeln!(out, "{path}[{}", a.len()).unwrap();
            for (i, x) in a.iter().enumerate() {
                flat(out, &format!("{path}[{i}]"), x);
            }
        }
        Value::Number(n) => {
            let f = n.as_f64().unwrap();
            writeln!(
                out,
                "{path}={:016x} {}",
                f.to_bits(),
                mimir_data::gomath::g(f)
            )
            .unwrap();
        }
        Value::String(s) => writeln!(out, "{path}={s}").unwrap(),
        Value::Null => writeln!(out, "{path}=<nil>").unwrap(),
        Value::Bool(b) => writeln!(out, "{path}={b}").unwrap(),
    }
}

/// FNV-1a, 64 bits, as Go's `fnv.New64a`.
struct Fnv(u64);

impl Hasher for Fnv {
    fn finish(&self) -> u64 {
        self.0
    }
    fn write(&mut self, b: &[u8]) {
        for &x in b {
            self.0 = (self.0 ^ u64::from(x)).wrapping_mul(0x100000001b3);
        }
    }
}

/// A pretend model's answer.
fn fake(model: &str, fields: &Fields) -> Option<Answer> {
    let mut h = Fnv(0xcbf29ce484222325);
    h.write(model.as_bytes());
    let mut keys: Vec<&String> = fields.keys().collect();
    keys.sort();
    for k in keys {
        h.write(format!("\n{k}={}", fields[k]).as_bytes());
    }
    let x = h.finish();
    if x.is_multiple_of(23) {
        return None;
    }
    let p = (x % 1001) as f32 / 1000.0;
    Some(Answer {
        output: vec![(x % 9000) as f32 / 7.0 - 50.0],
        probability: vec![p, 1.0 - p],
    })
}

/// The models the Go side ranked with.
fn model(rank: &str) -> Option<Result<Ranker, String>> {
    let s = |x: &[&str]| x.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
    let yes_no = s(&["no", "yes"]);
    let new = |name, cols: &[&str], labels: &[String]| {
        Some(Ranker::new(name, s(cols), Answers::Label(labels)))
    };
    match rank {
        "chance" => new(
            "Next visit",
            &[
                "visit_window_days",
                "days_since_last_visit",
                "channel",
                "category",
            ],
            &yes_no,
        ),
        "within" => new(
            "Within",
            &["within_days", "channel", "order_value"],
            &s(&["No", "other"]),
        ),
        "days" => Some(Ranker::new(
            "Days until",
            s(&["days_since_last_visit", "channel", "visit_window_days"]),
            Answers::Number,
        )),
        "odd" => new(
            "Odd",
            &["visit_window_days", "channel"],
            &s(&["a", "b", "c"]),
        ),
        "apart" => new(
            "Apart",
            &["wind", "rain", "sun", "a", "b", "c", "d", "e", "f"],
            &yes_no,
        ),
        _ => None,
    }
}

/// A forecast's two models.
fn forecast_models() -> (Ranker, Ranker) {
    use mimir_visits::teach::{COL_SNAPSHOT, DAYS_OFF_COLUMNS, FEATURE_COLUMNS, PROMO_COLUMNS};
    let columns: Vec<String> = FEATURE_COLUMNS
        .iter()
        .chain(&PROMO_COLUMNS)
        .chain(&DAYS_OFF_COLUMNS)
        .chain(&[COL_SNAPSHOT, "order_value", "category"])
        .map(|c| (*c).to_owned())
        .collect();
    let labels = ["no".to_owned(), "yes".to_owned()];
    (
        Ranker::new(
            "F: chance of an order",
            columns.clone(),
            Answers::Label(&labels),
        )
        .unwrap(),
        Ranker::new("F: order amount", columns, Answers::Number).unwrap(),
    )
}

/// Makes a plan as the server does, some customers at a time.
fn make(c: &Value, customers: String, now: i64) -> Result<Outcome, String> {
    let settings = Settings::from_json(&c["settings"]);
    let rank = text(c, "rank");
    let history = (rank == "forecast").then(|| {
        let [orders, visits, promos, _] = messy(int(c, "history") as u64, 160, TODAY);
        let mut h = History::read(orders.as_bytes(), visits.as_bytes()).unwrap();
        h.promo_list = read_promos(promos.as_bytes()).unwrap();
        Arc::new(h)
    });
    let start = Start::read(Input {
        customers: customers.into_bytes(),
        salespeople: settings.salespeople.clone(),
        days_off: settings.days_off.clone(),
        settings,
        // 20:00 in UTC is the next morning in Jakarta.
        today: TODAY + i64::from(c["settings"]["time_zone"].is_string()),
        now,
        history,
    })?;
    if rank == "forecast" {
        let (chance, amount) = forecast_models();
        start.check(Some(&chance))?;
        let mut cs = start.customers(true)?;
        for from in (0..cs.len()).step_by(50) {
            let answers: Vec<_> = cs
                .asks(&chance, from..cs.len().min(from + 50))
                .iter()
                .map(|f| fake(&chance.name, f))
                .collect();
            cs.chances(&chance, from, &answers);
        }
        let answers: Vec<_> = cs
            .asks(&amount, 0..cs.len())
            .iter()
            .map(|f| fake(&amount.name, f))
            .collect();
        cs.amounts(0, &answers);
        return Ok(days(cs.days(Some((&chance, "Sales forecast")))));
    }
    let Some(m) = model(rank) else {
        start.check(None)?;
        return Ok(days(start.customers(false)?.days(None)));
    };
    let m = m?;
    start.check(Some(&m))?;
    let mut cs = start.customers(true)?;
    let answers: Vec<_> = cs
        .asks(&m, 0..cs.len())
        .iter()
        .map(|f| fake(&m.name, f))
        .collect();
    cs.chances(&m, 0, &answers);
    Ok(days(cs.days(Some((&m, &m.name)))))
}

fn days(days: plan::Days) -> Outcome {
    let made = std::thread::scope(|s| {
        let workers: Vec<_> = (0..3)
            .map(|_| s.spawn(|| std::iter::from_fn(|| days.plan_next()).collect::<Vec<_>>()))
            .collect();
        workers
            .into_iter()
            .flat_map(|w| w.join().unwrap())
            .collect()
    });
    plan::outcome(days.summary().clone(), made)
}

#[test]
fn plans_the_visits_go_plans() {
    let all: Value = serde_json::from_str(include_str!("../testdata/plans.json")).unwrap();
    let now = int(&all, "now");
    for (i, c) in all["plans"].as_array().unwrap().iter().enumerate() {
        let kept = Settings::from_json(&c["settings"]).to_json();
        let (mut a, mut b) = (String::new(), String::new());
        flat(&mut a, "", &kept);
        flat(&mut b, "", &c["settings"]);
        assert_eq!(a, b, "settings {i}");
        let customers = match c["customers"].as_str() {
            Some(t) => t.to_owned(),
            None => table(
                int(c, "seed") as u64,
                int(c, "n"),
                int(c, "people"),
                int(c, "bits"),
            ),
        };
        assert_eq!(
            sum(&format!("plan{i}.csv"), customers.as_bytes()),
            text(c, "table")
        );
        let got = match make(c, customers, now) {
            Err(why) => {
                assert_eq!(why, c["error"].as_str().unwrap_or("(made)"), "plan {i}");
                continue;
            }
            Ok(got) => got,
        };
        assert!(c["error"].is_null(), "plan {i}: Go says {}", c["error"]);
        let s = &got.summary;
        let summary = json!({
            "dates": format!("{} {}", s.start_date, s.end_date),
            "counts": [s.customers, s.left_out, s.unassigned, s.unplaced, s.failed, s.salespeople, s.visits, s.need_look, s.work_days],
            "km": s.km,
            "covered": s.covered,
            "warnings": if s.warnings.is_empty() { Value::Null } else { json!(s.warnings) },
            "areas": s.areas_json(),
            "days_off": if s.days_off.is_empty() { Value::Null } else { s.days_off_json() },
        });
        let (mut a, mut b) = (String::new(), String::new());
        flat(&mut a, "", &summary);
        flat(&mut b, "", &c["summary"]);
        assert_eq!(a, b, "plan {i}");
        let people: Value = got
            .people
            .iter()
            .map(|m| {
                json!({
                    "id": m.id, "name": m.name, "area": m.area,
                    "counts": [m.customers, m.visits, m.likely_left],
                    "km": m.km, "covered": m.covered, "problem": m.problem,
                    "need_look": m.need_look, "detail": m.detail, "days_off": m.off_json(),
                })
            })
            .collect();
        let mut lines = String::new();
        flat(&mut lines, "", &people);
        assert_eq!(
            sum(&format!("plan{i}.txt"), lines.as_bytes()),
            text(c, "salespeople"),
            "plan {i}"
        );
    }
}

#[test]
fn reads_salespeople_as_go_does() {
    let all: Value = serde_json::from_str(include_str!("../testdata/plans.json")).unwrap();
    for c in all["salespeople"].as_array().unwrap() {
        let b = text(c, "table");
        let got = read_salespeople(b.as_bytes()).and_then(|people| {
            assert_eq!(people.len() as i64, int(c, "read"), "{b}");
            check_salespeople(&people, 6)?;
            Ok(people)
        });
        match got {
            Err(why) => assert_eq!(why, c["error"].as_str().unwrap_or("(read)"), "{b}"),
            Ok(people) => {
                let kept = Settings {
                    salespeople: people,
                    ..Settings::default()
                };
                assert_eq!(kept.to_json()["salespeople"], c["people"], "{b}");
            }
        }
    }
    let off = plan::days_off_from_json(&json!([
        {"date": "2026-12-29", "end": "2026-12-28"}, {"date": "soon"},
        {"date": "2026-12-30", "end": "2027-01-02", "salesperson": "S1", "name": "Leave"},
    ]));
    let back: Vec<Value> = off.iter().map(day_off_json).collect();
    assert_eq!(
        json!(back),
        json!([
            {"date": "2026-12-29"},
            {"date": "2026-12-30", "end": "2027-01-02", "salesperson": "S1", "name": "Leave"},
        ])
    );
    assert!(plan_dates(&Settings::default(), 0).is_err());
}
