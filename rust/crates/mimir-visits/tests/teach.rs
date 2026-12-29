// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What orders, visits and records teach, against the Go code's own
//! answers: testdata/teach.json and testdata/records.json, with the
//! SHA-256 of the tables. The tables read are made on both sides, the
//! examples people see and `messy`'s.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use mimir_visits::forecast::{read_days_off, read_promos, History, Look, Sampled};
use mimir_visits::offers::{Place, Scope};
use mimir_visits::proof::{self, prove};
use mimir_visits::reasons::word;
use mimir_visits::{daysoff::date, example, history::Spec, records};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fmt::Write;

/// The SHA-256 of `text`, kept in $MIMIR_VISITS_DUMP too when it is set,
/// to compare one that differs with Go's.
fn sum(name: &str, text: &[u8]) -> String {
    if let Ok(dir) = std::env::var("MIMIR_VISITS_DUMP") {
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(format!("{dir}/{name}"), text).unwrap();
    }
    let mut out = String::new();
    for b in Sha256::digest(text) {
        write!(out, "{b:02x}").unwrap();
    }
    out
}

/// A steady stream of numbers, the same as the one Go's tables were made
/// with.
struct Lcg(u64);

impl Lcg {
    fn n(&mut self, n: i64) -> i64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        ((self.0 >> 33) % n as u64) as i64
    }
}

/// A small company's tables from a seed: kinds, branches, promos and
/// products that repeat, and cells that can't be read.
fn messy(seed: u64, customers: i64, today: i64) -> [String; 4] {
    let mut r = Lcg(seed);
    let kinds = ["warung", "Cafe", "", "toko \"\"besar\"\""];
    let branches = ["Bandung", "Jakarta", "Solo, Raya"];
    let mut o =
        String::from("customer_id,order_date,product,amount,customer_category,branch,promo\n");
    let mut v = String::from("customer_id,visit_date,ordered\n");
    for c in 0..customers {
        let kind = kinds[r.n(4) as usize];
        let branch = branches[r.n(3) as usize];
        let gap = 4 + r.n(40);
        let size = 1 + r.n(50);
        let stop = {
            let k = r.n(3);
            today - k * r.n(120)
        };
        let mut day = today - 420 + r.n(200);
        while day < stop {
            for _ in 0..1 + r.n(3) {
                let whole = size * (1000 + r.n(9000));
                let mut amount = format!("{whole}.{:02}", r.n(100));
                match r.n(60) {
                    0 => amount = "free".into(),
                    1 => amount.clear(),
                    2 => amount = "Rp 12.500".into(),
                    _ => {}
                }
                let promo = if r.n(6) == 0 {
                    format!("Promo {}", r.n(4))
                } else {
                    String::new()
                };
                let product = (c + r.n(6)) % 17;
                writeln!(
                    o,
                    "K{c:03},{},P{product},{amount},\"{kind}\",\"{branch}\",{promo}",
                    date(day)
                )
                .unwrap();
            }
            if r.n(3) > 0 {
                let ok = ["yes", "no", "", "maybe"][r.n(4) as usize];
                writeln!(v, "K{c:03},{},{ok}", date(day - r.n(9))).unwrap();
            }
            day += 1 + r.n(2 * gap);
        }
    }
    let mut p = String::from("name,start,end,products,customer_category\n");
    for i in 0..6 {
        let start = today - 200 + i * 42;
        let kind = if i % 2 == 1 { "warung" } else { "" };
        let end = date(start + 10 + r.n(20));
        writeln!(p, "Promo {i},{},{end},P{},{kind}", date(start), i * 2).unwrap();
    }
    let mut d = String::from("start,end,name,salesperson\n");
    for i in 0..8 {
        let start = today - 350 + i * 52;
        let who = if i % 3 == 2 { "S1" } else { "" };
        let end = date(start + r.n(6));
        writeln!(d, "{},{end},Off {i},{who}", date(start)).unwrap();
    }
    [o, v, p, d]
}

fn int(v: &Value, k: &str) -> i64 {
    v[k].as_i64().unwrap()
}

fn text<'a>(v: &'a Value, k: &str) -> &'a str {
    v[k].as_str().unwrap()
}

fn yes(v: &Value, k: &str) -> bool {
    v[k].as_bool().unwrap()
}

/// The tables case `c` was made from: orders, visits, promos, days off.
fn tables(c: &Value) -> [String; 4] {
    let today = int(c, "Today");
    let mut t = if int(c, "Seed") == 0 {
        let (o, v, p) = example::orders(today);
        [o, v, p, example::days_off(today)].map(|b| String::from_utf8(b).unwrap())
    } else {
        messy(int(c, "Seed") as u64, int(c, "Customers"), today)
    };
    if !yes(c, "Visits") {
        t[1].clear();
    }
    t
}

fn read(c: &Value, t: &[String; 4]) -> Result<History, String> {
    let mut h = History::read(t[0].as_bytes(), t[1].as_bytes()).unwrap();
    if yes(c, "Promos") {
        h.promo_list = read_promos(t[2].as_bytes()).unwrap();
    }
    if yes(c, "DaysOff") {
        h.days_off = Some(read_days_off(t[3].as_bytes()).unwrap());
    }
    if int(c, "Months") > 0 {
        h.recent(int(c, "Months"))?;
    }
    h.look = Look {
        recent: int(c, "Recent"),
        longer: int(c, "Longer"),
        average: int(c, "Average"),
    };
    h.sampled = yes(c, "Sampled").then(|| Sampled {
        seen: 123_456,
        kept: 1000,
        from: "2024-01-02".into(),
        capped: false,
    });
    Ok(h)
}

/// Where the customers are: a few without a place, a kind or a branch.
fn places(ids: &[String]) -> HashMap<String, Place> {
    let some = ids.iter().enumerate().filter(|(k, _)| k % 11 != 10);
    some.map(|(k, id)| {
        let place = Place {
            lat: -6.9 + (k % 23) as f64 * 0.013,
            lon: 107.6 + (k % 7) as f64 * 0.021,
            located: k % 13 != 5,
            kind: if k % 5 == 0 { "Warung" } else { "" }.into(),
            branch: if k % 4 == 1 { "JAKARTA" } else { "" }.into(),
        };
        (id.clone(), place)
    })
    .collect()
}

fn offers(c: &Value, h: &History) -> String {
    let (today, days) = (int(c, "Today"), int(c, "Days"));
    let mut ids: Vec<String> = h.customers.keys().cloned().collect();
    ids.sort_unstable();
    ids.push("nobody".into());
    let scope = Scope {
        mode: text(c, "Mode").into(),
        km: c["Km"].as_f64().unwrap(),
        branch: text(c, "Branch").into(),
        same_kind: yes(c, "SameKind"),
    };
    let places = places(&ids);
    let mut offers = h.offers(scope, &places, today, days);
    let mut out = String::new();
    for id in &ids {
        let o = offers.of(id);
        let items: Vec<String> = o
            .items
            .iter()
            .map(|i| {
                let mut s = format!("{{\"item\":{}", json!(i.item));
                if i.promo {
                    s += ",\"promo\":true";
                }
                if i.buyers != 0 {
                    write!(s, ",\"buyers\":{}", i.buyers).unwrap();
                }
                if i.peers != 0 {
                    write!(s, ",\"peers\":{}", i.peers).unwrap();
                }
                s + "}"
            })
            .collect();
        let last = h.last_visit(id);
        writeln!(
            out,
            "{id}|{}|{}|[{}]|{}|{}|{}|{}|{},{}|{}",
            o.products.join(","),
            o.promos.join(","),
            items.join(","),
            o.widened,
            word("en", &o.parts),
            word("id", &o.parts),
            h.sold(id, today - 40, today),
            last.unwrap_or(0),
            last.is_some(),
            h.outlook(id, today, days).reason,
        )
        .unwrap();
    }
    out
}

/// The cells of a row by name, in the order of their names.
fn cells(m: &HashMap<String, String>) -> String {
    let mut keys: Vec<_> = m.iter().collect();
    keys.sort_unstable();
    keys.iter().map(|(k, v)| format!("{k}={v};")).collect()
}

fn check_proof(name: &str, want: &Value, h: &History) {
    let c = &want["in"];
    let rows = match h.backtest(int(c, "Today"), int(c, "Delay")) {
        Err(e) => return assert_eq!(e, text(want, "backtest_error"), "{name}"),
        Ok(rows) => rows,
    };
    let mut out = String::new();
    let (mut chance, mut amount) = (Vec::new(), Vec::new());
    for (k, b) in rows.iter().enumerate() {
        let features = cells(&b.features.map());
        writeln!(
            out,
            "{},{},{},{},{features}",
            b.id, b.day, b.ordered, b.amount
        )
        .unwrap();
        let p = ((k * 7919) % 1000) as f64 / 1000.0;
        chance.push(if b.ordered { (p + 1.0) / 2.0 } else { p });
        amount.push(((k * 104_729) % 5000) as f64 * 37.5);
    }
    for m in proof::shuffled(&rows, &[0, 3, 14, 40]) {
        writeln!(out, "{}", cells(&m)).unwrap();
    }
    assert_eq!(
        sum(&format!("{name}.backtest"), out.as_bytes()),
        text(want, "backtest"),
        "backtest {name}"
    );
    let mut got = prove(&rows, &chance, &amount);
    let points: Vec<String> = got
        .points
        .iter()
        .map(|p| format!("[{},{}]", p.0, p.1))
        .collect();
    let points = format!("[{}]", points.join(","));
    assert_eq!(
        sum(&format!("{name}.points"), points.as_bytes()),
        text(want, "points"),
        "points {name}"
    );
    if name != "0" {
        got.points.truncate(3);
    }
    assert_eq!(got.to_json(), want["check"], "check {name}");
    assert_eq!(proof::Check::from_json(&want["check"]), got, "{name}");
    assert_eq!(json!(proof::auc(&rows, &amount)), want["auc"], "auc {name}");
}

#[test]
fn teaches_offers_and_proves_as_go_does() {
    let all: Value = serde_json::from_str(include_str!("../testdata/teach.json")).unwrap();
    for (i, want) in all["cases"].as_array().unwrap().iter().enumerate() {
        let c = &want["in"];
        let t = tables(c);
        assert_eq!(
            sum(&format!("{i}.orders"), t.concat().as_bytes()),
            text(want, "orders"),
            "the tables of {i}"
        );
        let h = match read(c, &t) {
            Err(e) => {
                assert_eq!(e, text(want, "recent"), "{i}");
                continue;
            }
            Ok(h) => h,
        };
        let today = int(c, "Today");
        let ex = h.examples(today, int(c, "Delay"));
        match &ex {
            Err(e) => assert_eq!(e, text(want, "examples_error"), "{i}"),
            Ok(ex) => {
                let made = json!([ex.chance_rows, ex.amount_rows, ex.bought, ex.step]);
                assert_eq!(made, want["made"], "made {i}");
                let got = sum(&format!("{i}.chance"), &ex.chance);
                assert_eq!(got, text(want, "chance"), "chance {i}");
                let got = sum(&format!("{i}.amount"), &ex.amount);
                assert_eq!(got, text(want, "amount"), "amount {i}");
            }
        }
        let ex = ex.unwrap_or_default();
        let found = h.find(today).to_json(ex.chance_rows, ex.bought);
        assert_eq!(found, want["findings"], "findings {i}");
        let got = sum(&format!("{i}.offers"), offers(c, &h).as_bytes());
        assert_eq!(got, text(want, "offers"), "offers {i}");
        check_proof(&i.to_string(), want, &h);
    }
    for l in all["looks"].as_array().unwrap() {
        let n = |i: usize| l["look"][i].as_i64().unwrap();
        let look = Look {
            recent: n(0),
            longer: n(1),
            average: n(2),
        };
        assert_eq!(look.check().err().unwrap_or_default(), text(l, "error"));
        assert_eq!(look.columns().join(","), text(l, "columns"));
    }
}

fn known(s: &Spec) -> Value {
    let cols = s.known();
    if cols.is_empty() {
        return Value::Null;
    }
    cols.iter()
        .map(|c| json!({"name": c.name, "reads": c.reads}))
        .collect()
}

#[test]
fn reads_records_as_go_does() {
    let all: Value = serde_json::from_str(include_str!("../testdata/records.json")).unwrap();
    for (i, want) in all.as_array().unwrap().iter().enumerate() {
        let today = int(want, "today");
        let spec = Spec::of(&want["raw"]).normal();
        assert_eq!(spec.to_json(), want["spec"], "{i}");
        for (k, v) in want["known"].as_array().into_iter().flatten().enumerate() {
            assert_eq!(known(&spec)[k]["name"], v["name"], "{i}");
            assert_eq!(known(&spec)[k]["reads"], v["reads"], "{i}");
        }
        assert_eq!(known(&spec).is_null(), want["known"].is_null(), "{i}");
        assert_eq!(json!(spec.kinds()), want["kinds"], "{i}");

        let (invoices, visits, companies) = example::history(today);
        let mut logs = if yes(want, "first") {
            vec![invoices, visits]
        } else {
            vec![visits]
        };
        logs.truncate(spec.logs.len());
        let details = if spec.details.is_some() {
            companies
        } else {
            Vec::new()
        };
        let h = records::History::read(&spec, &logs, &details, today).unwrap();
        let name = format!("h{}.{today}", i / 2);
        match h.examples(today) {
            Err(e) => {
                let e = format!("history: {e}");
                assert_eq!(e, text(want, "examples_error"), "{name}");
                assert_eq!(h.find(today).to_json(None), want["findings"], "{name}");
            }
            Ok(ex) => {
                let got = sum(&format!("{name}.table"), &ex.table);
                assert_eq!(got, text(want, "table"), "table {name}");
                assert_eq!(json!(ex.rows), want["rows"], "{name}");
                assert_eq!(json!(ex.sample), want["sample"], "{name}");
                assert_eq!(h.find(today).to_json(Some(&ex)), want["findings"], "{name}");
                let peek = h.peek_examples(today).unwrap();
                assert!(peek.table.is_empty());
                assert_eq!((peek.rows, peek.sample), (ex.rows, ex.sample), "{name}");
            }
        }
        let mut out = String::new();
        for k in 0..130 {
            let mut who = vec![format!("CO-{k:04}")];
            if spec.who().len() > 1 {
                who.push(["paid", "open", "cancelled", "", "never"][k % 5].into());
            }
            if k == 7 {
                who.clear();
            }
            if k == 9 {
                who[0] = format!(" {} ", who[0]);
            }
            for day in [today, today - 77] {
                let (fields, why) = h.at(day, &who);
                writeln!(out, "{}{why}", cells(&fields)).unwrap();
            }
        }
        let first: Vec<&str> = out.lines().take(5).collect();
        assert_eq!(json!(first), want["at_first"], "{name}");
        let got = sum(&format!("{name}.at"), out.as_bytes());
        assert_eq!(got, text(want, "at"), "at {name}");
    }
}
