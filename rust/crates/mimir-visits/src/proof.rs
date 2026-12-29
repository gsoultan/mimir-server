// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! How a forecast did on the latest weeks it never learned from:
//! internal/forecast's proof.go.

use std::collections::HashMap;

use serde_json::{json, Value};

use crate::daysoff::date;
use crate::forecast::{Features, History, NEVER};
use crate::gosort::{compare_f64, sort_func};
use crate::table::cents;
use crate::teach::{float_json, fnv32a, COL_SNAPSHOT, MIN_HISTORY_DAYS};

/// The days after each snapshot whose orders count: a week of visits.
pub const PROOF_WINDOW: i64 = 7;
/// How many weekly snapshots are checked.
const PROOF_WEEKS: i64 = 6;
/// The most rows checked, so a check stays quick on big customer lists.
const MAX_PROOF_ROWS: usize = 4000;

/// Go's `BackRow`: one customer on one past day, what was known then, and
/// what they ordered in the week after.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BackRow {
    pub id: String,
    pub day: i64,
    pub features: Features,
    pub ordered: bool,
    pub amount: f64,
}

/// Go's `GainPoint`: how much visiting the top share of customers
/// reaches, by the forecast's ranking and by how overdue they are.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct GainPoint {
    pub share: f64,
    pub orders: f64,
    pub sales: f64,
    pub overdue: f64,
    pub overdue_sales: f64,
}

/// Go's `Bin`: the customers given a chance from `from` up to `to`, the
/// average chance given, and the share who really ordered.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Bin {
    pub from: f64,
    pub to: f64,
    pub customers: i64,
    pub given: f64,
    pub ordered: f64,
}

/// Go's `Size`: the orders of one size, the median real amount, and how
/// far the guess was off on average.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Size {
    pub name: String,
    pub orders: i64,
    pub real: f64,
    pub off: f64,
}

/// Go's `Check`: how a forecast did on rows it never learned from.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Check {
    pub from: String,
    pub to: String,
    pub rows: i64,
    pub ordered: i64,
    pub sales: f64,
    pub gain: Vec<GainPoint>,
    pub calibration: Vec<Bin>,
    pub sizes: Vec<Size>,
    /// A sample of guessed and real amounts.
    pub points: Vec<(f64, f64)>,
    pub rate: f64,
    /// The chance that a customer who ordered was ranked above one who
    /// didn't; 0.5 is guessing.
    pub auc: f64,
}

/// A list as Go writes one: null when it is nil.
fn list<T>(v: &[T], f: impl Fn(&T) -> Value) -> Value {
    if v.is_empty() {
        return Value::Null;
    }
    v.iter().map(f).collect()
}

impl Check {
    /// The check as Go keeps it with a forecast.
    pub fn to_json(&self) -> Value {
        let n = float_json;
        json!({
            "From": self.from, "To": self.to, "Rows": self.rows,
            "Ordered": self.ordered, "Sales": n(self.sales),
            "Gain": list(&self.gain, |g| json!({
                "Share": n(g.share), "Orders": n(g.orders), "Sales": n(g.sales),
                "Overdue": n(g.overdue), "OverdueSales": n(g.overdue_sales),
            })),
            "Calibration": list(&self.calibration, |b| json!({
                "From": n(b.from), "To": n(b.to), "Customers": b.customers,
                "Given": n(b.given), "Ordered": n(b.ordered),
            })),
            "Sizes": list(&self.sizes, |s| json!({
                "Name": s.name, "Orders": s.orders, "Real": n(s.real), "Off": n(s.off),
            })),
            "Points": list(&self.points, |p| json!([n(p.0), n(p.1)])),
            "Rate": n(self.rate), "AUC": n(self.auc),
        })
    }

    /// The check a forecast keeps, as Go's encoding/json reads it.
    pub fn from_json(v: &Value) -> Check {
        let f = |v: &Value, k: &str| v[k].as_f64().unwrap_or(0.0);
        let i = |v: &Value, k: &str| v[k].as_i64().unwrap_or(0);
        let s = |v: &Value, k: &str| v[k].as_str().unwrap_or("").to_owned();
        let each = |k: &str| v[k].as_array().map_or(&[][..], Vec::as_slice);
        Check {
            from: s(v, "From"),
            to: s(v, "To"),
            rows: i(v, "Rows"),
            ordered: i(v, "Ordered"),
            sales: f(v, "Sales"),
            gain: each("Gain")
                .iter()
                .map(|g| GainPoint {
                    share: f(g, "Share"),
                    orders: f(g, "Orders"),
                    sales: f(g, "Sales"),
                    overdue: f(g, "Overdue"),
                    overdue_sales: f(g, "OverdueSales"),
                })
                .collect(),
            calibration: each("Calibration")
                .iter()
                .map(|b| Bin {
                    from: f(b, "From"),
                    to: f(b, "To"),
                    customers: i(b, "Customers"),
                    given: f(b, "Given"),
                    ordered: f(b, "Ordered"),
                })
                .collect(),
            sizes: each("Sizes")
                .iter()
                .map(|z| Size {
                    name: s(z, "Name"),
                    orders: i(z, "Orders"),
                    real: f(z, "Real"),
                    off: f(z, "Off"),
                })
                .collect(),
            points: each("Points")
                .iter()
                .map(|p| (p[0].as_f64().unwrap_or(0.0), p[1].as_f64().unwrap_or(0.0)))
                .collect(),
            rate: f(v, "Rate"),
            auc: f(v, "AUC"),
        }
    }
}

/// Go's `pick`: a steady number in [0, 1) for `id`.
fn pick(id: &str) -> f64 {
    f64::from(fnv32a(id)) / 4_294_967_296.0
}

impl History {
    /// Go's `Backtest`: the rows to check a forecast on, weekly snapshots
    /// from the latest days whose orders are in, every customer seen
    /// before each day. Teaching kept those weeks aside. Big lists are
    /// thinned by customer, the same customers every week.
    pub fn backtest(&self, today: i64, delay: i64) -> Result<Vec<BackRow>, String> {
        let end = (self.last + 1).min(today) - delay;
        let ids = self.ids();
        let n = ids.len() * PROOF_WEEKS as usize;
        let keep = if n > MAX_PROOF_ROWS {
            MAX_PROOF_ROWS as f64 / n as f64
        } else {
            1.0
        };
        let mut rows = Vec::new();
        for w in 0..PROOF_WEEKS {
            let day = end - PROOF_WINDOW - 7 * w;
            if day < self.first + MIN_HISTORY_DAYS {
                break;
            }
            for id in &ids {
                if keep < 1.0 && pick(id) >= keep {
                    continue;
                }
                let Some(c) = self.customers.get(*id).filter(|c| c.start() < day) else {
                    continue;
                };
                let (orders, amount) = c.window(day, PROOF_WINDOW);
                let seen = c.at_with(day, self.look);
                rows.push(BackRow {
                    id: (*id).to_owned(),
                    day,
                    features: self.describe(c, day, PROOF_WINDOW, seen),
                    ordered: orders > 0,
                    amount,
                });
            }
        }
        if rows.len() < 50 {
            return Err("too few recent weeks to check it on".into());
        }
        Ok(rows)
    }
}

/// Go's `order`: the places of `scores`, highest score first; ties keep
/// their order.
fn order(scores: &[f64]) -> Vec<usize> {
    let mut idx: Vec<usize> = (0..scores.len()).collect();
    let of = |i: usize| scores.get(i).copied().unwrap_or(0.0);
    idx.sort_by(|&a, &b| compare_f64(of(b), of(a)));
    idx
}

fn share(part: f64, whole: f64) -> f64 {
    if whole <= 0.0 {
        return 0.0;
    }
    part / whole
}

/// The orders and sales the first `k` of `idx` reach.
fn reach(rows: &[BackRow], idx: &[usize], k: usize) -> (f64, f64) {
    let (mut orders, mut sales) = (0.0, 0.0);
    for r in idx.iter().take(k).filter_map(|&i| rows.get(i)) {
        if r.ordered {
            orders += 1.0;
            sales += r.amount;
        }
    }
    (orders, sales)
}

/// Go's `Prove`: checks the chance (0 to 1) and the amount a forecast
/// gave for each row. A row without either counts as given 0.
pub fn prove(rows: &[BackRow], chance: &[f64], amount: &[f64]) -> Check {
    let mut out = Check {
        rows: rows.len() as i64,
        ..Check::default()
    };
    let (Some(first), Some(last)) = (
        rows.iter().map(|r| r.day).min(),
        rows.iter().map(|r| r.day).max(),
    ) else {
        return out;
    };
    let n = rows.len() as f64;
    let mut chance = chance.to_vec();
    chance.resize(rows.len(), 0.0);
    let mut amount = amount.to_vec();
    amount.resize(rows.len(), 0.0);
    for r in rows.iter().filter(|r| r.ordered) {
        out.ordered += 1;
        out.sales += r.amount;
    }
    (out.from, out.to) = (date(first), date(last));
    out.rate = out.ordered as f64 / n;
    out.auc = auc(rows, &chance);
    out.gain = gain(rows, &chance, &amount, out.ordered as f64, out.sales);
    out.calibration = calibration(rows, &chance);
    (out.sizes, out.points) = sizes(rows, &amount);
    out
}

/// For each tenth of the rows, what visiting the top that many reaches:
/// by expected sales, as plans rank, and by how overdue a customer is.
fn gain(
    rows: &[BackRow],
    chance: &[f64],
    amount: &[f64],
    ordered: f64,
    sales: f64,
) -> Vec<GainPoint> {
    let expected: Vec<f64> = chance
        .iter()
        .zip(amount)
        .map(|(c, a)| c * a.max(0.0))
        .collect();
    let overdue: Vec<f64> = rows
        .iter()
        .map(|r| {
            if r.features.due > 0.0 && r.features.gap < NEVER {
                r.features.due
            } else {
                0.0
            }
        })
        .collect();
    let (by_forecast, by_overdue) = (order(&expected), order(&overdue));
    (1..=10)
        .map(|t| {
            let k = (rows.len() as f64 * f64::from(t) / 10.0).round() as usize;
            let (o, s) = reach(rows, &by_forecast, k);
            let (oo, os) = reach(rows, &by_overdue, k);
            GainPoint {
                share: f64::from(t) / 10.0,
                orders: share(o, ordered),
                sales: share(s, sales),
                overdue: share(oo, ordered),
                overdue_sales: share(os, sales),
            }
        })
        .collect()
}

/// The rows by the tenth their chance is in.
fn calibration(rows: &[BackRow], chance: &[f64]) -> Vec<Bin> {
    let mut out = Vec::new();
    for b in 0..10 {
        let mut bin = Bin {
            from: f64::from(b) / 10.0,
            to: f64::from(b + 1) / 10.0,
            ..Bin::default()
        };
        for (r, &c) in rows.iter().zip(chance) {
            if (c.clamp(0.0, 0.999_999) * 10.0) as i32 != b {
                continue;
            }
            bin.customers += 1;
            bin.given += c;
            bin.ordered += f64::from(u8::from(r.ordered));
        }
        if bin.customers > 0 {
            bin.given /= bin.customers as f64;
            bin.ordered /= bin.customers as f64;
            out.push(bin);
        }
    }
    out
}

/// The guessed amounts against the real ones, by size, and a sample of
/// both.
fn sizes(rows: &[BackRow], amount: &[f64]) -> (Vec<Size>, Vec<(f64, f64)>) {
    let mut real: Vec<(f64, f64)> = rows
        .iter()
        .zip(amount)
        .filter(|(r, _)| r.ordered && r.amount > 0.0)
        .map(|(r, &guess)| (guess, r.amount))
        .collect();
    sort_func(&mut real, |a, b| compare_f64(a.1, b.1));
    let n = real.len();
    let mut out = Vec::new();
    for (s, name) in ["small", "medium", "large"].into_iter().enumerate() {
        let part = real.get(n * s / 3..n * (s + 1) / 3).unwrap_or_default();
        let Some(mid) = part.get(part.len() / 2) else {
            continue;
        };
        let off: f64 = part.iter().map(|(guess, real)| (guess - real).abs()).sum();
        out.push(Size {
            name: name.to_owned(),
            orders: part.len() as i64,
            real: mid.1,
            off: off / part.len() as f64,
        });
    }
    let step = (n / 300).max(1);
    let points = real
        .iter()
        .step_by(step)
        .map(|(guess, real)| (guess.round(), real.round()))
        .collect();
    (out, points)
}

/// Go's `AUC`: the chance a row that ordered is scored above one that
/// didn't (ties count half); 0.5 when either kind is missing.
pub fn auc(rows: &[BackRow], score: &[f64]) -> f64 {
    let mut scored: Vec<(f64, bool)> = score
        .iter()
        .copied()
        .zip(rows.iter().map(|r| r.ordered))
        .collect();
    scored.sort_by(|a, b| compare_f64(a.0, b.0));
    let (mut pos, mut neg, mut rank_sum) = (0.0, 0.0, 0.0);
    let mut r = 0;
    while let Some(&(at, _)) = scored.get(r) {
        let tie = scored.iter().skip(r).take_while(|s| s.0 == at).count();
        // A score that isn't a number ties with nothing.
        let e = r + tie.max(1);
        let mid = (r + e + 1) as f64 / 2.0;
        for (_, ordered) in scored.iter().take(e).skip(r) {
            if *ordered {
                pos += 1.0;
                rank_sum += mid;
            } else {
                neg += 1.0;
            }
        }
        r = e;
    }
    if pos == 0.0 || neg == 0.0 {
        return 0.5;
    }
    (rank_sum - pos * (pos + 1.0) / 2.0) / (pos * neg)
}

/// Go's `ShuffledSet`: what each row tells a model, with the values of
/// columns `ks` moved between rows together in a steady order, to see how
/// much a forecast leans on them.
pub fn shuffled(rows: &[BackRow], ks: &[usize]) -> Vec<HashMap<String, String>> {
    let n = rows.len();
    let from = |i: usize| {
        if gcd(7919, n) == 1 {
            (i * 7919 + 13) % n
        } else {
            (i + n / 2 + 1) % n
        }
    };
    rows.iter()
        .enumerate()
        .map(|(i, r)| {
            let mut m = asked(r);
            let cols = r.features.columns();
            let other = rows
                .get(from(i))
                .map(|o| o.features.values())
                .unwrap_or_default();
            for &k in ks {
                if let (Some(c), Some(&v)) = (cols.get(k), other.get(k)) {
                    m.insert(c.clone(), cents(v));
                }
            }
            m
        })
        .collect()
}

/// What a row tells a model: its numbers and its day.
pub fn asked(r: &BackRow) -> HashMap<String, String> {
    let mut m = r.features.map();
    m.insert(COL_SNAPSHOT.to_owned(), date(r.day));
    m
}

fn gcd(a: usize, b: usize) -> usize {
    if b == 0 {
        a
    } else {
        gcd(b, a % b)
    }
}
