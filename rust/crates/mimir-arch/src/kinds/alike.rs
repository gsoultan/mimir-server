// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Which rows are most like the best ones, such as the leads that look like
//! the best customers (look-alike).

use std::sync::Arc;

use mimir_data::gorand::{Pcg, Rand};
use mimir_data::text::go_quote;
use serde::{Deserialize, Serialize};

use super::cells::{auc, is_yes, table_error, yes_no};
use super::rows::{answer, answered, aside, cell, only, shares, Described};
use crate::error::{Error, Result};
use crate::learner::{go_on, ByCells, Cells, How, Learned, Learner, Watch};
use crate::module::{questions, Module};
use crate::tensors::Tensors;

/// The most best rows a model keeps to compare with.
const MOST_KEPT: usize = 5000;
/// How many of those say how near the best rows usually are to each other.
const MOST_MEASURED: usize = 1000;
/// The most rows kept aside that are scored.
const MOST_SCORED: usize = 2000;
/// How many of the nearest best rows a row is compared with.
const NEAREST: usize = 5;
/// The fewest best rows there may be.
const FEWEST: usize = 10;

/// The model's shape, as its file notes it.
#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Shape {
    features: usize,
    /// How many of the best rows are kept, and how many of their distances
    /// to each other.
    refs: usize,
    calib: usize,
    k: usize,
}

/// Says how alike a row is to the best ones, 0 to 100: the share of the
/// best that are farther from their own nearest than it is from its, so 50
/// is as alike as a typical one of them and 100 as alike as the closest.
struct LookAlike {
    mean: Vec<f32>,
    /// What evens a column out, and weighs it by how far apart the best and
    /// the others are on it.
    scale: Vec<f32>,
    best: Best,
}

/// The best rows, evened out, and how near each is to the others.
struct Best {
    width: usize,
    rows: Vec<f32>,
    /// The distances, smallest first.
    usual: Vec<f32>,
    /// How many of the nearest are compared with.
    k: usize,
}

/// The squared distance between two rows. The sums side by side are what
/// the compiler makes vector instructions of.
fn apart(a: &[f32], b: &[f32]) -> f32 {
    let ((a, a_rest), (b, b_rest)) = (a.as_chunks::<8>(), b.as_chunks::<8>());
    let mut sums = [0f32; 8];
    for (a, b) in a.iter().zip(b) {
        for ((s, a), b) in sums.iter_mut().zip(a).zip(b) {
            *s += (a - b) * (a - b);
        }
    }
    let rest: f32 = a_rest
        .iter()
        .zip(b_rest)
        .map(|(a, b)| (a - b) * (a - b))
        .sum();
    sums.iter().sum::<f32>() + rest
}

/// The mean distance from row to the k nearest of rows, leaving out the one
/// at place own.
fn nearest(row: &[f32], rows: &[f32], own: Option<usize>, k: usize) -> f32 {
    // The smallest so far, in order.
    let mut near = [f32::INFINITY; NEAREST];
    let near = near.get_mut(..k.clamp(1, NEAREST)).unwrap_or_default();
    for (i, other) in rows.chunks_exact(row.len().max(1)).enumerate() {
        if Some(i) == own {
            continue;
        }
        let mut d = apart(row, other);
        for n in near.iter_mut() {
            if d < *n {
                std::mem::swap(n, &mut d);
            }
        }
    }
    near.iter().sum::<f32>() / near.len().max(1) as f32
}

impl Best {
    /// Measures how near the best rows are to each other.
    fn new(rows: Vec<f32>, width: usize, w: &dyn Watch) -> Result<Best> {
        let n = rows.len() / width.max(1);
        let k = NEAREST.min(n.saturating_sub(1)).max(1);
        let mut usual = Vec::with_capacity(n.min(MOST_MEASURED));
        for (i, row) in rows
            .chunks_exact(width.max(1))
            .take(MOST_MEASURED)
            .enumerate()
        {
            if i % 64 == 0 {
                go_on(w)?;
            }
            usual.push(nearest(row, &rows, Some(i), k));
        }
        usual.sort_by(f32::total_cmp);
        Ok(Best {
            width,
            rows,
            usual,
            k,
        })
    }

    /// How alike the evened out row z is to them, 0 to 100.
    fn alike(&self, z: &[f32]) -> f32 {
        let d = nearest(z, &self.rows, None, self.k);
        let nearer = self.usual.partition_point(|u| *u < d);
        100.0 * (self.usual.len() - nearer) as f32 / self.usual.len().max(1) as f32
    }
}

impl Module for LookAlike {
    fn width(&self) -> usize {
        self.mean.len()
    }

    fn answers(&self) -> usize {
        1
    }

    fn run(&self, rows: &[f32], out: &mut [f32]) -> Result<()> {
        questions(self.width(), rows)?;
        let mut z = vec![0.0; self.width()];
        for (row, out) in rows.chunks_exact(self.width()).zip(out) {
            for (((z, v), m), s) in z.iter_mut().zip(row).zip(&self.mean).zip(&self.scale) {
                *z = (v - m) * s;
                if z.is_nan() {
                    *z = 0.0;
                }
            }
            *out = self.best.alike(&z);
        }
        Ok(())
    }
}

/// How each column is evened out and weighed: less mean, times scale.
struct Weighed {
    mean: Vec<f64>,
    scale: Vec<f32>,
}

impl Weighed {
    /// By how far apart the best rows and the others are on each column.
    fn of(d: &Described, best: &[bool]) -> Weighed {
        let f = d.width;
        let n = best.len();
        let np = best.iter().filter(|b| **b).count();
        let others = n - np;
        // Adds to each column's sum a number of its filled cells, over the
        // rows some says it for.
        let sums = |some: &dyn Fn(usize, usize, f64) -> f64| {
            let mut out = vec![0f64; f];
            for (i, row) in d.x.chunks_exact(f.max(1)).enumerate() {
                for (j, (sum, v)) in out.iter_mut().zip(row).enumerate() {
                    if !v.is_nan() {
                        *sum += some(i, j, f64::from(*v));
                    }
                }
            }
            out
        };
        let is_best = |i: usize| best.get(i).copied().unwrap_or(false);
        let mean = sums(&|_, _, v| v / n as f64);
        let middle = |j: usize| mean.get(j).copied().unwrap_or_default();
        let spread = sums(&|_, j, v| (v - middle(j)) * (v - middle(j)) / n as f64);
        let of_best = sums(&|i, _, v| if is_best(i) { v / np as f64 } else { 0.0 });
        let of_others = sums(&|i, _, v| if is_best(i) { 0.0 } else { v / others as f64 });
        let spread: Vec<f64> = spread
            .into_iter()
            .map(f64::sqrt)
            .map(|s| if s < 1e-9 { 1.0 } else { s })
            .collect();
        let weight: Vec<f64> = of_best
            .iter()
            .zip(&of_others)
            .zip(&spread)
            .map(|((b, o), s)| 0.1 + if others > 0 { (b - o).abs() / s } else { 0.0 })
            .collect();
        let total: f64 = weight.iter().sum();
        let scale = weight
            .iter()
            .zip(&spread)
            .map(|(w, s)| ((w * f as f64 / total).sqrt() / s) as f32)
            .collect();
        Weighed { mean, scale }
    }

    /// The rows evened out.
    fn transform(&self, x: &[f32]) -> Vec<f32> {
        x.chunks_exact(self.mean.len().max(1))
            .flat_map(|row| {
                row.iter()
                    .zip(&self.mean)
                    .zip(&self.scale)
                    .map(|((v, m), s)| {
                        if v.is_nan() {
                            0.0
                        } else {
                            ((f64::from(*v) - m) * f64::from(*s)) as f32
                        }
                    })
            })
            .collect()
    }
}

/// Learns what sets the yes rows of a yes-or-no column apart, such as best
/// customers, and scores any row, such as a lead, by how close it is to
/// them.
fn look_alike(c: &Cells, w: &dyn Watch) -> Result<Learned> {
    let ans = answer(c)?;
    if !yes_no(&c.column(ans)) {
        return table_error(format!(
            "the {} column needs yes or no: yes for your best customers, no for the others",
            go_quote(&c.target)
        ));
    }
    let (rows, best): (Vec<usize>, Vec<bool>) = c
        .rows
        .iter()
        .enumerate()
        .map(|(i, r)| (i, cell(r, ans)))
        .filter(|(_, v)| !v.is_empty())
        .map(|(i, v)| (i, is_yes(v)))
        .unzip();
    let sub = only(c, &rows);
    let d = Described::by(&sub, &sub.situation(&[ans]));
    if d.width == 0 {
        return table_error(
            "no column describes the rows; add some, like industry, size or region",
        );
    }
    let n = rows.len();
    let np = best.iter().filter(|b| **b).count();
    if np < FEWEST {
        return table_error(format!(
            "only {np} rows say yes; at least {FEWEST} best customers are needed"
        ));
    }
    let weighed = Weighed::of(&d, &best);
    let z = Described {
        x: weighed.transform(&d.x),
        columns: Vec::new(),
        width: d.width,
    };
    let is_best = |i: &usize| best.get(*i).copied().unwrap_or(false);
    let mut rng = Rand::new(Pcg::new(29, 31));
    let keep = |rng: &mut Rand, rows: &[usize]| {
        let mut rows: Vec<usize> = rows.iter().copied().filter(is_best).collect();
        if rows.len() > MOST_KEPT {
            rng.shuffle(&mut rows);
            rows.truncate(MOST_KEPT);
        }
        Best::new(z.take(&rows), z.width, w)
    };

    // Scored on rows held back from a first fit.
    let order = rng.perm(n);
    let mut accuracy = 0.0;
    if np >= 2 * FEWEST && n - np >= FEWEST {
        let (held, train) = aside(&order, 5);
        let first = keep(&mut rng, train)?;
        let mut score = Vec::with_capacity(held.len().min(MOST_SCORED));
        for (h, &i) in held.iter().take(MOST_SCORED).enumerate() {
            if h % 64 == 0 {
                go_on(w)?;
            }
            score.push(f64::from(first.alike(z.row(i))));
        }
        let pos: Vec<bool> = held.iter().take(MOST_SCORED).map(is_best).collect();
        accuracy = auc(&score, &pos);
    }
    w.progress(1, 2);
    let all: Vec<usize> = (0..n).collect();
    let last = keep(&mut rng, &all)?;
    w.progress(2, 2);
    let mean = weighed.mean.iter().map(|m| *m as f32).collect();
    Ok(Learned {
        model: save(&last, mean, weighed.scale)?,
        columns: d.columns,
        labels: vec!["how alike, 0 to 100".into()],
        accuracy,
        ..Learned::default()
    })
}

fn save(best: &Best, mean: Vec<f32>, scale: Vec<f32>) -> Result<Tensors> {
    let shape = Shape {
        features: best.width,
        refs: best.rows.len() / best.width.max(1),
        calib: best.usual.len(),
        k: best.k,
    };
    let mut t = Tensors::new();
    t.put_floats("Mean", &[1, shape.features], &mean);
    t.put_floats("Scale", &[1, shape.features], &scale);
    t.put_floats("Refs", &[shape.refs, shape.features], &best.rows);
    t.put_floats("Calib", &[1, shape.calib], &best.usual);
    Ok(t.with_shape(serde_json::to_string(&shape)?))
}

fn open(shape: &str, t: &Tensors) -> Result<Arc<dyn Module>> {
    let s: Shape = serde_json::from_str(shape)
        .map_err(|e| Error::Weights(format!("a look-alike model's shape: {e}")))?;
    let size = s.refs.checked_mul(s.features);
    let (Some(size), 1..=NEAREST) = (size.filter(|n| *n > 0), s.k) else {
        return Err(Error::Weights("a look-alike model of no rows".into()));
    };
    if s.calib == 0 || s.k > s.refs {
        return Err(Error::Weights("a look-alike model of too few rows".into()));
    }
    let mut usual = t.floats_of("Calib", s.calib)?;
    usual.sort_by(f32::total_cmp);
    Ok(Arc::new(LookAlike {
        mean: t.floats_of("Mean", s.features)?,
        scale: t.floats_of("Scale", s.features)?,
        best: Best {
            width: s.features,
            rows: t.floats_of("Refs", size)?,
            usual,
            k: s.k,
        },
    }))
}

pub static LOOK_ALIKE: Learner = Learner {
    how: How::Cells(ByCells {
        learn: look_alike,
        makes: |c| answered(c, |v| !v.is_empty()),
        keeps: shares,
    }),
    build: open,
    merge: None,
    holds_back: false,
};
