// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The numbers behind a model's pictures, apart from any one kind (Go's
//! internal/picture): the plane rows spread most on, and a grouping's
//! summary.

use mimir_data::gorand::{Pcg, Rand};
use mimir_data::schema::{Column, CATEGORY, NUMBER, YES_NO};
use serde_json::{json, Map, Value};

/// How many steps a group's silhouettes are counted in.
const FIT_STEPS: usize = 20;
/// How many rows the map draws at most.
const MAP_POINTS: usize = 400;
/// How far, in standard deviations, a group's average must lie from
/// everyone's for the column to count as setting it apart.
const MIN_TRAIT: f64 = 0.25;
/// How many traits a group lists at most.
const TRAITS: usize = 4;

/// The dot product of a and b.
pub fn dot(a: &[f64], b: &[f64]) -> f64 {
    a.iter().zip(b).map(|(a, b)| a * b).sum()
}

fn axpy(a: f64, x: &[f64], y: &mut [f64]) {
    for (y, x) in y.iter_mut().zip(x) {
        *y += a * x;
    }
}

fn normalize(v: &mut [f64]) -> bool {
    let n = dot(v, v).sqrt();
    if n == 0.0 || n.is_nan() {
        return false;
    }
    v.iter_mut().for_each(|v| *v /= n);
    true
}

/// The two directions along which rows spread the most.
#[derive(Clone, Debug, PartialEq)]
pub struct Plane {
    pub across: Vec<f64>,
    pub up: Vec<f64>,
    /// The share of all the spread the two keep, 0 to 1; 0 when the rows
    /// don't spread at all.
    pub kept: f64,
}

impl Plane {
    /// Finds the plane of the rows of z, of d numbers each, every column
    /// centred on 0: their first two principal components. A row's place
    /// is its [`dot`] with each.
    pub fn of(z: &[f64], d: usize, rng: &mut Rand) -> Plane {
        let total = dot(z, z);
        let (across, l1) = top_direction(z, d, None, rng);
        let (up, l2) = top_direction(z, d, Some(&across), rng);
        let kept = if total > 0.0 {
            ((l1 + l2) / total).clamp(0.0, 1.0)
        } else {
            0.0
        };
        Plane { across, up, kept }
    }
}

/// The direction along which the rows of z spread the most, other than
/// along not, by power iteration, and the spread along it.
fn top_direction(z: &[f64], d: usize, not: Option<&[f64]>, rng: &mut Rand) -> (Vec<f64>, f64) {
    let mut v: Vec<f64> = (0..d).map(|_| rng.float64() - 0.5).collect();
    let mut l = 0.0;
    for _ in 0..100 {
        if let Some(not) = not {
            axpy(-dot(&v, not), not, &mut v);
        }
        if !normalize(&mut v) {
            return (v, 0.0);
        }
        let mut w = vec![0.0; d];
        for row in z.chunks_exact(d.max(1)) {
            axpy(dot(row, &v), row, &mut w);
        }
        let next = dot(&w, &w).sqrt();
        v = w;
        let done = (next - l).abs() <= 1e-9 * next.max(1.0);
        l = next;
        if done {
            break;
        }
    }
    if let Some(not) = not {
        axpy(-dot(&v, not), not, &mut v);
    }
    normalize(&mut v);
    // Point it the same way every time: its largest part positive.
    let big = v
        .iter()
        .fold(0.0f64, |big, &v| if v.abs() > big.abs() { v } else { big });
    if big < 0.0 {
        v.iter_mut().for_each(|v| *v = -*v);
    }
    (v, l)
}

/// How well the best grouping into `k` groups fit, and how it was found:
/// "k-means" or "ward".
#[derive(Clone, Debug, PartialEq)]
pub struct Fit {
    pub k: usize,
    /// The mean silhouette: how much nearer each row is to its own group
    /// than to the next nearest, from -1 to 1.
    pub score: f64,
    pub method: &'static str,
}

/// What a column's values are in a group and everywhere.
#[derive(Clone, Debug, PartialEq)]
struct Trait {
    column: String,
    kind: String,
    value: String,
    group: f64,
    all: f64,
    z: f64,
}

/// What a grouping is summed up from.
pub struct Grouped<'a> {
    /// The rows as the columns encode them, and the same standardized.
    pub x: &'a [f32],
    pub z: &'a [f32],
    /// How many numbers a row has.
    pub width: usize,
    /// Each row's group, of this many.
    pub labels: &'a [usize],
    pub groups: usize,
    pub columns: &'a [Column],
    pub names: &'a [String],
    /// Each number of groups tried, and the one picked; `forced` when it
    /// was set when teaching.
    pub fits: &'a [Fit],
    pub chosen: usize,
    pub forced: bool,
}

fn at<T: Copy + Default>(v: &[T], i: usize) -> T {
    v.get(i).copied().unwrap_or_default()
}

fn bump<T: std::ops::AddAssign>(v: &mut [T], i: usize, by: T) {
    if let Some(v) = v.get_mut(i) {
        *v += by;
    }
}

impl Grouped<'_> {
    /// Sums a grouping up as the run's report keeps it (Go's `Describe`).
    /// The silhouettes and the map come from a sample small enough to
    /// compare every pair of its rows quickly; the rows, averages and
    /// traits from every row.
    pub fn describe(&self) -> Value {
        let (n, f, k) = (self.labels.len(), self.width, self.groups);
        let mut out = Map::new();
        out.insert("rows".into(), json!(n));
        let fits: Vec<Value> = self
            .fits
            .iter()
            .map(|f| json!({"k": f.k, "score": f.score, "method": f.method}))
            .collect();
        out.insert("fits".into(), json!(fits));
        out.insert("chosen".into(), json!(self.chosen));
        if self.forced {
            out.insert("forced".into(), json!(true));
        }
        if n == 0 || f == 0 || k == 0 {
            out.insert("groups".into(), json!([]));
            out.insert("points".into(), json!([]));
            out.insert("kept".into(), json!(0));
            return Value::Object(out);
        }
        // Averages per group, as encoded and standardized, and everywhere.
        let (mut raw, mut std) = (vec![0.0; k * f], vec![0.0; k * f]);
        let (mut all, mut rows) = (vec![0.0; f], vec![0usize; k]);
        let each = self.x.chunks_exact(f).zip(self.z.chunks_exact(f));
        for (&a, (x, z)) in self.labels.iter().zip(each) {
            bump(&mut rows, a, 1);
            for (j, (&x, &z)) in x.iter().zip(z).enumerate() {
                bump(&mut raw, a * f + j, f64::from(x));
                bump(&mut std, a * f + j, f64::from(z));
                bump(&mut all, j, f64::from(x));
            }
        }
        all.iter_mut().for_each(|v| *v /= n as f64);
        for sums in [&mut raw, &mut std] {
            for (sums, &rows) in sums.chunks_exact_mut(f).zip(&rows) {
                sums.iter_mut().for_each(|v| *v /= rows.max(1) as f64);
            }
        }

        // The sample: fewer rows the more numbers each holds, so comparing
        // every pair stays at about 300 million steps.
        let mut rng = Rand::new(Pcg::new(3, 5));
        let s = ((3e8 / f as f64).sqrt() as usize).clamp(200, 1500).min(n);
        let order = rng.perm(n);
        let sample = few_of_each(&order, s, s, k, |i| at(self.labels, i));
        let mut zs = Vec::with_capacity(sample.len() * f);
        for &i in &sample {
            let row = self.z.get(i * f..(i + 1) * f).unwrap_or_default();
            zs.extend(row.iter().map(|&v| f64::from(v)));
        }
        let of: Vec<usize> = sample.iter().map(|&i| at(self.labels, i)).collect();
        let fit = silhouettes(&zs, f, &of, k);
        let (mut sum, mut count) = (vec![0.0; k], vec![0usize; k]);
        let mut bins = vec![vec![0i64; FIT_STEPS]; k];
        for (&a, &v) in of.iter().zip(&fit) {
            bump(&mut sum, a, v);
            bump(&mut count, a, 1);
            let bin = ((v + 1.0) / 2.0 * FIT_STEPS as f64).max(0.0) as usize;
            if let Some(bins) = bins.get_mut(a) {
                bump(bins, bin.min(FIT_STEPS - 1), 1);
            }
        }
        let groups: Vec<Value> = (0..k)
            .map(|a| {
                let part = |v: &[f64]| v.get(a * f..(a + 1) * f).unwrap_or_default().to_vec();
                let traits = traits(&part(&raw), &part(&std), &all, self.columns);
                let mut g = Map::new();
                g.insert(
                    "name".into(),
                    json!(self.names.get(a).map_or("", String::as_str)),
                );
                g.insert("rows".into(), json!(at(&rows, a)));
                g.insert(
                    "fit".into(),
                    json!(at(&sum, a) / at(&count, a).max(1) as f64),
                );
                g.insert("fit_bins".into(), json!(bins.get(a)));
                if !traits.is_empty() {
                    g.insert("traits".into(), json!(traits));
                }
                Value::Object(g)
            })
            .collect();
        out.insert("groups".into(), json!(groups));

        // The map: the sample's plane, drawing a few of every group first.
        let plane = Plane::of(&zs, f, &mut rng);
        let order = rng.perm(sample.len());
        let drawn = few_of_each(&order, MAP_POINTS, MAP_POINTS.min(sample.len()), k, |r| {
            at(&of, r)
        });
        let points: Vec<Value> = drawn
            .iter()
            .map(|&r| {
                let row = zs.get(r * f..(r + 1) * f).unwrap_or_default();
                json!({
                    "x": dot(row, &plane.across) as f32,
                    "y": dot(row, &plane.up) as f32,
                    "group": at(&of, r),
                    "fit": at(&fit, r) as f32,
                })
            })
            .collect();
        out.insert("points".into(), json!(points));
        out.insert("kept".into(), json!(plane.kept));
        Value::Object(out)
    }
}

/// Picks most of order, a few of every one of k groups first, so a small
/// group still shows, and sorts them.
fn few_of_each(
    order: &[usize],
    share: usize,
    most: usize,
    k: usize,
    group: impl Fn(usize) -> usize,
) -> Vec<usize> {
    let share = share / (2 * k.max(1));
    let mut taken = vec![0usize; k];
    let (mut first, rest): (Vec<usize>, Vec<usize>) = order.iter().partition(|&&i| {
        let some = at(&taken, group(i)) < share;
        if some {
            bump(&mut taken, group(i), 1);
        }
        some
    });
    let more = most.saturating_sub(first.len());
    first.extend(rest.into_iter().take(more));
    first.sort_unstable();
    first
}

/// Each row's silhouette: how much nearer it is to the rest of its own
/// group than to the nearest other, from -1 to 1; 0 for a row alone in its
/// group.
fn silhouettes(z: &[f64], f: usize, of: &[usize], k: usize) -> Vec<f64> {
    let mut count = vec![0usize; k];
    for &a in of {
        bump(&mut count, a, 1);
    }
    let mut sum = vec![0.0; k];
    let rows = || z.chunks_exact(f.max(1)).zip(of);
    rows()
        .enumerate()
        .map(|(r, (a, &own))| {
            if at(&count, own) <= 1 {
                return 0.0;
            }
            sum.fill(0.0);
            for (q, (b, &group)) in rows().enumerate() {
                if q != r {
                    let d: f64 = a.iter().zip(b).map(|(a, b)| (a - b) * (a - b)).sum();
                    bump(&mut sum, group, d.sqrt());
                }
            }
            let inside = at(&sum, own) / (at(&count, own) - 1) as f64;
            let near = sum
                .iter()
                .zip(&count)
                .enumerate()
                .filter(|(c, (_, &n))| *c != own && n > 0)
                .map(|(_, (s, &n))| s / n as f64)
                .fold(f64::INFINITY, f64::min);
            let most = inside.max(near);
            if near.is_infinite() || most == 0.0 {
                0.0
            } else {
                (near - inside) / most
            }
        })
        .collect()
}

/// The columns that set a group apart, from its averages as encoded (raw)
/// and standardized (std), and everyone's (all).
fn traits(raw: &[f64], std: &[f64], all: &[f64], cols: &[Column]) -> Vec<Value> {
    let mut out: Vec<Trait> = Vec::new();
    let mut from = 0;
    for c in cols {
        let mut add = |i: usize, value: String| {
            out.push(Trait {
                column: c.name.clone(),
                kind: c.kind.clone(),
                value,
                group: at(raw, i),
                all: at(all, i),
                z: at(std, i),
            });
        };
        let w = c.width();
        match c.kind.as_str() {
            NUMBER | YES_NO => add(from, String::new()),
            CATEGORY if w > 0 => {
                // The value the group holds most more often than everyone,
                // or, when none stands out that way, the one it holds
                // least.
                let z = |v: usize| at(std, from + v);
                let mut best = (1..w).fold(0, |b, v| if z(v) > z(b) { v } else { b });
                if z(best) < MIN_TRAIT {
                    best = (0..w).fold(best, |b, v| if z(v) < z(b) { v } else { b });
                }
                add(from + best, c.values.get(best).cloned().unwrap_or_default());
            }
            _ => {}
        }
        from += w;
    }
    out.retain(|t| t.z.abs() >= MIN_TRAIT);
    out.sort_by(|a, b| b.z.abs().total_cmp(&a.z.abs()));
    out.truncate(TRAITS);
    out.into_iter()
        .map(|t| {
            let mut m = Map::new();
            m.insert("column".into(), json!(t.column));
            m.insert("kind".into(), json!(t.kind));
            if !t.value.is_empty() {
                m.insert("value".into(), json!(t.value));
            }
            m.insert("group".into(), json!(t.group));
            m.insert("all".into(), json!(t.all));
            m.insert("z".into(), json!(t.z));
            Value::Object(m)
        })
        .collect()
}
