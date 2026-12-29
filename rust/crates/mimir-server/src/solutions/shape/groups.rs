// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Rows sorted into groups of alike ones by their numbers, with k-means:
//! the same rows always give the same groups, and the ones the Go server
//! gave.

use std::sync::Arc;

use mimir_data::gorand::{Pcg, Rand};
use serde_json::{json, Map, Value};

use super::cells::{json_number, number, round_to, Cells, Ticks};
use super::held::{By, Held};
use super::ready::{Checking, Columns};
use super::{stream, Reader, Shaped};

const GROUP: &str = "Group";

/// Go's `maxGroups`.
const MAX_GROUPS: i32 = 12;

/// Rounds of k-means at most.
const ROUNDS: usize = 50;

pub struct Groups {
    count: usize,
    using: Vec<usize>,
}

/// The rows' numbers: a row's `d` of them after each other.
struct Numbers {
    d: usize,
    of: Vec<f64>,
    mean: Vec<f64>,
    /// How far they lie from the mean; 1 when they are all the same.
    spread: Vec<f64>,
}

impl Groups {
    pub fn new(c: &Checking<'_>) -> Result<Groups, String> {
        let count = if c.r.count == 0 { 3 } else { c.r.count };
        if !(2..=MAX_GROUPS).contains(&count) {
            return Err(format!("Make between 2 and {MAX_GROUPS} groups"));
        }
        if c.r.using.is_empty() {
            return Err("Pick the numbers that sort rows into groups".into());
        }
        let mut using = Vec::new();
        for u in &c.r.using {
            let i = c.find.need(u, "to group by")?;
            if !using.contains(&i) {
                using.push(i);
            }
        }
        Ok(Groups {
            count: usize::try_from(count).unwrap_or(3),
            using,
        })
    }

    /// Reads the rows' numbers; a blank is the average.
    #[allow(clippy::cast_precision_loss)]
    fn numbers(
        &self,
        cols: &Columns,
        rows: &[Held],
        ticks: &mut Ticks<'_>,
    ) -> Result<Numbers, String> {
        let d = self.using.len();
        let mut of = Vec::with_capacity(rows.len() * d);
        let (mut mean, mut seen) = (vec![0.0; d], vec![0_usize; d]);
        for h in rows {
            ticks.tick(1)?;
            for ((c, mean), seen) in self.using.iter().zip(&mut mean).zip(&mut seen) {
                let v = number(h.row.cell(Some(*c)));
                if let Some(v) = v {
                    *mean += v;
                    *seen += 1;
                }
                of.push(v.unwrap_or(f64::NAN));
            }
        }
        for ((c, mean), seen) in self.using.iter().zip(&mut mean).zip(seen) {
            if seen == 0 {
                return Err(format!("{} has no numbers to group by", cols.name(*c)));
            }
            *mean /= seen as f64;
        }
        let mut spread = vec![0.0; d];
        for row in of.chunks_mut(d) {
            for ((v, mean), spread) in row.iter_mut().zip(&mean).zip(&mut spread) {
                if v.is_nan() {
                    *v = *mean;
                }
                *spread += (*v - mean) * (*v - mean);
            }
        }
        for s in &mut spread {
            *s = (*s / rows.len() as f64).sqrt();
            if *s == 0.0 {
                *s = 1.0;
            }
        }
        Ok(Numbers {
            d,
            of,
            mean,
            spread,
        })
    }

    pub fn apply<'a>(&self, cols: &Columns, mut next: Reader<'a>) -> Result<Shaped<'a>, String> {
        let any = By {
            col: None,
            ascending: false,
        };
        let rows = any.hold(&mut next, "grouping", |_| true)?;
        let k = self.count;
        if rows.len() < k {
            return Err(format!("Making {k} groups needs at least {k} rows"));
        }
        let numbers = self.numbers(cols, &rows, &mut next.ticks)?;
        // Scaled, so that each number counts the same.
        let mut points = Vec::with_capacity(numbers.of.len());
        for row in numbers.of.chunks(numbers.d) {
            let scale = row.iter().zip(&numbers.mean).zip(&numbers.spread);
            points.extend(scale.map(|((v, mean), spread)| (v - mean) / spread));
        }
        let of = kmeans(&points, numbers.d, k, &mut next.ticks)?;
        drop(points);
        // Groups are numbered biggest first.
        let mut size = vec![0_usize; k];
        for g in &of {
            if let Some(n) = size.get_mut(*g) {
                *n += 1;
            }
        }
        let mut order: Vec<usize> = (0..k).collect();
        order.sort_by_key(|g| std::cmp::Reverse(size.get(*g)));
        let mut place = vec![0; k];
        for (n, g) in order.iter().enumerate() {
            if let Some(p) = place.get_mut(*g) {
                *p = n;
            }
        }
        let notes = self.notes(cols, &numbers, &of, &size, &order);
        let mut rows: Vec<(usize, Held)> = of
            .iter()
            .map(|g| place.get(*g).copied().unwrap_or(0))
            .zip(rows)
            .collect();
        rows.sort_by_key(|(group, _)| *group);
        let keep = Arc::clone(&cols.keep);
        let rows = rows
            .into_iter()
            .map(move |(group, h)| keep.after([name(group)], h));
        Ok(Shaped {
            header: cols.header(&[GROUP]),
            rows: stream(rows),
            key: cols.kept_key(1),
            notes: Some(json!({ "groups": notes })),
        })
    }

    /// What people read of each group, biggest first: its size, averages,
    /// and what is high or low in it.
    #[allow(clippy::cast_precision_loss)]
    fn notes(
        &self,
        cols: &Columns,
        numbers: &Numbers,
        of: &[usize],
        size: &[usize],
        order: &[usize],
    ) -> Vec<Value> {
        let d = numbers.d;
        let mut sums = vec![0.0; size.len() * d];
        for (row, g) in numbers.of.chunks(d).zip(of) {
            for (sum, v) in sums.iter_mut().skip(g * d).zip(row) {
                *sum += v;
            }
        }
        let note = |(n, g): (usize, &usize)| {
            let rows = size.get(*g).copied().unwrap_or(0);
            let mut averages = Map::new();
            let mut about = Vec::new();
            let scale = numbers.mean.iter().zip(&numbers.spread);
            let sums = sums.iter().skip(g * d).zip(scale).zip(&self.using);
            for ((sum, (mean, spread)), col) in sums.filter(|_| rows > 0) {
                let avg = sum / rows as f64;
                let col = cols.name(*col);
                averages.insert(col.into(), json_number(round_to(avg, 100.0)));
                let z = (avg - mean) / spread;
                if z >= 0.5 {
                    about.push(format!("high {col}"));
                } else if z <= -0.5 {
                    about.push(format!("low {col}"));
                }
            }
            let about = if about.is_empty() {
                "about average".to_owned()
            } else {
                about.join(", ")
            };
            json!({"name": name(n), "rows": rows, "averages": averages, "about": about})
        };
        order.iter().enumerate().map(note).collect()
    }
}

/// What a group is called, by its place.
fn name(place: usize) -> String {
    format!("{GROUP} {}", place + 1)
}

/// The squared distance between two points.
fn apart(a: &[f64], b: &[f64]) -> f64 {
    a.iter().zip(b).fold(0.0, |s, (a, b)| s + (a - b) * (a - b))
}

/// Sorts `points`, each `d` numbers long, into `k` groups, the same way
/// each time: k-means++ from a fixed seed, then rounds until nothing
/// changes. Go's `kmeans`, drawing its random numbers in the same order.
#[allow(clippy::cast_precision_loss)]
fn kmeans(points: &[f64], d: usize, k: usize, ticks: &mut Ticks<'_>) -> Result<Vec<usize>, String> {
    let n = points.len() / d;
    let point = |i: usize| points.get(i * d..i * d + d).unwrap_or(&[]);
    let mut rng = Rand::new(Pcg::new(1, 2));
    let mut centres: Vec<Vec<f64>> = vec![point(rng.int_n(n)).to_vec()];
    // How far each point is from the nearest centre so far.
    let mut near = vec![f64::INFINITY; n];
    while centres.len() < k {
        let mut total = 0.0;
        if let Some(last) = centres.last() {
            for (near, p) in near.iter_mut().zip(points.chunks(d)) {
                ticks.tick(1)?;
                *near = near.min(apart(p, last));
                total += *near;
            }
        }
        if total == 0.0 {
            centres.push(point(rng.int_n(n)).to_vec());
            continue;
        }
        let mut pick = rng.float64() * total;
        let at = near.iter().position(|near| {
            pick -= near;
            pick <= 0.0
        });
        centres.push(point(at.unwrap_or(n - 1)).to_vec());
    }
    let mut of = vec![0; n];
    for round in 0..ROUNDS {
        let mut changed = false;
        for (p, of) in points.chunks(d).zip(&mut of) {
            ticks.tick(1)?;
            let (mut best, mut least) = (0, f64::INFINITY);
            for (g, c) in centres.iter().enumerate() {
                let far = apart(p, c);
                if far < least {
                    (best, least) = (g, far);
                }
            }
            changed |= *of != best;
            *of = best;
        }
        if round > 0 && !changed {
            break;
        }
        let mut count = vec![0_usize; k];
        for c in &mut centres {
            c.fill(0.0);
        }
        for (p, g) in points.chunks(d).zip(&of) {
            if let (Some(c), Some(count)) = (centres.get_mut(*g), count.get_mut(*g)) {
                *count += 1;
                for (c, v) in c.iter_mut().zip(p) {
                    *c += v;
                }
            }
        }
        for (c, count) in centres.iter_mut().zip(count) {
            if count == 0 {
                c.clear();
                c.extend_from_slice(point(rng.int_n(n)));
                continue;
            }
            for c in c {
                *c /= count as f64;
            }
        }
    }
    Ok(of)
}
