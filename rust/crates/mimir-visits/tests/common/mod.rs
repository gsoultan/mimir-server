// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What the comparisons with the Go code's answers share.

// Each test file uses some of these.
#![allow(dead_code)]

use mimir_visits::daysoff::date;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::fmt::Write;

/// The SHA-256 of `text`, kept in $MIMIR_VISITS_DUMP too when it is set,
/// to compare one that differs with Go's.
pub fn sum(name: &str, text: &[u8]) -> String {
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
pub struct Lcg(pub u64);

impl Lcg {
    pub fn n(&mut self, n: i64) -> i64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        ((self.0 >> 33) % n as u64) as i64
    }
}

pub fn int(v: &Value, k: &str) -> i64 {
    v[k].as_i64().unwrap()
}

pub fn text<'a>(v: &'a Value, k: &str) -> &'a str {
    v[k].as_str().unwrap()
}

pub fn yes(v: &Value, k: &str) -> bool {
    v[k].as_bool().unwrap()
}

/// A small company's tables from a seed: kinds, branches, promos and
/// products that repeat, and cells that can't be read.
pub fn messy(seed: u64, customers: i64, today: i64) -> [String; 4] {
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
