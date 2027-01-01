// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The kinds taught from past rows and how each turned out: taught here
//! from the tables the Go server taught them from, they must do as well on
//! the rows kept aside; taught from made-up tables, they must find what was
//! put in them; and a table they can't learn from is refused in the words
//! the Go server used.

#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::too_many_lines
)]

mod common;

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use common::Fixture;
use mimir_arch::kinds::learner;
use mimir_arch::learner::{ByCells, How, Learned, Watch};
use mimir_arch::{Cells, Error, Module, Tensors, Unwatched};
use mimir_data::gorand::{Pcg, Rand};
use mimir_data::schema::encode_row;

/// The kinds and what each is scored by.
const KINDS: [(&str, &str); 12] = [
    ("look-alike", "AUC"),
    ("multi-label", "AUC"),
    ("discount-response", "AUC"),
    ("number-range", "in range"),
    ("find-duplicates", ""),
    ("time-to-event", "concordance"),
    ("who-to-target", "AUC of the uplift"),
    ("several-numbers", "close"),
    ("rating-scale", "right"),
    ("few-answers", "right"),
    ("best-action", ""),
    ("put-in-order", "NDCG"),
];

/// Teaches the kind called name from c.
fn teach(name: &str, c: &Cells) -> Result<Learned, Error> {
    let How::Cells(ByCells { learn, .. }) = learner(name).unwrap().how else {
        panic!("{name} reads numbers")
    };
    learn(c, &Unwatched)
}

/// The model learned, as it is opened again from its file.
fn opened(name: &str, l: &Learned) -> Arc<dyn Module> {
    let t = Tensors::read(&l.model.write().unwrap()).unwrap();
    (learner(name).unwrap().build)(t.shape().unwrap(), &t).unwrap()
}

/// A model taught here, to ask by column name.
struct Taught {
    learned: Learned,
    model: Arc<dyn Module>,
}

impl Taught {
    fn new(name: &str, c: &Cells) -> Taught {
        let learned = teach(name, c).unwrap();
        let model = opened(name, &learned);
        assert_eq!(model.answers(), learned.labels.len(), "{name}");
        Taught { learned, model }
    }

    fn ask(&self, fields: &[(&str, &str)]) -> Vec<f32> {
        let fields: HashMap<&str, &str> = fields.iter().copied().collect();
        let cells: Vec<String> = self
            .learned
            .columns
            .iter()
            .map(|c| (*fields.get(c.name.as_str()).unwrap_or(&"")).to_owned())
            .collect();
        let mut x = Vec::new();
        encode_row(&mut x, &self.learned.columns, &cells, |_| {});
        self.model.ask(&x).unwrap()
    }

    fn best(&self, fields: &[(&str, &str)]) -> &str {
        let y = self.ask(fields);
        let best = (0..y.len()).fold(0, |a, b| if y[b] > y[a] { b } else { a });
        &self.learned.labels[best]
    }
}

/// A table of these columns and lines, the last column its answer unless
/// told.
fn table(header: &str, lines: impl IntoIterator<Item = String>, target: &str) -> Cells {
    let cells = |l: &str| l.split(',').map(str::to_owned).collect::<Vec<_>>();
    Cells {
        header: cells(header),
        rows: lines.into_iter().map(|l| cells(&l)).collect(),
        target: target.to_owned(),
        ..Cells::default()
    }
}

fn dice(a: u64, b: u64) -> Rand {
    Rand::new(Pcg::new(a, b))
}

fn yes(v: bool) -> &'static str {
    if v {
        "yes"
    } else {
        "no"
    }
}

fn of(f: &Fixture) -> Cells {
    let also = f.settings["Also"].as_str().unwrap_or("");
    Cells {
        also: also.lines().map(str::to_owned).collect(),
        ..f.cells()
    }
}

/// What a question to each kind names and what it answers are the Go
/// server's.
#[test]
fn asks_and_answers() {
    for (name, _) in KINDS {
        let Some(f) = common::one(name).filter(|f| !f.data.is_empty()) else {
            continue;
        };
        let m = Taught::new(name, &of(&f));
        assert_eq!(m.learned.columns, f.columns, "{name}");
        assert_eq!(m.learned.labels, f.spec.labels, "{name}");
    }
}

/// Each kind is taught from its table in a few orders, which part it
/// differently into the rows to learn from and those to score on, and the
/// scores the Go server got on the same rows are in taught-rows.json. One
/// order says little: some kinds are scored on less than a hundred rows.
/// ORDERS says how many of the 12 to try.
#[test]
fn learns_as_well_as_the_go_server() {
    let go: HashMap<String, Vec<[f64; 2]>> =
        serde_json::from_str(include_str!("../testdata/taught-rows.json")).unwrap();
    let orders = std::env::var("ORDERS").ok().and_then(|n| n.parse().ok());
    let mut worse = Vec::new();
    for (name, what) in KINDS {
        let (Some(go), Some(f)) = (go.get(name), common::one(name)) else {
            continue;
        };
        if f.data.is_empty() {
            continue;
        }
        let table = of(&f);
        let (mut mine, mut theirs) = ([0.0; 2], [0.0; 2]);
        let start = std::time::Instant::now();
        let go = &go[..orders.unwrap_or(3).clamp(1, go.len())];
        let n = go.len() as f64;
        for (seed, go) in (1..).zip(go) {
            let mut c = table.clone();
            let mut order: Vec<usize> = (0..c.rows.len()).collect();
            dice(seed, 1).shuffle(&mut order);
            c.rows = c.rows.only(&order);
            let l = teach(name, &c).unwrap();
            for (sum, v) in mine.iter_mut().zip([l.accuracy, l.mae]) {
                *sum += v / n;
            }
            for (sum, v) in theirs.iter_mut().zip(go) {
                *sum += v / n;
            }
        }
        let said = format!(
            "{name}: {what} {:.4} (Go {:.4}), off by {:.4} (Go {:.4})",
            mine[0], theirs[0], mine[1], theirs[1]
        );
        println!("{said}, {:.1?}", start.elapsed());
        // A range is best when it holds what it says, not the most.
        let short = if name == "number-range" {
            (mine[0] - 0.8).abs() - (theirs[0] - 0.8).abs()
        } else {
            theirs[0] - mine[0]
        };
        if short > 0.02 || mine[1] > 1.03 * theirs[1] {
            worse.push(said);
        }
    }
    assert!(worse.is_empty(), "{}", worse.join("\n"));
}

/// The kinds without trees learn the very model the Go server did.
#[test]
fn learns_the_same_weights_as_the_go_server() {
    for name in ["look-alike", "find-duplicates"] {
        let Some(f) = common::one(name) else { continue };
        let learned = teach(name, &of(&f)).unwrap();
        let (mine, go) = (learned.model, Tensors::read(&f.model).unwrap());
        let json = |t: &Tensors| -> serde_json::Value {
            serde_json::from_str(t.shape().unwrap()).unwrap()
        };
        assert_eq!(json(&mine), json(&go), "{name}");
        assert_eq!(
            mine.tensors.keys().collect::<Vec<_>>(),
            go.tensors.keys().collect::<Vec<_>>()
        );
        for (k, t) in &go.tensors {
            assert_eq!(mine.tensors[k].dims, t.dims, "{name} {k}");
            let (mut a, mut b) = (mine.floats(k).unwrap(), t.floats().unwrap());
            if k == "Calib" {
                a.sort_by(f32::total_cmp);
                b.sort_by(f32::total_cmp);
            }
            for (a, b) in a.iter().zip(&b) {
                assert!(
                    (a - b).abs() <= 2e-6 * b.abs().max(1.0),
                    "{name} {k}: {a}, not {b}"
                );
            }
        }
    }
}

#[test]
fn finds_who_is_like_the_best() {
    // Best customers are big manufacturers that order often.
    let mut r = dice(1, 2);
    let c = table(
        "customer_id,industry,employees,orders_12m,best_customer",
        (0..800).map(|i| {
            let best = i % 4 == 0;
            let mut industry = ["retail", "food", "finance"][r.int_n(3)];
            let (mut people, mut orders) = (10 + r.int_n(200), r.int_n(6));
            if best {
                industry = "manufacturing";
                (people, orders) = (300 + r.int_n(500), 8 + r.int_n(10));
            }
            format!("C{i},{industry},{people},{orders},{}", yes(best))
        }),
        "best_customer",
    );
    let m = Taught::new("look-alike", &c);
    assert!(m.learned.columns.iter().all(|c| c.name != "customer_id"));
    assert!(m.learned.accuracy >= 0.9, "AUC {}", m.learned.accuracy);
    let like = m.ask(&[
        ("industry", "manufacturing"),
        ("employees", "550"),
        ("orders_12m", "12"),
    ])[0];
    let unlike = m.ask(&[
        ("industry", "retail"),
        ("employees", "20"),
        ("orders_12m", "1"),
    ])[0];
    assert!(like > 30.0 && unlike < 10.0, "{like}, {unlike}");
}

#[test]
fn says_which_answers_apply() {
    // Cafes buy coffee and milk, bakeries flour and sugar, and both
    // sometimes buy cups.
    let mut r = dice(3, 4);
    let c = table(
        "segment,orders_12m,product_lines",
        (0..900).map(|i| {
            let segment = ["cafe", "bakery"][i % 2];
            let mut lines = Vec::new();
            if segment == "cafe" {
                lines.push("coffee");
                if r.float64() < 0.8 {
                    lines.push("milk");
                }
            } else {
                lines.push("flour");
                if r.float64() < 0.7 {
                    lines.push("sugar");
                }
            }
            if r.float64() < 0.3 {
                lines.push("cups");
            }
            format!("{segment},{},{}", r.int_n(20), lines.join("; "))
        }),
        "product_lines",
    );
    let m = Taught::new("multi-label", &c);
    assert_eq!(
        m.learned.labels,
        ["coffee", "cups", "flour", "milk", "sugar"]
    );
    assert!(m.learned.accuracy >= 0.75, "AUC {}", m.learned.accuracy);
    let y = m.ask(&[("segment", "cafe"), ("orders_12m", "10")]);
    assert!(
        y[0] > 0.9 && y[2] < 0.1 && y[3] > 0.6 && y[1] > 0.15 && y[1] < 0.45,
        "{y:?}"
    );
}

#[test]
fn says_what_a_discount_does() {
    // Each 5% of discount raises the chance of closing, more for small
    // shops; a bigger discount gives away more.
    let mut r = dice(5, 6);
    let c = table(
        "segment,deal_size,discount_pct,won",
        (0..3000).map(|_| {
            let small = r.int_n(2) == 0;
            let d = 5 * r.int_n(5);
            let p = if small {
                0.1 + 0.03 * d as f64
            } else {
                0.2 + d as f64 / 100.0
            };
            let segment = if small { "small" } else { "large" };
            format!(
                "{segment},{},{d},{}",
                1000 + r.int_n(9000),
                yes(r.float64() < p)
            )
        }),
        "won",
    );
    let m = Taught::new("discount-response", &c);
    assert_eq!(
        m.learned.labels.join(","),
        "best discount %,chance at the best discount,chance at 0%,chance at 5%,chance at 10%,chance at 15%,chance at 20%"
    );
    let small = m.ask(&[("segment", "small"), ("deal_size", "5000")]);
    let large = m.ask(&[("segment", "large"), ("deal_size", "5000")]);
    assert!(small[2..].is_sorted() && large[2..].is_sorted());
    // Small shops: 0.1 at 0% to 0.7 at 20%, so 20% keeps the most (0.56);
    // large: 0.2 to 0.4, so 20% keeps 0.32 and 0% 0.2.
    assert!(
        small[2] < 0.25 && small[6] > 0.5 && small[0] == 20.0,
        "{small:?}"
    );
    assert!(large[2] < large[6] && large[6] < 0.55, "{large:?}");
}

#[test]
fn a_range_is_as_wide_as_it_must_be() {
    // Units grow with stores; the spread is wider for big chains.
    let mut r = dice(7, 8);
    let c = table(
        "chain,stores,units",
        (0..2000).map(|_| {
            let big = r.int_n(2) == 0;
            let mut stores = 1 + r.int_n(5);
            let mut spread = 2.0;
            if big {
                stores += 20;
                spread = 30.0;
            }
            let units = (10.0 * stores as f64 + spread * r.norm_float64()).max(0.0);
            format!("{},{stores},{units:.1}", if big { "big" } else { "small" })
        }),
        "units",
    );
    let m = Taught::new("number-range", &c);
    let held = m.learned.accuracy;
    assert!((0.72..=0.88).contains(&held), "{held} in their range");
    let small = m.ask(&[("chain", "small"), ("stores", "3")]);
    let big = m.ask(&[("chain", "big"), ("stores", "23")]);
    assert!(
        small[1] < small[0] && small[0] < small[2] && small[2] - small[1] < 15.0,
        "{small:?}"
    );
    assert!(
        big[2] - big[1] > 40.0 && big[0] > 200.0 && big[0] < 260.0,
        "{big:?}"
    );
}

#[test]
fn finds_the_same_business_twice() {
    let known = [
        ("PT Maju Jaya", "Jakarta"),
        ("Maju Jaya PT", "Jakarta"),
        ("CV Sumber Rejeki", "Bandung"),
        ("Toko Sinar Abadi", "Surabaya"),
        ("Sinar Abadi Toko", "Surabaya"),
        ("PT Maju Bersama", "Medan"),
    ];
    let known = known.map(|(n, c)| (n.to_owned(), c));
    let more = (0..40).map(|i| (format!("Toko Aneka {i}"), "Jakarta"));
    let c = table(
        "customer_id,customer_name,city",
        known
            .into_iter()
            .chain(more)
            .enumerate()
            .map(|(i, (name, city))| format!("C{i},{name},{city}")),
        "city",
    );
    let m = Taught::new("find-duplicates", &c);
    assert_eq!(m.learned.labels.last().unwrap(), "(no match)");
    assert_eq!(m.learned.columns.len(), 3);
    let ask =
        |id, name, city| m.best(&[("customer_id", id), ("customer_name", name), ("city", city)]);
    assert_eq!(ask("C0", "PT Maju Jaya", "Jakarta"), "C1 Maju Jaya PT");
    assert!(ask("", "maju jaya", "jakarta").contains("Maju Jaya"));
    assert_eq!(ask("C2", "CV Sumber Rejeki", "Bandung"), "(no match)");
    assert!(ask("", "Sinar Abadi", "Surabaya").contains("Sinar Abadi"));
}

#[test]
fn says_when_it_happens() {
    // Busy shops reorder in about 10 days, quiet ones in about 60; each
    // was watched for up to 90 days, so many quiet ones haven't yet.
    let mut r = dice(8, 9);
    let c = table(
        "segment,visits_last_90d,days_watched,reordered",
        (0..1500).map(|i| {
            let busy = i % 2 == 0;
            let (mut mean, mut visits) = (60.0, r.int_n(3));
            if busy {
                (mean, visits) = (10.0, 3 + r.int_n(5));
            }
            let (when, watched) = (r.exp_float64() * mean, 5.0 + r.float64() * 85.0);
            let segment = if busy { "busy" } else { "quiet" };
            let happened = when <= watched;
            let days = if happened { when } else { watched };
            format!("{segment},{visits},{days:.1},{}", yes(happened))
        }),
        "reordered",
    );
    let m = Taught::new("time-to-event", &c);
    assert_eq!(m.learned.columns.last().unwrap().name, "within_days");
    // Two kinds of shop allow about 0.68.
    assert!(m.learned.accuracy >= 0.6, "{}", m.learned.accuracy);
    let chance = |segment, visits, days| {
        let y = m.ask(&[
            ("segment", segment),
            ("visits_last_90d", visits),
            ("within_days", days),
        ]);
        assert!((y[0].exp() + y[1].exp() - 1.0).abs() < 1e-4);
        y[0].exp()
    };
    // Exponential: 1-e^(-7/10) is 0.50, 1-e^(-7/60) 0.11, 1-e^(-1) 0.63.
    let (busy, quiet) = (chance("busy", "5", "7"), chance("quiet", "1", "7"));
    let later = chance("quiet", "1", "60");
    assert!(busy > 0.35 && busy < 0.65, "{busy}");
    assert!(
        quiet < 0.25 && later > 0.45 && later < 0.8,
        "{quiet}, {later}"
    );
    assert!(chance("busy", "5", "0") < 1e-4);
    assert_eq!(chance("busy", "5", "91"), chance("busy", "5", "5000"));
}

#[test]
fn says_who_an_action_changes() {
    // Students buy because of the coupon; retirees buy anyway; workers
    // rarely buy either way. Who got the coupon was picked at random.
    let mut r = dice(9, 10);
    let c = table(
        "customer,segment,visits,got_coupon,bought",
        (0..4000).map(|i| {
            let segment = ["student", "retiree", "worker"][r.int_n(3)];
            let coupon = r.int_n(2) == 0;
            let mut p = if segment == "retiree" { 0.6 } else { 0.1 };
            if coupon && segment == "student" {
                p += 0.45;
            }
            let visits = r.int_n(10);
            format!(
                "C{i},{segment},{visits},{},{}",
                yes(coupon),
                yes(r.float64() < p)
            )
        }),
        "bought",
    );
    let m = Taught::new("who-to-target", &c);
    assert_eq!(
        m.learned.labels[0],
        "extra chance of bought from got_coupon"
    );
    assert!(m.learned.accuracy >= 0.55, "{}", m.learned.accuracy);
    let student = m.ask(&[("segment", "student"), ("visits", "4")]);
    let retiree = m.ask(&[("segment", "retiree"), ("visits", "4")]);
    assert!((student[0] - 0.45).abs() <= 0.12, "{student:?}");
    assert!(
        retiree[0].abs() <= 0.12 && retiree[2] >= 0.45,
        "{retiree:?}"
    );
}

#[test]
fn says_how_much_an_action_adds() {
    // Spend, with a test and control group column: the email adds 20 for
    // big accounts only.
    let mut r = dice(11, 12);
    let c = table(
        "size,group,spend",
        (0..3000).map(|_| {
            let (size, group) = (r.float64() * 100.0, ["test", "control"][r.int_n(2)]);
            let mut spend = 50.0 + r.norm_float64() * 5.0;
            if group == "test" && size > 50.0 {
                spend += 20.0;
            }
            format!("{size:.1},{group},{spend:.2}")
        }),
        "spend",
    );
    let m = Taught::new("who-to-target", &c);
    assert_eq!(m.learned.labels[0], "extra spend from group");
    let (big, small) = (m.ask(&[("size", "80")]), m.ask(&[("size", "20")]));
    assert!(
        (big[0] - 20.0).abs() <= 5.0 && small[0].abs() <= 5.0,
        "{big:?} {small:?}"
    );
}

#[test]
fn picks_a_step_of_a_scale() {
    // Reviews rate higher the faster the delivery and the lower the price.
    let mut r = dice(13, 14);
    let steps = ["Very poor", "Poor", "Fair", "Good", "Excellent"];
    let c = table(
        "delivery_days,price,rating",
        (0..2500).map(|_| {
            let (days, price) = (r.int_n(10), r.float64() * 100.0);
            let score = 4.0 - 0.3 * days as f64 - 0.015 * price + r.norm_float64() * 0.4;
            let step = steps[score.clamp(0.0, 4.0).round() as usize];
            format!("{days},{price:.2},{step}")
        }),
        "rating",
    );
    let m = Taught::new("rating-scale", &c);
    assert_eq!(m.learned.labels, steps);
    let l = &m.learned;
    assert!(
        l.accuracy >= 0.5 && l.mae <= 0.6,
        "{}, {}",
        l.accuracy,
        l.mae
    );
    let (fast, slow) = (
        [("delivery_days", "0"), ("price", "5")],
        [("delivery_days", "9"), ("price", "95")],
    );
    assert_eq!(m.best(&fast), "Excellent");
    assert!(["Very poor", "Poor"].contains(&m.best(&slow)));
    // The chances add up to 1, the near steps likelier than the far.
    let fast = m.ask(&fast);
    let sum: f32 = fast.iter().map(|v| v.exp()).sum();
    assert!((sum - 1.0).abs() <= 0.01 && fast[3] >= fast[0], "{fast:?}");
}

#[test]
fn learns_from_a_few_answers() {
    // Tickets are billing when the amount is high, delivery when there is
    // a tracking number, otherwise account. 1 in 25 was sorted by hand.
    let mut r = dice(7, 8);
    let c = table(
        "ticket,amount,has_tracking,channel,topic",
        (0..3000).map(|i| {
            let (amount, track) = (r.float64() * 200.0, r.int_n(2) == 0);
            let mut topic = match (amount >= 120.0, track) {
                (true, _) => "billing",
                (_, true) => "delivery",
                _ => "account",
            };
            if r.float64() < 0.05 {
                topic = ["account", "billing", "delivery"][r.int_n(3)];
            }
            if i % 25 != 0 {
                topic = "";
            }
            let channel = ["email", "chat"][r.int_n(2)];
            format!("T{i},{amount:.2},{track},{channel},{topic}")
        }),
        "topic",
    );
    let m = Taught::new("few-answers", &c);
    assert_eq!(m.learned.labels, ["account", "billing", "delivery"]);
    assert!(m.learned.accuracy >= 0.75, "{}", m.learned.accuracy);
    let ask = |amount, track, channel| {
        m.best(&[
            ("amount", amount),
            ("has_tracking", track),
            ("channel", channel),
        ])
    };
    assert_eq!(ask("180", "no", "email"), "billing");
    assert_eq!(ask("30", "yes", "chat"), "delivery");
    assert_eq!(ask("40", "no", "chat"), "account");
}

#[test]
fn picks_the_best_action() {
    // Offers shown at random: the young buy after a discount, the older
    // after free delivery, and hardly anyone after the newsletter.
    let mut r = dice(7, 8);
    let offers = ["discount", "free-delivery", "newsletter"];
    let c = table(
        "age,city,offer,bought",
        (0..1500).map(|_| {
            let age = 18 + r.int_n(60);
            let offer = offers[r.int_n(3)];
            let p = match (offer, age < 40) {
                ("discount", true) => 0.6,
                ("free-delivery", false) => 0.5,
                ("newsletter", _) => 0.05,
                _ => 0.15,
            };
            let bought = yes(r.float64() < p);
            format!("{age},{},{offer},{bought}", ["Oslo", "Lima"][r.int_n(2)])
        }),
        "offer",
    );
    let m = Taught::new("best-action", &c);
    assert_eq!((m.learned.labels.len(), m.learned.columns.len()), (3, 2));
    assert_eq!(m.best(&[("age", "25"), ("city", "Oslo")]), "discount");
    assert_eq!(m.best(&[("age", "60"), ("city", "Oslo")]), "free-delivery");
    assert!(
        m.learned.mae > 0.0 && m.learned.mae < 0.5,
        "{}",
        m.learned.mae
    );
}

#[test]
fn learns_several_numbers_at_once() {
    // A parcel's cost, weight and days on the road, from its size, the
    // distance and the service; some rows lack the days.
    let mut r = dice(17, 18);
    let mut c = table(
        "size_l,distance_km,service,cost,weight_kg,days",
        (0..1500).map(|i| {
            let (size, dist) = (1.0 + r.float64() * 60.0, 10.0 + r.float64() * 900.0);
            let express = r.int_n(3) == 0;
            let weight = 0.2 * size + r.norm_float64() * 0.5;
            let mut cost = 3.0 + 0.05 * size + 0.01 * dist;
            let mut days = 1.0 + dist / 200.0;
            if express {
                (cost, days) = (cost * 1.8, (days / 2.0).max(1.0));
            }
            cost += r.norm_float64() * 0.3;
            let mut day = format!("{:.0}", (days + r.norm_float64() * 0.3).round());
            if i % 10 == 0 {
                day.clear();
            }
            let service = if express { "express" } else { "standard" };
            let weight = weight.max(0.1);
            format!("{size:.1},{dist:.0},{service},{cost:.2},{weight:.2},{day}")
        }),
        "cost",
    );
    c.also = vec!["weight_kg".into(), "days".into()];
    let m = Taught::new("several-numbers", &c);
    assert_eq!(m.learned.labels, ["cost", "weight_kg", "days"]);
    assert_eq!(m.learned.columns.len(), 3);
    let l = &m.learned;
    assert!(
        l.accuracy >= 0.6 && l.mae <= 1.0,
        "{}, {}",
        l.accuracy,
        l.mae
    );
    let ask = |size, dist, service| {
        m.ask(&[
            ("size_l", size),
            ("distance_km", dist),
            ("service", service),
        ])
    };
    let (near, far) = (ask("10", "100", "standard"), ask("50", "800", "express"));
    // cost 3+0.5+1 = 4.5 and 1.8*(3+2.5+8) = 24.3; weight 2 and 10; days
    // 1.5 and 2.5.
    assert!((near[0] - 4.5).abs() <= 1.0 && (far[0] - 24.3).abs() <= 3.0);
    assert!((near[1] - 2.0).abs() <= 1.0 && (far[1] - 10.0).abs() <= 1.5);
    assert!(
        near[2] <= 2.5 && (1.8..=3.5).contains(&far[2]),
        "{near:?}, {far:?}"
    );
}

#[test]
fn puts_a_list_in_order() {
    // Hotels shown for a search: guests click well-rated, near ones; some
    // searches are busier and get more clicks on every hotel.
    let mut r = dice(19, 20);
    let mut lines = Vec::new();
    for s in 0..400 {
        let busy = r.float64() * 3.0;
        for _ in 0..10 {
            let (rating, dist) = (1.0 + r.float64() * 4.0, r.float64() * 20.0);
            let price = 40.0 + r.float64() * 200.0;
            let good = 0.9 * rating - 0.15 * dist - 0.004 * price + r.norm_float64() * 0.5;
            let clicks = (busy + good).round().max(0.0);
            let sponsored = ["yes", "no"][r.int_n(2)];
            lines.push(format!(
                "s{s},{rating:.1},{dist:.1},{price:.0},{sponsored},{clicks:.0}"
            ));
        }
    }
    let header = "search_id,rating,distance_km,price,sponsored,clicks";
    let m = Taught::new("put-in-order", &table(header, lines, "clicks"));
    assert_eq!(m.learned.columns.len(), 4);
    assert_eq!(m.learned.labels, ["order score"]);
    assert!(m.learned.accuracy >= 0.8, "NDCG {}", m.learned.accuracy);
    let ask = |rating, dist| {
        m.ask(&[
            ("rating", rating),
            ("distance_km", dist),
            ("price", "120"),
            ("sponsored", "no"),
        ])[0]
    };
    assert!(ask("4.8", "1") > ask("2", "18"));
}

/// A table whose rows nothing describes still teaches how often each
/// action, or discount, turns out well.
#[test]
fn learns_when_nothing_describes_the_rows() {
    let c = table(
        "action,reward",
        (0..200).map(|i| format!("{},{}", ["a", "b", "c"][i % 3], i % 3 * 2 + i % 2)),
        "action",
    );
    let m = Taught::new("best-action", &c);
    let y = m.ask(&[]);
    assert_eq!(m.model.width(), 0);
    for (y, want) in y.iter().zip([0.5, 2.5, 4.5]) {
        assert!((y - want).abs() < 0.15, "{y}, not {want}");
    }
    let c = table(
        "discount_pct,won",
        (0..400).map(|i| format!("{},{}", i % 5 * 5, yes(i % 5 + i % 7 >= 6))),
        "won",
    );
    let y = Taught::new("discount-response", &c).ask(&[]);
    assert_eq!((y.len(), y[0]), (7, 20.0));
    assert!(y[2..].is_sorted() && y[2] < 0.3 && y[6] > 0.6, "{y:?}");
    let c = table(
        "days_watched,happened",
        (0..400).map(|i| format!("{},{}", 1 + i % 50, yes(i % 2 == 1))),
        "happened",
    );
    let y = Taught::new("time-to-event", &c).ask(&[("within_days", "20")]);
    assert!((y[0].exp() - 0.22).abs() < 0.1, "{y:?}");
}

/// Refusing says why, in the Go server's words.
#[test]
fn refuses_what_it_cant_learn_from() {
    let refuses = |name: &str, c: &Cells, why: &str| match teach(name, c) {
        Err(Error::Table(m)) => assert_eq!(m, why, "{name}"),
        other => panic!("{name}: {:?}, not {why:?}", other.map(|l| l.labels)),
    };
    let rows = |header: &str, target: &str, line: &dyn Fn(usize) -> String| {
        table(header, (0..200).map(line), target)
    };
    let color = |i: usize| ["red", "green", "blue"][i % 3];

    let c = rows("x,colour", "colour", &|i| format!("{i},{}", color(i)));
    for (name, why) in [
        ("look-alike", "the \"colour\" column needs yes or no: yes for your best customers, no for the others"),
        ("discount-response", "the \"colour\" column needs yes or no: yes when the deal closed"),
        ("number-range", "only 0 rows have a number in \"colour\"; at least 100 are needed for a range"),
        ("find-duplicates", "no column gives each account its own id; add one like customer_id, so an account isn't matched with itself"),
        ("time-to-event", "the \"colour\" column needs yes or no: yes when it happened, no when it hasn't yet"),
        ("who-to-target", "the \"colour\" column says how each row turned out; it needs yes and no, like bought, or a number, like spend"),
        ("several-numbers", "pick at least one more number column to answer beside \"colour\"; for one number, pick A number"),
        ("rating-scale", "the answers of \"colour\" don't come in an order it knows; use numbers, like 1 to 5, or words like low, medium and high"),
        ("best-action", "no column says how each action turned out; name one reward, revenue, converted or outcome, holding numbers or yes and no"),
        ("put-in-order", "the \"colour\" column says how good each row turned out; it needs a number, like clicks or a grade, or yes and no, like bought"),
    ] {
        refuses(name, &c, why);
    }
    let gone = Cells {
        target: "size".into(),
        also: vec!["x".into()],
        ..c
    };
    for (name, _) in KINDS {
        if name != "find-duplicates" {
            refuses(name, &gone, "there is no column called \"size\"");
        }
    }

    let c = rows("x,best", "best", &|i| format!("{i},{}", yes(i < 9)));
    refuses(
        "look-alike",
        &c,
        "only 9 rows say yes; at least 10 best customers are needed",
    );
    let c = rows("best", "best", &|i| yes(i % 2 == 0).to_owned());
    refuses(
        "look-alike",
        &c,
        "no column describes the rows; add some, like industry, size or region",
    );
    refuses("rating-scale", &c, "the answers of \"best\" don't come in an order it knows; use numbers, like 1 to 5, or words like low, medium and high");

    let c = rows("x,lines", "lines", &|_| "1,snacks".into());
    refuses("multi-label", &c, "the \"lines\" column needs at least 2 answers that each show up in 10 rows or more, and not in every row; list a row's answers like snacks; drinks");

    let c = rows("x,won", "won", &|i| format!("{i},{}", yes(i % 2 == 0)));
    refuses(
        "discount-response",
        &c,
        "no column says the discount given; name one like discount_pct, in % or as an amount",
    );
    refuses("time-to-event", &c, "no column says how long each row was watched; name one like days_watched, in days: until it happened, or until now if it hasn't");
    refuses("who-to-target", &c, "no column says who got the action; add a yes or no column named like got_offer, contacted or treated, or a group column of test and control");
    refuses("put-in-order", &c, "no column says which list each row was in; add one named like search_id, session or shortlist, the same for every row shown together");
    let c = rows("discount,days,won", "won", &|i| {
        let d = if i < 40 { "5" } else { "" };
        format!("{d},{},{}", 1 + i, yes(i < 12))
    });
    refuses(
        "discount-response",
        &c,
        "only 40 deals have both a discount and an outcome; at least 50 are needed",
    );
    refuses(
        "time-to-event",
        &c,
        "only 12 rows say it happened; at least 20 are needed",
    );

    let c = rows("s,group,bought", "bought", &|i| {
        format!("s{},{},{}", i % 3, ["red", "blue"][i % 2], yes(i % 3 == 0))
    });
    refuses("who-to-target", &c, "the \"group\" column holds blue and red; say which is no action by naming it control, or use yes and no");
    let c = rows("s,got_coupon,bought", "bought", &|i| {
        format!("s{},{},{}", i % 3, yes(i % 50 == 0), yes(i % 3 == 0))
    });
    refuses(
        "who-to-target",
        &c,
        "4 rows got the action and 196 didn't; each group needs at least 30 rows to compare",
    );
    let c = rows("s,got_coupon,bought", "bought", &|i| {
        format!("{},{},{}", i % 7, yes(i % 2 == 0), yes(i % 2 == 0))
    });
    refuses(
        "who-to-target",
        &c,
        "every row with the action turned out the same, so there is nothing to compare",
    );

    let mut c = rows("x,colour,price,rent", "price", &|i| {
        format!(
            "{i},{},{},{}",
            color(i),
            100 + i,
            if i < 9 { "1" } else { "" }
        )
    });
    for (also, why) in [
        (
            vec!["colour"],
            "the \"colour\" column needs numbers, like 12 or 3.5, to be answered",
        ),
        (vec!["size"], "there is no column called \"size\""),
        (vec!["rent", "rent"], "\"rent\" is picked twice"),
        (
            vec!["x"; 9],
            "at most 8 columns can be answered beside \"price\"",
        ),
        (
            vec!["rent"],
            "only 9 rows have a value in \"rent\"; each answered column needs at least 20",
        ),
    ] {
        c.also = also.into_iter().map(str::to_owned).collect();
        refuses("several-numbers", &c, why);
    }

    let c = rows("x,stars", "stars", &|i| format!("{i},{}", i % 2));
    refuses(
        "rating-scale",
        &c,
        "the \"stars\" column has 2 answers; a scale needs at least 3, and for 2 pick Yes or no",
    );
    let c = rows("x,stars", "stars", &|i| format!("{i},{}", i % 21));
    refuses("rating-scale", &c, "the \"stars\" column has 21 different answers; a scale has at most 20 steps, so pick A number instead");

    let c = rows("x,topic", "topic", &|i| {
        format!("{i},{}", if i % 10 == 0 { "billing" } else { "" })
    });
    refuses("few-answers", &c, "the \"topic\" column needs at least 2 answers that each show up in 5 rows or more; leave the cell empty in rows that have no answer yet");

    let c = rows("reward,offer", "offer", &|i| format!("{i},a"));
    refuses(
        "best-action",
        &c,
        "the \"offer\" column names only one action, so there is nothing to choose between",
    );
    let c = rows("reward,offer", "offer", &|i| format!("{i},a{}", i % 101));
    refuses(
        "best-action",
        &c,
        "the \"offer\" column names 101 actions; at most 100 can be compared",
    );
    let c = rows("reward,offer", "offer", &|i| {
        format!("{},a{}", if i < 5 { "1" } else { "" }, i % 2)
    });
    refuses(
        "best-action",
        &c,
        "only 5 rows have both an action and how it turned out; at least 20 are needed",
    );

    let c = rows("session,rating,bought", "bought", &|i| {
        format!("s{},{},no", i / 4, i % 5)
    });
    refuses("put-in-order", &c, "0 lists in \"session\" have rows that turned out differently; at least 20 are needed to learn an order");
}

/// Says stop after being asked a few times.
struct Stops(AtomicUsize);

impl Watch for Stops {
    fn stopped(&self) -> bool {
        self.0.fetch_add(1, Ordering::Relaxed) >= 2
    }
}

#[test]
fn stops_when_told() {
    let mut c = table(
        "search_id,got_offer,discount,days,x,bought",
        (0..400).map(|i| {
            let (offer, d) = (yes(i % 2 == 0), i % 4 * 5);
            let bought = yes(i % 3 == 0 || i % 7 == 0);
            format!("{},{offer},{d},{},{},{bought}", i / 5, 1 + i % 30, i % 11)
        }),
        "bought",
    );
    for name in [
        "look-alike",
        "discount-response",
        "who-to-target",
        "put-in-order",
    ] {
        let How::Cells(ByCells { learn, .. }) = learner(name).unwrap().how else {
            panic!("{name} reads numbers")
        };
        let said = learn(&c, &Stops(AtomicUsize::new(0)));
        assert_eq!(said.err(), Some(Error::Stopped), "{name}");
    }
    c.target = "x".into();
    c.also = vec!["days".into()];
    for name in [
        "number-range",
        "several-numbers",
        "rating-scale",
        "few-answers",
    ] {
        let How::Cells(ByCells { learn, .. }) = learner(name).unwrap().how else {
            panic!("{name} reads numbers")
        };
        let said = learn(&c, &Stops(AtomicUsize::new(0)));
        assert_eq!(said.err(), Some(Error::Stopped), "{name}");
    }
}

/// A file whose shape doesn't fit its weights is refused, not run.
#[test]
fn a_damaged_model_is_refused() {
    for (name, _) in KINDS {
        let Some(f) = common::one(name) else { continue };
        let build = learner(name).unwrap().build;
        let t = Tensors::read(&f.model).unwrap();
        let shape = t.shape().unwrap().to_owned();
        assert!(build(&shape, &t).is_ok(), "{name}");
        for bad in ["", "{}", "null", "[1]"] {
            assert!(build(bad, &t).is_err(), "{name} opened {bad:?}");
        }
        // Every number of the shape made another.
        for by in ["0", "1", "18446744073709551615", "99999999"] {
            for (at, _) in shape.match_indices(':') {
                let rest = &shape[at + 1..];
                let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
                if digits == 0 || &rest[..digits] == by {
                    continue;
                }
                let bad = format!("{}{by}{}", &shape[..=at], &rest[digits..]);
                if let Ok(m) = build(&bad, &t) {
                    // What still opens answers without a panic.
                    let _ = m.ask(&vec![1.0; m.width().min(4096)]);
                }
            }
        }
        for gone in t.tensors.keys() {
            let mut t = t.clone();
            t.tensors.remove(gone);
            assert!(build(&shape, &t).is_err(), "{name} opened without {gone}");
        }
    }
}
