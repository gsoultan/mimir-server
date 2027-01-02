// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! A table for every kind to learn from, as large as is asked for.

use std::fmt::Write;

use mimir_data::gorand::{Pcg, Rand};
use mimir_data::gotime::from_unix;
use mimir_training::{Settings, Source};
use serde::{Deserialize, Serialize};

use super::{settings, table};

/// How far apart the steps of a table are that says what was sold when.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
pub enum Every {
    Hour,
    #[default]
    Day,
    Week,
    Month,
}

/// How large a table is, but for the columns that a kind has to have.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct Shape {
    pub rows: usize,
    /// Columns of 40 words each.
    pub wide: usize,
    /// Columns of numbers.
    pub plain: usize,
    /// Columns of a few words of text each.
    #[serde(default)]
    pub text: usize,
    /// How many answers there are, of a kind that picks one.
    pub answers: usize,
    /// How much the numbers say of those: clean says all, and else they say as
    /// little as real ones do.
    pub clean: bool,
    /// Whether nearly all rows have the same answer.
    #[serde(default)]
    pub rare: bool,
    #[serde(default)]
    pub every: Every,
    /// How many more words than a few the texts have that a kind learns from.
    #[serde(default)]
    pub words: usize,
}

impl Shape {
    pub fn new(rows: usize, wide: usize, plain: usize) -> Shape {
        Shape {
            rows,
            wide,
            plain,
            text: 0,
            answers: 2,
            clean: false,
            rare: false,
            every: Every::Day,
            words: 0,
        }
    }
}

/// The columns of its own that a kind's table has, and which of them it
/// answers.
fn own(name: &str) -> (&'static str, &'static str) {
    match name {
        "look-alike" => ("best", "best"),
        "multi-label" => ("lines", "lines"),
        "several-numbers" => ("cost,weight", "cost"),
        "discount-response" => ("discount_pct,won", "won"),
        "number-range" => ("price", "price"),
        "find-duplicates" => ("customer_id,customer_name,address,city", "customer_name"),
        "time-to-event" => ("days_watched,churned", "churned"),
        "who-to-target" => ("got_offer,bought", "bought"),
        "rating-scale" => ("stars", "stars"),
        "few-answers" => ("label", "label"),
        "best-action" => ("action,revenue", "action"),
        "put-in-order" => ("search_id,clicks", "clicks"),
        "forecast" | "unusual-days" => ("date,store,sold", "sold"),
        "goes-together" => ("order_id,product", "product"),
        "text-topics" => ("message", "message"),
        "pull-details" => ("message,invoice", "invoice"),
        "plan-ahead" => ("customer,date,reward,action", "action"),
        "recommend" => ("customer,date,product", "product"),
        "recommend-nearby" => ("customer,latitude,longitude,product", "product"),
        _ => ("size", "size"),
    }
}

/// What a row's other columns say of its answer.
struct Said {
    /// From 0 to `most`, higher for some words.
    sum: usize,
    most: usize,
    /// A number of 0 to 999.
    first: usize,
}

/// A table this kind learns from, and the settings for a run on it.
pub fn example(name: &str, of: Shape) -> (Source, Settings) {
    let mut r = Rand::new(Pcg::new(3, 5));
    let mut s = settings(1, 32, 0.1, 0.2);
    if name == "several-numbers" {
        s.also = "weight".into();
    }
    let (own, target) = own(name);
    let mut csv = String::new();
    for j in 0..of.wide {
        write!(csv, "c{j},").unwrap();
    }
    for j in 0..of.plain {
        write!(csv, "n{j},").unwrap();
    }
    for j in 0..of.text {
        write!(csv, "t{j},").unwrap();
    }
    writeln!(csv, "{own}").unwrap();
    let words: Vec<String> = (0..400)
        .map(|_| (0..6).map(|_| (b'a' + r.int_n(26) as u8) as char).collect())
        .collect();
    for i in 0..of.rows {
        let mut said = Said {
            sum: 0,
            most: 39 * of.wide.min(3),
            first: 0,
        };
        for j in 0..of.wide {
            let v = r.int_n(40);
            said.sum += if j < 3 { v } else { 0 };
            write!(csv, "v{v},").unwrap();
        }
        for j in 0..of.plain {
            let v = r.int_n(1000);
            if j == 0 {
                said.first = v;
            }
            write!(csv, "{v},").unwrap();
        }
        for _ in 0..of.text {
            for _ in 0..8 {
                write!(csv, "{} ", words[r.int_n(400)]).unwrap();
            }
            csv.push(',');
        }
        let answer = match name.split_once('-') {
            Some(("table", _)) => label(&mut r, of, &said),
            _ => ending(name, (i, of), &said, &words, &mut r),
        };
        writeln!(csv, "{answer}").unwrap();
    }
    (table(csv, target), s)
}

/// One of a few answers.
fn label(r: &mut Rand, of: Shape, said: &Said) -> String {
    let n = of.answers;
    let known = match of.plain {
        0 => said.sum * n / (said.most + 1),
        _ => said.first * n / 1000,
    };
    let any = r.int_n(n);
    let noisy = !of.clean && r.int_n(10) < 3;
    if of.rare && r.int_n(10) > 0 {
        return "a0".into();
    }
    format!("a{}", if noisy { any } else { known })
}

fn day(i: usize) -> String {
    let (y, d) = (2000 + i / 336, i % 336);
    format!("{y}-{:02}-{:02}", d / 28 + 1, d % 28 + 1)
}

/// When step i of a table is.
fn step(i: usize, every: Every) -> String {
    const START: i64 = 946_684_800; // 2000
    let at = |hours: usize| from_unix(START + 3600 * (i * hours) as i64, 0);
    match every {
        Every::Hour => at(1).date_time(),
        Every::Day => day(i),
        Every::Week => at(7 * 24).date_only(),
        Every::Month => format!("{}-{:02}-01", 1950 + i / 12, i % 12 + 1),
    }
}

/// What row i of such a table says in the columns of its kind.
fn ending(
    name: &str,
    (i, of): (usize, Shape),
    said: &Said,
    words: &[String],
    r: &mut Rand,
) -> String {
    let (rows, noise) = (of.rows, r.int_n(30));
    let (sum, most) = (said.sum + noise, said.most + 30);
    let hot = sum > most / 2;
    let yes = |p: bool| if p { "yes" } else { "no" };
    let mut some = |n: usize, from: usize, of: usize| {
        let some: Vec<&str> = (0..n).map(|_| words[from + r.int_n(of)].as_str()).collect();
        some.join(" ")
    };
    match name {
        "look-alike" => yes(hot).into(),
        "multi-label" => ["snacks; drinks", "snacks", "drinks; toys", "toys"][sum / 8 % 4].into(),
        "several-numbers" => format!("{sum},{}", sum + said.sum),
        "discount-response" => format!("{},{}", noise % 8 * 5, yes(hot)),
        "find-duplicates" => {
            let city = some(1, 0, 400);
            format!("A{i},{},{} {i},{city}", some(2, 0, 400), some(2, 0, 400))
        }
        "time-to-event" => format!("{},{}", 1 + sum + noise * 2, yes(hot)),
        "who-to-target" => {
            let got = noise % 2 == 1;
            format!("{},{}", yes(got), yes(hot || got && noise > 20))
        }
        "rating-scale" => (sum * 5 / most + 1).to_string(),
        "few-answers" => match i % 2 {
            0 => ["low", "mid", "high", "top"][sum * 4 / most].into(),
            _ => String::new(),
        },
        "best-action" => format!("{},{sum}", ["call", "mail", "visit"][noise % 3]),
        "put-in-order" => format!("s{},{noise}", i / 10),
        "forecast" | "unusual-days" => {
            let (at, week) = (step(i / 20, of.every), i / 20 % 7);
            format!("{at},s{},{}", i % 20, 100 + 10 * week + noise)
        }
        "goes-together" => format!("o{},p{}", i / 5, r.int_n(300)),
        "text-topics" => {
            let mut said = some(12, noise % 4 * 100, 100);
            // Of few different ones, or of so many that hardly any comes twice.
            let (letters, most) = if of.rare { (7, 1 << 32) } else { (4, 70_000) };
            for _ in 0..of.words {
                let mut n = r.int_n(most);
                said.push(' ');
                for _ in 0..letters {
                    said.push((b'a' + (n % 26) as u8) as char);
                    n /= 26;
                }
            }
            said
        }
        "pull-details" => {
            let said = some(12, 0, 400);
            let n = 10_000 + r.int_n(80_000);
            format!("{said} invoice INV-{n} is due,INV-{n}")
        }
        "plan-ahead" => {
            let when = day(i % 6 * 30 + i / 50);
            let action = ["call", "mail", "wait"][r.int_n(3)];
            format!("k{},{when},{noise},{action}", i / 6)
        }
        "recommend" => {
            let who = r.int_n(rows / 8 + 1);
            format!("k{who},{},p{}", day(i * 300 / rows), r.int_n(200))
        }
        "recommend-nearby" => {
            let who = r.int_n(rows / 8 + 1);
            let at = (who % 60, who % 90, who % 50);
            format!("k{who},{}.{},{}.5,p{}", at.0, at.1, at.2, r.int_n(200))
        }
        _ => sum.to_string(),
    }
}
