// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The made-up examples people try visit plans and forecasts with:
//! internal/visit's `Example`,
//! internal/forecast's `Example` and `ExampleDaysOff`, and
//! internal/history's `Example`, drawn from Go's math/rand/v2 with the
//! same seeds so the same day gives the same rows.

use mimir_data::gorand::{Pcg, Rand};
use mimir_data::gotime;
use mimir_data::schema::{self, Column};

pub use crate::daysoff::date;
use crate::table::Csv;

/// Go's `forecast.Day(time.Now())`: the days from 1970-01-01 to today's
/// date where the server runs (Go's local zone: `TZ`, else /etc/localtime).
pub fn today() -> i64 {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(0));
    let t = gotime::local(now);
    gotime::days_from_civil(t.year, t.month, t.day)
}

/// Go's `strconv.FormatFloat(v, 'f', prec, 64)`.
fn f(v: f64, prec: usize) -> String {
    format!("{v:.prec$}")
}

/// Go's `fnv.New64a` sum of s.
fn fnv64a(s: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in s.bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

/// A made-up salesperson: Go's `visit.ExampleSalesperson`.
#[derive(Clone, Debug, PartialEq)]
pub struct Salesperson {
    pub id: &'static str,
    pub name: &'static str,
    pub area: &'static str,
    pub lat: f64,
    pub lon: f64,
    pub start: i64,
    pub end: i64,
    pub max_visits: i64,
    pub target: f64,
}

/// Go's `exampleTeam`.
pub const TEAM: [Salesperson; 4] = [
    Salesperson {
        id: "S-01",
        name: "Andi",
        area: "North",
        lat: -6.1380,
        lon: 106.8650,
        start: 8 * 60,
        end: 17 * 60,
        max_visits: 8,
        target: 32_000_000.0,
    },
    Salesperson {
        id: "S-02",
        name: "Budi",
        area: "South",
        lat: -6.2615,
        lon: 106.8106,
        start: 8 * 60,
        end: 17 * 60,
        max_visits: 8,
        target: 40_000_000.0,
    },
    Salesperson {
        id: "S-03",
        name: "Citra",
        area: "West",
        lat: -6.1680,
        lon: 106.7590,
        start: 9 * 60,
        end: 18 * 60,
        max_visits: 7,
        target: 28_000_000.0,
    },
    Salesperson {
        id: "S-04",
        name: "Dewi",
        area: "East",
        lat: -6.2250,
        lon: 106.9000,
        start: 8 * 60,
        end: 16 * 60,
        max_visits: 6,
        target: 36_000_000.0,
    },
];

/// Go's `exampleColumns`: the columns every made-up customer has, before a
/// model's own.
const COLUMNS: [&str; 15] = [
    "customer_id",
    "name",
    "latitude",
    "longitude",
    "salesperson_id",
    "visit_minutes",
    "open_minute",
    "close_minute",
    "must_visit",
    "days_since_last_visit",
    "days_since_last_order",
    "avg_days_between_orders",
    "orders_last_90d",
    "order_value",
    "priority",
];

/// Go's `askedColumns`: model columns the plan fills in itself, so the
/// customers don't need them.
const ASKED: [&str; 2] = ["visit_window_days", "within_days"];

/// Go's `exampleCell`: a made-up value for a model's column.
fn cell(r: &mut Rand, c: &Column) -> String {
    match c.kind.as_str() {
        schema::CATEGORY if c.values.is_empty() => String::new(),
        schema::CATEGORY => {
            let at = r.int_n(c.values.len());
            c.values.get(at).cloned().unwrap_or_default()
        }
        schema::YES_NO => if r.int_n(3) == 0 { "yes" } else { "no" }.to_owned(),
        schema::NUMBER => {
            let v = c.fill * (0.4 + 1.2 * r.float64());
            if c.fill == c.fill.trunc() {
                f(v.round(), 0)
            } else {
                f(v, 2)
            }
        }
        _ => String::new(),
    }
}

/// Go's `visit.Example(seed, extra)`: customers and salespeople that fit
/// each other, as CSV. The customers get each of `extra`, a model's
/// columns, that they don't have yet.
pub fn visits(seed: &str, extra: &[Column]) -> (Vec<u8>, Vec<u8>) {
    let mut r = Rand::new(Pcg::new(fnv64a(seed), 11));
    let mut c = Csv::default();
    let mut header: Vec<&str> = COLUMNS.to_vec();
    let mut more = Vec::new();
    for x in extra {
        let name = x.name.as_str();
        if x.kind != schema::PHOTO && !header.contains(&name) && !ASKED.contains(&name) {
            header.push(name);
            more.push(x);
        }
    }
    c.write(&header);
    let mut n = 0;
    for sp in &TEAM {
        for _ in 0..45 {
            n += 1;
            let lat = sp.lat + 0.035 * r.norm_float64();
            let lon = sp.lon + 0.035 * r.norm_float64();
            let every = 7 + r.int_n(35);
            let since = r.int_n(every + 20);
            let since_visit = r.int_n(45);
            let orders = ((90.0 / every as f64).round() as i64).max(1);
            let base = 150.0 + r.float64() * 850.0;
            let value = ((base * (1.0 + 0.3 * r.norm_float64())).round() * 1000.0).max(50000.0);
            let priority = (since as f64 / every as f64).min(1.0);
            let priority =
                ((priority * (0.8 + 0.2 * r.float64())).max(0.02) * 100.0).round() / 100.0;
            let (mut open, mut closing) = ("", "");
            if r.int_n(5) == 0 {
                (open, closing) = ("09:00", "15:00");
                if r.int_n(2) == 0 {
                    (open, closing) = ("13:00", "17:00");
                }
            }
            let must = if r.int_n(25) == 0 { "yes" } else { "no" };
            let minutes = ["20", "30", "30", "45"]
                .get(r.int_n(4))
                .copied()
                .unwrap_or("30");
            let mut row = vec![
                format!("C-{n:04}"),
                format!("Shop {n:03}"),
                f(lat, 5),
                f(lon, 5),
                sp.id.to_owned(),
                minutes.to_owned(),
                open.to_owned(),
                closing.to_owned(),
                must.to_owned(),
                since_visit.to_string(),
                since.to_string(),
                every.to_string(),
                orders.to_string(),
                f(value, 0),
                f(priority, 2),
            ];
            row.extend(more.iter().map(|x| cell(&mut r, x)));
            c.write(&row);
        }
    }
    let mut s = Csv::default();
    s.write(&[
        "id",
        "name",
        "area",
        "start_latitude",
        "start_longitude",
        "day_start_minute",
        "day_end_minute",
        "max_visits",
        "monthly_target",
    ]);
    let clock = |m: i64| format!("{:02}:{:02}", m / 60, m % 60);
    for sp in &TEAM {
        s.write(&[
            sp.id.to_owned(),
            sp.name.to_owned(),
            sp.area.to_owned(),
            f(sp.lat, 4),
            f(sp.lon, 4),
            clock(sp.start),
            clock(sp.end),
            sp.max_visits.to_string(),
            f(sp.target, 0),
        ]);
    }
    (c.into_bytes(), s.into_bytes())
}

/// Go's `exampleKinds`.
const KINDS: [(&str, [&str; 6]); 4] = [
    (
        "minimarket",
        [
            "Instant noodles",
            "Bath soap",
            "Shampoo sachets",
            "Toothpaste",
            "Sugar 1 kg",
            "Biscuits",
        ],
    ),
    (
        "warung",
        [
            "Instant noodles",
            "Coffee sachets",
            "Soy sauce",
            "Chili sauce",
            "Sugar 1 kg",
            "Tea bags",
        ],
    ),
    (
        "wholesaler",
        [
            "Rice 5 kg",
            "Cooking oil 2 L",
            "Sugar 1 kg",
            "Flour 1 kg",
            "Detergent",
            "Instant noodles",
        ],
    ),
    (
        "cafe",
        [
            "Coffee sachets",
            "Tea bags",
            "Sweetened milk",
            "Biscuits",
            "Sugar 1 kg",
            "Flour 1 kg",
        ],
    ),
];

/// Go's `examplePromos`: name, product, customer kind, first and last day
/// from today.
const PROMOS: [(&str, &str, &str, i64, i64); 6] = [
    ("New Year Promo", "", "", -320, -300),
    ("Noodle Week", "Instant noodles", "", -240, -226),
    ("Mid-year Promo", "", "", -170, -150),
    ("Coffee Days", "Coffee sachets", "cafe", -90, -76),
    ("Payday Promo", "", "", -40, -26),
    ("Year-end Promo", "", "", 3, 16),
];

/// Go's `forecast.Example(today)`: a year of orders up to the day before
/// today, the visits behind them and the promos, as CSV.
pub fn orders(today: i64) -> (Vec<u8>, Vec<u8>, Vec<u8>) {
    let mut r = Rand::new(Pcg::new((today / 7) as u64, 23));
    let (mut o, mut v, mut p) = (Csv::default(), Csv::default(), Csv::default());
    o.write(&[
        "order_id",
        "customer_id",
        "salesperson_id",
        "order_date",
        "product",
        "amount",
        "customer_category",
        "promo",
    ]);
    v.write(&[
        "visit_id",
        "customer_id",
        "salesperson_id",
        "visit_date",
        "purpose",
        "outcome",
    ]);
    p.write(&[
        "promo",
        "start_date",
        "end_date",
        "product",
        "customer_category",
    ]);
    for (name, product, kind, from, to) in PROMOS {
        p.write(&[
            name.to_owned(),
            date(today + from),
            date(today + to),
            product.to_owned(),
            kind.to_owned(),
        ]);
    }
    let promo_on = |day: i64, kind: &str| {
        PROMOS
            .iter()
            .find(|(_, _, k, from, to)| {
                day >= today + from && day <= today + to && (k.is_empty() || *k == kind)
            })
            .map_or("", |p| p.0)
    };
    let first = today - 365;
    let (mut no, mut nv) = (0, 0);
    for n in 1..=180 {
        let id = format!("C-{n:04}");
        let sp = format!("S-{:02}", (n - 1) / 45 + 1);
        let gap = 7.0 + r.float64() * 35.0;
        let size = (150.0 + r.float64() * 850.0) * 1000.0;
        let way = r.int_n(10);
        let mut stop = today;
        if way == 0 {
            stop = today - 30 - r.int_n(90) as i64;
        }
        let seasonal = r.int_n(6) == 0;
        let peak = today - 365 + 7;
        let Some((kind, products)) = KINDS.get(r.int_n(KINDS.len())) else {
            continue;
        };
        let mut shelf = products.to_vec();
        r.shuffle(&mut shelf);
        shelf.truncate(2 + r.int_n(3));
        let mine = shelf;
        let joins = r.float64();
        let mut day = first + r.int_n(gap as usize + 1) as i64;
        while day < today {
            let at = (day - first) as f64 / 365.0;
            let (mut g, mut s) = (gap, size);
            if way <= 2 {
                (g, s) = (gap * (1.3 - 0.6 * at), size * (0.8 + 0.5 * at));
            } else if way <= 4 {
                (g, s) = (gap * (0.8 + 0.9 * at), size * (1.2 - 0.5 * at));
            }
            if seasonal && day >= peak && day < peak + 28 {
                g = g.min(6.0) / 2.0;
            }
            let mut promo = promo_on(day, kind);
            if !promo.is_empty() && r.float64() < joins {
                (g, s) = (g * 0.7, s * 1.4);
            } else {
                promo = "";
            }
            if r.int_n(3) > 0 {
                let delay = [0, 0, 0, 1, 1, 2, 3].get(r.int_n(7)).copied().unwrap_or(0);
                let at = day - delay;
                if at >= first {
                    nv += 1;
                    let outcome = if delay == 0 { "ordered" } else { "no_order" };
                    v.write(&[
                        format!("V-{nv:06}"),
                        id.clone(),
                        sp.clone(),
                        date(at),
                        "order".to_owned(),
                        outcome.to_owned(),
                    ]);
                }
            }
            if day < stop {
                no += 1;
                let amount =
                    ((s * (1.0 + 0.25 * r.norm_float64()) / 1000.0).round() * 1000.0).max(50000.0);
                let mut lines: Vec<&str> = mine.clone();
                r.shuffle(&mut lines);
                lines.truncate(1 + r.int_n(lines.len().min(3)));
                if r.int_n(8) == 0 {
                    let other = KINDS
                        .get(r.int_n(KINDS.len()))
                        .map_or(&[][..], |k| &k.1[..]);
                    if let Some(&x) = other.get(r.int_n(other.len())) {
                        if !lines.contains(&x) {
                            lines.push(x);
                        }
                    }
                }
                let mut left = amount;
                let count = lines.len();
                for (i, product) in lines.iter().enumerate() {
                    let mut part = (amount / count as f64 / 1000.0).round() * 1000.0;
                    if i == count - 1 {
                        part = left;
                    }
                    left -= part;
                    o.write(&[
                        format!("O-{no:06}"),
                        id.clone(),
                        sp.clone(),
                        date(day),
                        (*product).to_owned(),
                        f(part, 0),
                        (*kind).to_owned(),
                        promo.to_owned(),
                    ]);
                }
            }
            if r.int_n(4) == 0 {
                let at = day + 1 + r.int_n(((g as i64) - 1).max(1) as usize) as i64;
                if at < today {
                    nv += 1;
                    v.write(&[
                        format!("V-{nv:06}"),
                        id.clone(),
                        sp.clone(),
                        date(at),
                        "check".to_owned(),
                        "no_order".to_owned(),
                    ]);
                }
            }
            day += ((g * (0.75 + 0.5 * r.float64())).round() as i64).max(2);
        }
    }
    (o.into_bytes(), v.into_bytes(), p.into_bytes())
}

/// Go's `forecast.ExampleDaysOff(today)`.
pub fn days_off(today: i64) -> Vec<u8> {
    const DAYS: [(&str, &str, i64, i64); 7] = [
        ("Public holidays", "", -300, -298),
        ("Public holiday", "", -200, -200),
        ("Public holiday", "", -120, -120),
        ("Company outing", "", -45, -44),
        ("Leave", "S-01", 4, 5),
        ("Public holiday", "", 9, 9),
        ("Leave", "S-02", 12, 12),
    ];
    let mut out = String::from("date,end_date,salesperson_id,name\n");
    for (name, who, from, to) in DAYS {
        let end = if to != from {
            date(today + to)
        } else {
            String::new()
        };
        out.push_str(&format!("{},{end},{who},{name}\n", date(today + from)));
    }
    out.into_bytes()
}

/// Go's `history.ExampleSpec()` as it keeps it (encoding/json).
pub const HISTORY_SPEC: &str = r#"{"logs":[{"name":"invoices","who":"company_id","when":"date"},{"name":"visits","who":"company_id","when":"visit_date"}],"measures":[{"log":0,"agg":"count","where":{"column":"status","value":"cancelled","not":true},"name":"invoices"},{"log":0,"agg":"sum","column":"total_amount","where":{"column":"status","value":"cancelled","not":true},"name":"total_amount"},{"log":1,"agg":"count"}],"details":{"who":"company_id","columns":["category","branch"]},"question":{"kind":"yes_no","log":0,"where":{"column":"status","value":"cancelled","not":true},"ahead":30,"name":"invoice_next_30d"},"look":{"recent":0,"longer":0,"usual":0}}"#;

/// Go's `history.Example(today)`: two years of invoices, the visits to
/// the same companies and the companies, as CSV.
pub fn history(today: i64) -> (Vec<u8>, Vec<u8>, Vec<u8>) {
    let mut r = Rand::new(Pcg::new((today / 7) as u64, 41));
    let (mut iw, mut vw, mut cw) = (Csv::default(), Csv::default(), Csv::default());
    iw.write(&["invoice_no", "date", "company_id", "total_amount", "status"]);
    vw.write(&["visit_id", "company_id", "visit_date", "outcome"]);
    cw.write(&["company_id", "name", "category", "branch"]);
    let kinds = ["minimarket", "warung", "wholesaler", "cafe", "hotel"];
    let branches = ["Jakarta", "Bandung", "Bekasi", "Surabaya"];
    let first = today - 730;
    let (mut ni, mut nv) = (0, 0);
    for n in 1..=150 {
        let id = format!("CO-{n:04}");
        let kind = kinds.get(r.int_n(kinds.len())).copied().unwrap_or("");
        let branch = branches.get(r.int_n(branches.len())).copied().unwrap_or("");
        cw.write(&[id.as_str(), &format!("Company {n}"), kind, branch]);
        let gap = 7.0 + r.float64() * 50.0;
        let mut size = (300.0 + r.float64() * 4000.0) * 1000.0;
        if kind == "wholesaler" {
            size *= 3.0;
        }
        let way = r.int_n(10);
        let mut stop = today;
        if way <= 1 {
            stop = today - 20 - r.int_n(520) as i64;
        }
        let mut day = first + r.int_n(gap as usize + 30) as i64;
        while day < today {
            let at = (day - first) as f64 / 730.0;
            let (mut g, mut s) = (gap, size);
            if way <= 3 {
                (g, s) = (gap * (1.3 - 0.6 * at), size * (0.8 + 0.5 * at));
            } else if way <= 5 {
                (g, s) = (gap * (0.7 + 1.2 * at), size * (1.2 - 0.5 * at));
            }
            if r.int_n(3) > 0 {
                let v = day - r.int_n(5) as i64;
                if v >= first {
                    nv += 1;
                    vw.write(&[
                        format!("V-{nv:06}"),
                        id.clone(),
                        date(v),
                        "ordered".to_owned(),
                    ]);
                }
            }
            if day < stop {
                ni += 1;
                let status = if r.int_n(25) == 0 {
                    "cancelled"
                } else if today - day < 30 && r.int_n(2) == 0 {
                    "open"
                } else {
                    "paid"
                };
                let amount =
                    ((s * (1.0 + 0.3 * r.norm_float64()) / 1000.0).round() * 1000.0).max(50000.0);
                iw.write(&[
                    format!("INV-{ni:06}"),
                    date(day),
                    id.clone(),
                    f(amount, 0),
                    status.to_owned(),
                ]);
            } else if r.int_n(4) == 0 {
                nv += 1;
                vw.write(&[
                    format!("V-{nv:06}"),
                    id.clone(),
                    date(day),
                    "no_order".to_owned(),
                ]);
            }
            day += ((g * (0.7 + 0.6 * r.float64())).round() as i64).max(2);
        }
    }
    (iw.into_bytes(), vw.into_bytes(), cw.into_bytes())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};

    fn sum(b: &[u8]) -> String {
        Sha256::digest(b)
            .iter()
            .map(|x| format!("{x:02x}"))
            .collect()
    }

    /// testdata/visit_examples.json holds the Go code's own answers: the
    /// first numbers of math/rand/v2 for some seeds, and the SHA-256 of
    /// each example for many days.
    #[test]
    fn makes_the_examples_go_makes() {
        let t: serde_json::Value =
            serde_json::from_str(include_str!("../testdata/visit_examples.json")).unwrap();
        for c in t["rand"].as_array().unwrap() {
            let mut r = Rand::new(Pcg::new(
                c["seed1"].as_u64().unwrap(),
                c["seed2"].as_u64().unwrap(),
            ));
            let want = |k: &str| -> Vec<u64> {
                c[k].as_array()
                    .unwrap()
                    .iter()
                    .map(|v| u64::from_str_radix(v.as_str().unwrap(), 16).unwrap())
                    .collect()
            };
            let u: Vec<u64> = (0..want("uint64").len()).map(|_| r.uint64()).collect();
            assert_eq!(u, want("uint64"), "uint64 {c}");
            let n: Vec<u64> = (0..want("norm").len())
                .map(|_| r.norm_float64().to_bits())
                .collect();
            assert_eq!(n, want("norm"), "norm {c}");
            let i: Vec<u64> = (0..want("intn").len())
                .map(|k| r.int_n(k % 97 + 1) as u64)
                .collect();
            assert_eq!(i, want("intn"), "intn {c}");
            let f: Vec<u64> = (0..want("float").len())
                .map(|_| r.float64().to_bits())
                .collect();
            assert_eq!(f, want("float"), "float {c}");
            let mut xs: Vec<u64> = (0..20).collect();
            r.shuffle(&mut xs);
            assert_eq!(xs, want("shuffle"), "shuffle {c}");
        }
        let normal = &t["normal"];
        let mut r = Rand::new(Pcg::new(normal["seed"].as_u64().unwrap(), 7));
        let mut h = Sha256::new();
        for _ in 0..normal["count"].as_u64().unwrap() {
            h.update(r.norm_float64().to_bits().to_le_bytes());
        }
        let got: String = h.finalize().iter().map(|x| format!("{x:02x}")).collect();
        assert_eq!(got, normal["sha256"].as_str().unwrap(), "a million normals");

        let (c, s) = visits("", &[]);
        assert_eq!(sum(&c), t["visits"]["customers"].as_str().unwrap());
        assert_eq!(sum(&s), t["visits"]["salespeople"].as_str().unwrap());
        for (seed, want) in t["visits"]["seeds"].as_object().unwrap() {
            assert_eq!(&sum(&visits(seed, &[]).0), want, "visits {seed}");
        }
        for d in t["days"].as_array().unwrap() {
            let today = d["today"].as_i64().unwrap();
            let (o, v, p) = orders(today);
            assert_eq!(sum(&o), d["orders"].as_str().unwrap(), "orders {today}");
            assert_eq!(sum(&v), d["visits"].as_str().unwrap(), "visits {today}");
            assert_eq!(sum(&p), d["promos"].as_str().unwrap(), "promos {today}");
            assert_eq!(sum(&days_off(today)), d["days_off"].as_str().unwrap());
            let (i, v, c) = history(today);
            assert_eq!(sum(&i), d["invoices"].as_str().unwrap(), "invoices {today}");
            assert_eq!(sum(&v), d["history_visits"].as_str().unwrap());
            assert_eq!(sum(&c), d["companies"].as_str().unwrap());
        }
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(HISTORY_SPEC).unwrap(),
            t["history_spec"]
        );
    }

    /// testdata/visit_columns.json holds Go's examples with a model's
    /// columns: the first lines, and the FNV sum of all of them.
    #[test]
    fn a_models_columns_are_made_up_as_go_makes_them() {
        let t: serde_json::Value =
            serde_json::from_str(include_str!("../testdata/visit_columns.json")).unwrap();
        for c in t.as_array().unwrap() {
            let cols: Vec<Column> = c["columns"]
                .as_array()
                .map(|a| a.iter().map(Column::from_json).collect())
                .unwrap_or_default();
            let (b, _) = visits(c["seed"].as_str().unwrap(), &cols);
            let b = String::from_utf8(b).unwrap();
            for (got, want) in b.split_inclusive('\n').zip(c["head"].as_array().unwrap()) {
                assert_eq!(got, want.as_str().unwrap());
            }
            assert_eq!(fnv64a(&b).to_string(), c["sum"].as_str().unwrap());
        }
    }

    #[test]
    fn counts_days_and_seeds_as_go_does() {
        assert_eq!(date(20815), "2026-12-28");
        assert_eq!(fnv64a(""), 0xcbf2_9ce4_8422_2325);
    }
}
