// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Go's package synth: rows made up from real ones, a whole table like
//! the table's own, and extra rows of a rare answer while a model learns.
//!
//! `Model` learns a table with a Gaussian copula: each column's own
//! spread of values, and how the columns move together. `balance` makes
//! rows of a rare answer between neighbouring real ones, as SMOTE does.

use std::collections::HashMap;

use mimir_data::gorand::{Pcg, Rand};
use mimir_data::gotime::{self, GoTime, Tok};
use mimir_data::schema::{self, parse_number, CATEGORY, KEY, NUMBER, TEXT, YES_NO};

mod balance;
mod normal;

pub use balance::{balance, Group, Rows};
use normal::{phi, phi_inv};

/// The fewest rows a `Model` learns from.
pub const MIN_ROWS: usize = 10;

/// The most rows the columns' movement together is learned from; more
/// change it little and cost more.
const FIT_ROWS: usize = 20_000;

/// What was learned about one column.
struct Column {
    /// The share of empty cells.
    empty: f64,
    kind: Kind,
}

/// How a column's cells are made up.
enum Kind {
    /// A number between the real ones, which are kept sorted, written as
    /// the column writes its own.
    Number {
        sorted: Vec<f64>,
        whole: bool,
        places: usize,
    },
    /// A date or time, made as a number of seconds and written back.
    Date {
        sorted: Vec<f64>,
        layout: &'static Layout,
    },
    /// One of the real values, as often as they come: the values, and
    /// where each one's share ends, from 0 to 1.
    Choice { values: Vec<String>, ends: Vec<f64> },
    /// A different value in every row, like an id: made new, starting
    /// with this.
    Fresh(String),
}

/// Go's `synth.Model`: each column of a table, and how they move
/// together.
pub struct Model {
    cols: Vec<Column>,
    /// The lower Cholesky factor of the columns' correlation.
    factor: Vec<Vec<f64>>,
}

/// A table too small to learn from.
#[derive(Debug, PartialEq)]
pub struct TooFew;

fn cell(row: &[String], j: usize) -> &str {
    row.get(j).map_or("", |v| v.trim())
}

impl Model {
    /// Go's `Fit`: learns a table's columns from its header and rows.
    /// `kinds` say what an input column holds, as the server first read
    /// it; the other columns are judged from their cells.
    pub fn fit(
        header: &[String],
        rows: &[Vec<String>],
        kinds: &HashMap<String, String>,
        seed: u64,
    ) -> Result<Model, TooFew> {
        if rows.len() < MIN_ROWS {
            return Err(TooFew);
        }
        let mut cols = Vec::with_capacity(header.len());
        for (j, name) in header.iter().enumerate() {
            let cells: Vec<&str> = rows.iter().map(|row| cell(row, j)).collect();
            let hint = kinds.get(name).map_or("", String::as_str);
            cols.push(Column::learn(name, &cells, hint));
        }

        // How the columns move together, in normal space. Wide tables use
        // fewer rows, so the pairs of columns cost about the same.
        let mut r = Rand::new(Pcg::new(seed, 0x5eed));
        let d = header.len().max(1);
        let most = (200_000_000 / d.saturating_mul(d)).clamp(500, FIT_ROWS);
        let mut pick = r.perm(rows.len());
        pick.truncate(most);
        let mut z = Vec::with_capacity(cols.len());
        for (j, c) in cols.iter().enumerate() {
            let places = c.places();
            let cells = pick.iter().filter_map(|&i| rows.get(i));
            let place = |row: &Vec<String>| c.normal(cell(row, j), &places, &mut r);
            z.push(cells.map(place).collect());
        }
        Ok(Model {
            cols,
            factor: cholesky(&correlation(z)),
        })
    }

    /// Go's `Rows`: n rows like the ones the model learned from, one by
    /// one, the same model and seed always giving the same rows.
    pub fn rows(&self, n: usize, seed: u64) -> impl Iterator<Item = Vec<String>> + '_ {
        let mut r = Rand::new(Pcg::new(seed, 0xc0b1a));
        (0..n).map(move |i| {
            let e: Vec<f64> = self.cols.iter().map(|_| r.norm_float64()).collect();
            let cols = self.cols.iter().zip(&self.factor);
            cols.map(|(c, factor)| {
                let mut z = 0.0;
                for (l, e) in factor.iter().zip(&e) {
                    z += l * e;
                }
                c.value(phi(z), i, &mut r)
            })
            .collect()
        })
    }
}

impl Column {
    /// Go's `learnColumn`: learns one column from its trimmed cells.
    fn learn(name: &str, cells: &[&str], hint: &str) -> Column {
        let filled: Vec<&str> = cells.iter().copied().filter(|v| !v.is_empty()).collect();
        Column {
            empty: 1.0 - filled.len() as f64 / cells.len() as f64,
            kind: Kind::learn(name, &filled, hint),
        }
    }

    /// Where each real value is among the values of a `Choice`.
    fn places(&self) -> HashMap<&str, usize> {
        let Kind::Choice { values, .. } = &self.kind else {
            return HashMap::new();
        };
        let values = values.iter().enumerate();
        values.map(|(i, v)| (v.as_str(), i)).collect()
    }

    /// Go's `normal`: places a cell in normal space: where it falls among
    /// the column's values, as a standard normal score. An empty cell is
    /// the middle. `places` are this column's.
    fn normal(&self, v: &str, places: &HashMap<&str, usize>, r: &mut Rand) -> f64 {
        if v.is_empty() {
            return 0.0;
        }
        let among = |sorted: &[f64], x: Option<f64>, r: &mut Rand| {
            let Some(x) = x.filter(|_| !sorted.is_empty()) else {
                return 0.0;
            };
            // The share of values below, with ties spread evenly.
            let low = sorted.partition_point(|&s| s < x);
            let ties = sorted.partition_point(|&s| s <= x) - low;
            let at = low as f64 + r.float64() * ties.max(1) as f64;
            phi_inv(at / sorted.len() as f64)
        };
        match &self.kind {
            Kind::Number { sorted, .. } => among(sorted, parse_number(v), r),
            Kind::Date { sorted, layout } => {
                let t = gotime::parse(layout.toks, v);
                among(sorted, t.map(|t| t.unix() as f64), r)
            }
            Kind::Choice { ends, .. } => {
                let Some(&i) = places.get(v) else {
                    return 0.0;
                };
                let end = |i: usize| ends.get(i).copied().unwrap_or(1.0);
                let start = if i > 0 { end(i - 1) } else { 0.0 };
                phi_inv(start + r.float64() * (end(i) - start))
            }
            // Unrelated to the others.
            Kind::Fresh(_) => r.norm_float64(),
        }
    }

    /// Go's `value`: the cell at u, a share from 0 to 1, for the n-th
    /// made-up row.
    fn value(&self, u: f64, n: usize, r: &mut Rand) -> String {
        if self.empty > 0.0 && r.float64() < self.empty {
            return String::new();
        }
        match &self.kind {
            Kind::Number {
                sorted,
                whole,
                places,
            } => number(quantile(sorted, u), *whole, *places),
            Kind::Date { sorted, layout } => {
                (layout.write)(&gotime::from_unix(quantile(sorted, u).round() as i64, 0))
            }
            Kind::Choice { values, ends } => {
                let i = ends.partition_point(|&e| e < u);
                let v = values.get(i).or(values.last());
                v.cloned().unwrap_or_default()
            }
            Kind::Fresh(prefix) => format!("{prefix}S{:06}", n + 1),
        }
    }
}

impl Kind {
    /// What a column holds, from its filled cells.
    fn learn(name: &str, filled: &[&str], hint: &str) -> Kind {
        let mut distinct: HashMap<&str, usize> = HashMap::new();
        for v in filled {
            *distinct.entry(v).or_insert(0) += 1;
        }
        let all_differ = distinct.len() == filled.len();
        if filled.is_empty() {
            return Kind::choice(distinct, 0);
        }
        if hint == NUMBER || hint.is_empty() && distinct.len() > 2 {
            if let Some(kind) = Kind::number(filled) {
                // A number in every row that is never the same twice,
                // written as a whole number, may still be an id; its name
                // tells.
                let whole = matches!(kind, Kind::Number { whole: true, .. });
                if whole && all_differ && id_name(name) {
                    return Kind::Fresh(String::new());
                }
                return kind;
            }
        }
        if hint != CATEGORY && hint != YES_NO {
            if let Some(kind) = Kind::date(filled) {
                return kind;
            }
        }
        // A different value in every row that names something, like a
        // customer, is made new: copying real ones would give away who
        // they are, and the model can't learn from it anyway.
        let names = id_name(name) || hint.is_empty() || hint == KEY;
        if hint != TEXT && all_differ && filled.len() >= MIN_ROWS && names {
            return Kind::Fresh(prefix_of(filled.first().copied().unwrap_or("")));
        }
        Kind::choice(distinct, filled.len())
    }

    /// Go's `numbers`: when every cell is a number, the numbers sorted,
    /// whether all are whole, and the most decimal places written.
    fn number(filled: &[&str]) -> Option<Kind> {
        let mut sorted = Vec::with_capacity(filled.len());
        let (mut whole, mut places) = (true, 0);
        for v in filled {
            let x = parse_number(v)?;
            sorted.push(x);
            whole &= x == x.trunc();
            if let Some((_, frac)) = v.split_once('.') {
                places = places.max(frac.trim_end_matches('0').len().min(6));
            }
        }
        if !whole && places == 0 {
            places = 2;
        }
        sorted.sort_unstable_by(f64::total_cmp);
        Some(Kind::Number {
            sorted,
            whole,
            places,
        })
    }

    /// Go's `dates`: the one layout every cell is written in, and the
    /// times, sorted, in seconds.
    fn date(filled: &[&str]) -> Option<Kind> {
        LAYOUTS.iter().find_map(|layout| {
            let secs = |v: &&str| Some(gotime::parse(layout.toks, v)?.unix() as f64);
            let mut sorted: Vec<f64> = filled.iter().map(secs).collect::<Option<_>>()?;
            sorted.sort_unstable_by(f64::total_cmp);
            Some(Kind::Date { sorted, layout })
        })
    }

    /// The real values, most common first, so the shares are laid out the
    /// same way each time.
    fn choice(distinct: HashMap<&str, usize>, filled: usize) -> Kind {
        let mut values: Vec<(&str, usize)> = distinct.into_iter().collect();
        values.sort_unstable_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
        let mut sum = 0;
        let mut end = |(_, n): &(&str, usize)| {
            sum += n;
            sum as f64 / filled as f64
        };
        Kind::Choice {
            ends: values.iter().map(&mut end).collect(),
            values: values.iter().map(|(v, _)| (*v).to_owned()).collect(),
        }
    }
}

/// Go's `number` of a column: x as the column writes its numbers.
fn number(x: f64, whole: bool, places: usize) -> String {
    if whole {
        return (x.round() as i64).to_string();
    }
    format!("{x:.places$}")
}

/// Go's `quantile`: the value a share u of the sorted values lies below,
/// between the real values.
fn quantile(sorted: &[f64], u: f64) -> f64 {
    let last = sorted.len().saturating_sub(1);
    let p = u * last as f64;
    let i = p as usize;
    let at = |i: usize| sorted.get(i).copied();
    match (at(i), at(i + 1)) {
        (Some(low), Some(high)) => low + (p - i as f64) * (high - low),
        _ => sorted.last().copied().unwrap_or(0.0),
    }
}

/// A way a date or time cell may be written.
struct Layout {
    toks: &'static [Tok],
    write: fn(&GoTime) -> String,
}

fn hour_minute(t: &GoTime) -> String {
    format!("{:02}:{:02}", t.hour, t.min)
}

fn day_month(t: &GoTime, sep: char) -> String {
    format!("{:02}{sep}{:02}{sep}{:04}", t.day, t.month, t.year)
}

fn short_month(t: &GoTime) -> String {
    const NAMES: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let name = NAMES.get((t.month as usize).saturating_sub(1));
    format!("{} {:04}", name.unwrap_or(&""), t.year)
}

/// Go's `dateLayouts`, in the order they are tried.
static LAYOUTS: [Layout; 13] = {
    use Tok::*;
    const DASH: Tok = Lit("-");
    const COLON: Tok = Lit(":");
    const SLASH: Tok = Lit("/");
    const DOT: Tok = Lit(".");
    const SPACE: Tok = Lit(" ");
    [
        Layout {
            toks: gotime::RFC3339,
            write: |t| t.date_time() + "Z",
        },
        Layout {
            toks: &[
                LongYear,
                DASH,
                ZeroMonth,
                DASH,
                ZeroDay,
                Lit("T"),
                Hour,
                COLON,
                ZeroMinute,
                COLON,
                ZeroSecond,
            ],
            write: GoTime::date_time,
        },
        Layout {
            toks: &[
                LongYear,
                DASH,
                ZeroMonth,
                DASH,
                ZeroDay,
                Lit("T"),
                Hour,
                COLON,
                ZeroMinute,
            ],
            write: |t| t.date_only() + "T" + &hour_minute(t),
        },
        Layout {
            toks: &[
                LongYear, DASH, ZeroMonth, DASH, ZeroDay, SPACE, Hour, COLON, ZeroMinute, COLON,
                ZeroSecond,
            ],
            write: |t| t.date_only() + " " + &t.clock(),
        },
        Layout {
            toks: &[
                LongYear, DASH, ZeroMonth, DASH, ZeroDay, SPACE, Hour, COLON, ZeroMinute,
            ],
            write: |t| t.date_only() + " " + &hour_minute(t),
        },
        Layout {
            toks: &[LongYear, DASH, ZeroMonth, DASH, ZeroDay],
            write: GoTime::date_only,
        },
        Layout {
            toks: &[LongYear, SLASH, ZeroMonth, SLASH, ZeroDay],
            write: |t| t.date_only().replace('-', "/"),
        },
        Layout {
            toks: &[ZeroDay, SLASH, ZeroMonth, SLASH, LongYear],
            write: |t| day_month(t, '/'),
        },
        Layout {
            toks: &[ZeroMonth, SLASH, ZeroDay, SLASH, LongYear],
            write: |t| format!("{:02}/{:02}/{:04}", t.month, t.day, t.year),
        },
        Layout {
            toks: &[ZeroDay, DOT, ZeroMonth, DOT, LongYear],
            write: |t| day_month(t, '.'),
        },
        Layout {
            toks: &[LongYear, DASH, ZeroMonth],
            write: |t| format!("{:04}-{:02}", t.year, t.month),
        },
        Layout {
            toks: &[Day, SPACE, Month, SPACE, LongYear],
            write: |t| format!("{} {}", t.day, short_month(t)),
        },
        Layout {
            toks: &[Month, SPACE, LongYear],
            write: short_month,
        },
    ]
};

/// Go's `idName` of this package: whether a column's name says it names
/// one thing per row.
fn id_name(name: &str) -> bool {
    let n = name.trim();
    if n.ends_with("Id") || n.ends_with("ID") {
        return true;
    }
    let n = schema::go_lower(n);
    let holds = |w: &&str| n.contains(*w);
    if ["uuid", "email", "e-mail", "phone", "telp"]
        .iter()
        .any(holds)
    {
        return true;
    }
    n == "id"
        || n == "nik"
        || ["id_", "id "].iter().any(|w| n.starts_with(w))
        || ["_id", " id", "-id"].iter().any(|w| n.ends_with(w))
}

/// Go's `prefixOf`: the letters an id starts with, like "CUST-" of
/// "CUST-0042", so made-up ones look the same.
fn prefix_of(v: &str) -> String {
    match v.find(|c: char| c.is_ascii_digit()) {
        Some(i @ 1..=8) => v.get(..i).unwrap_or_default().to_owned(),
        _ => "made-".to_owned(),
    }
}

/// Go's `correlation`: the Pearson correlation of each pair of rows of
/// z, as the lower half of a square, the diagonal included.
fn correlation(mut z: Vec<Vec<f64>>) -> Vec<Vec<f64>> {
    let mut spread = Vec::with_capacity(z.len());
    for col in &mut z {
        let mut mean = 0.0;
        for v in col.iter() {
            mean += v;
        }
        mean /= col.len().max(1) as f64;
        let mut s = 0.0;
        for v in col.iter_mut() {
            *v -= mean;
            s += *v * *v;
        }
        spread.push(s.sqrt());
    }
    let pair = |(a, sa): (&Vec<f64>, &f64), (b, sb): (&Vec<f64>, &f64)| {
        let mut v = 0.0;
        if *sa > 0.0 && *sb > 0.0 {
            for (x, y) in a.iter().zip(b) {
                v += x * y;
            }
            v /= sa * sb;
        }
        v
    };
    let all = || z.iter().zip(&spread);
    let row = |(i, a)| {
        let mut row: Vec<f64> = all().take(i).map(|b| pair(a, b)).collect();
        row.push(1.0);
        row
    };
    all().enumerate().map(row).collect()
}

/// Go's `cholesky`: the lower factor L of c = L·Lᵀ, pulling c towards no
/// correlation at all until it has one.
fn cholesky(c: &[Vec<f64>]) -> Vec<Vec<f64>> {
    let mut shrink = 1e-6;
    loop {
        if let Some(l) = try_cholesky(c, f64::min(shrink, 1.0)) {
            return l;
        }
        if shrink >= 1.0 {
            // Not reached: with no correlation left there is a factor.
            return Vec::new();
        }
        shrink *= 10.0;
    }
}

fn try_cholesky(c: &[Vec<f64>], shrink: f64) -> Option<Vec<Vec<f64>>> {
    let mut l: Vec<Vec<f64>> = Vec::with_capacity(c.len());
    for (i, c) in c.iter().enumerate() {
        let mut row = Vec::with_capacity(i + 1);
        for (j, &v) in c.iter().enumerate() {
            let mut v = if i == j { 1.0 } else { v * (1.0 - shrink) };
            if let Some(other) = l.get(j) {
                for (a, b) in row.iter().zip(other) {
                    v -= a * b;
                }
                row.push(v / other.last().copied().unwrap_or(1.0));
                continue;
            }
            for a in &row {
                v -= a * a;
            }
            if v <= 1e-12 {
                return None;
            }
            row.push(v.sqrt());
        }
        l.push(row);
    }
    Some(l)
}
