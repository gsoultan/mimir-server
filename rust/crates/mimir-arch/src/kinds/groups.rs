// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Kinds nobody has to tell the answers: groups of similar rows, and rows
//! unlike the rest.

use std::cmp::Ordering;
use std::sync::Arc;

use ferrostat::linalg::Matrix;
use ferrostat::metrics::silhouette_score;
use ferrostat::ml::{AgglomerativeClustering, IsolationForest, KMeans, Merge, Predict};
use ferrostat::random::Rng;
use mimir_data::gorand::{Pcg, Rand};
use mimir_data::schema::{self, Column, CATEGORY, TEXT, YES_NO};
use serde::{Deserialize, Serialize};

use super::cells::table_error;
use super::fitted::{keep, table, Scaler};
use crate::error::{Error, Result};
use crate::learner::{
    go_on, matrix, tended, ByCells, Cells, How, Keeps, Learned, Learner, Makes, Watch,
};
use crate::module::{questions, Module};
use crate::picture::{Fit, Grouped};
use crate::tensors::Tensors;

/// The most groups tried.
const MOST_GROUPS: usize = 8;
/// The most rows groups also tries Ward's hierarchy on, which compares
/// every pair of them.
const WARD_ROWS: usize = 4000;
/// How many starts k-means has, of which the best is kept.
const STARTS: usize = 4;
/// The most rows a silhouette is scored on; more are sampled.
const SCORED_ROWS: usize = 5000;
/// The rows the local outlier factor keeps, since it compares every row
/// with every other, when learning and when asked.
const LOCAL_ROWS: usize = 5000;
/// How many trees an isolation forest has.
const ISOLATION_TREES: usize = 200;

/// The shape of a grouping, as the file notes it.
#[derive(Serialize, Deserialize)]
struct GroupsShape {
    #[serde(rename = "Features")]
    features: usize,
    #[serde(rename = "K")]
    k: usize,
}

/// A grouping: the middle of each group, in evened-out numbers.
struct Means {
    centers: Vec<f32>,
    labels: Vec<usize>,
    k: usize,
}

/// The squared distance between two rows, as mimir measures it.
fn apart(a: &[f32], b: &[f32]) -> f64 {
    a.iter()
        .zip(b)
        .map(|(a, b)| f64::from(a - b))
        .map(|d| d * d)
        .sum()
}

/// Which of the centers each row is nearest.
fn nearest(z: &[f32], centers: &[f32], width: usize) -> Vec<usize> {
    z.chunks_exact(width.max(1))
        .map(|row| {
            let mut best = (0, f64::INFINITY);
            for (a, c) in centers.chunks_exact(width.max(1)).enumerate() {
                let d = apart(row, c);
                if d < best.1 {
                    best = (a, d);
                }
            }
            best.0
        })
        .collect()
}

/// The groups the hierarchy makes when cut into k, numbered by their first
/// row.
fn cut(merges: &[Merge], k: usize) -> Vec<usize> {
    let n = merges.len() + 1;
    let k = k.clamp(1, n);
    // The cluster that merge i makes is n + i.
    let mut parent: Vec<usize> = (0..2 * n).collect();
    fn find(parent: &mut [usize], mut i: usize) -> usize {
        while let Some(&p) = parent.get(i) {
            if p == i {
                break;
            }
            let up = parent.get(p).copied().unwrap_or(p);
            if let Some(at) = parent.get_mut(i) {
                *at = up;
            }
            i = up;
        }
        i
    }
    for (i, m) in merges.iter().take(n - k).enumerate() {
        for side in [m.a, m.b] {
            let root = find(&mut parent, side);
            if let Some(p) = parent.get_mut(root) {
                *p = n + i;
            }
        }
    }
    let mut names: Vec<Option<usize>> = vec![None; 2 * n];
    let mut next = 0;
    (0..n)
        .map(|i| {
            let root = find(&mut parent, i);
            match names.get_mut(root) {
                Some(Some(g)) => *g,
                Some(name) => {
                    *name = Some(next);
                    next += 1;
                    next - 1
                }
                None => 0,
            }
        })
        .collect()
}

/// The middle of each group's rows.
fn centers(z: &[f32], width: usize, labels: &[usize], k: usize) -> Vec<f32> {
    let mut sum = vec![0.0f64; k * width];
    let mut count = vec![0usize; k];
    for (row, &g) in z.chunks_exact(width.max(1)).zip(labels) {
        if let Some(n) = count.get_mut(g) {
            *n += 1;
        }
        for (s, v) in sum.iter_mut().skip(g * width).zip(row) {
            *s += f64::from(*v);
        }
    }
    sum.chunks_exact(width.max(1))
        .zip(&count)
        .flat_map(|(s, &n)| s.iter().map(move |v| (v / n.max(1) as f64) as f32))
        .collect()
}

/// How well rows sit in their groups: how much nearer each is to its own
/// than to the next, from -1 to 1. Over [`SCORED_ROWS`] rows, a sample is
/// scored.
fn sits(z: &[f32], width: usize, labels: &[usize]) -> Result<f64> {
    let score = |x: &Matrix, labels: &[usize]| {
        let first = labels.first().copied().unwrap_or(0);
        if labels.iter().all(|&l| l == first) {
            return Ok(0.0);
        }
        Ok(silhouette_score(x, labels)?)
    };
    if labels.len() <= SCORED_ROWS {
        return score(&matrix(z, width)?, labels);
    }
    let mut idx: Vec<usize> = (0..labels.len()).collect();
    Rand::new(Pcg::new(1, 0x0073_696c)).shuffle(&mut idx);
    idx.truncate(SCORED_ROWS);
    let some: Vec<f32> = idx
        .iter()
        .filter_map(|&i| z.get(i * width..(i + 1) * width))
        .flatten()
        .copied()
        .collect();
    let mut picked: Vec<usize> = idx.iter().filter_map(|&i| labels.get(i).copied()).collect();
    // Numbered without gaps, as a small group may have no row in the
    // sample.
    let mut used = picked.clone();
    used.sort_unstable();
    used.dedup();
    for l in &mut picked {
        *l = used.binary_search(l).unwrap_or(0);
    }
    score(&matrix(&some, width)?, &picked)
}

/// Finds groups of similar rows by k-means and, on small tables, Ward's
/// hierarchy, and picks the number of groups, 2 to 8, and the grouping
/// whose rows sit best in them.
fn groups(c: &Cells, w: &dyn Watch) -> Result<Learned> {
    let (cols, x) = c.encode(&c.all());
    let width: usize = cols.iter().map(Column::width).sum();
    let n = c.rows.len();
    if width == 0 {
        return table_error("no column holds numbers, categories or text to group by");
    }
    let most = MOST_GROUPS.min(n.saturating_sub(1));
    if most < 2 {
        return table_error("at least 3 rows are needed to find groups");
    }
    if c.groups > most {
        return table_error(format!(
            "{} groups need at least {} rows; there are {n}",
            c.groups,
            c.groups + 1
        ));
    }
    let scaler = Scaler::fit(&x, width);
    let z = scaler.transform(&x);
    let rows = matrix(&z, width)?;
    let ward = n <= WARD_ROWS;
    let steps = (most - 1) * if ward { 2 } else { 1 };
    // The best grouping of each number of groups, and how it was found.
    let mut found: Vec<(Means, Fit)> = Vec::with_capacity(most - 1);
    let mut rng = Rng::seed_from_u64(1);
    for k in 2..=most {
        go_on(w)?;
        let m = KMeans::new(k).n_init(STARTS).fit(&rows, &mut rng)?;
        let centers: Vec<f32> = m.centroids.as_slice().iter().map(|&v| v as f32).collect();
        let labels = m.predict(&rows)?;
        let score = sits(&z, width, &labels)?;
        let method = "k-means";
        found.push((Means { centers, labels, k }, Fit { k, score, method }));
        w.progress(k - 1, steps);
    }
    if ward {
        // Ward's hierarchy, built once and cut at each number of groups,
        // finds groups of uneven size that k-means splits or merges.
        go_on(w)?;
        let tree = AgglomerativeClustering::new(2).fit(&rows)?;
        for (k, best) in (2..).zip(&mut found) {
            go_on(w)?;
            let centers = centers(&z, width, &cut(tree.merges(), k), k);
            let labels = nearest(&z, &centers, width);
            let score = sits(&z, width, &labels)?;
            if score > best.1.score {
                let method = "ward";
                *best = (Means { centers, labels, k }, Fit { k, score, method });
            }
            w.progress(most - 1 + k - 1, steps);
        }
    }
    let forced = c.groups >= 2;
    let at = if forced {
        c.groups - 2
    } else {
        let mut at = 0;
        let mut best = f64::NEG_INFINITY;
        for (i, (_, f)) in found.iter().enumerate() {
            if f.score > best {
                (at, best) = (i, f.score);
            }
        }
        at
    };
    let fits: Vec<Fit> = found.iter().map(|(_, f)| f.clone()).collect();
    let Some((best, _)) = found.into_iter().nth(at) else {
        return table_error("at least 3 rows are needed to find groups");
    };
    let names = group_names(&best, &cols);
    let picture = Grouped {
        x: &x,
        z: &z,
        width,
        labels: &best.labels,
        groups: best.k,
        columns: &cols,
        names: &names,
        fits: &fits,
        chosen: best.k,
        forced,
    }
    .describe();
    let shape = GroupsShape {
        features: width,
        k: best.k,
    };
    let mut t = Tensors::new();
    put_scale(&mut t, &scaler);
    t.put_floats("Center", &[best.k, width], &best.centers);
    t.put_floats("Prec", &[best.k, width], &vec![1.0; best.k * width]);
    t.put_floats("Bias", &[1, best.k], &vec![0.0; best.k]);
    let mut report = serde_json::Map::new();
    report.insert("groups".into(), picture);
    Ok(Learned {
        model: t.with_shape(serde_json::to_string(&shape)?),
        columns: cols,
        labels: names,
        report,
        ..Learned::default()
    })
}

/// Notes how rows are evened out: less Mean, times Scale, which is 0 for a
/// column that never changes.
fn put_scale(t: &mut Tensors, s: &Scaler) {
    let width = s.mean.len();
    let scale: Vec<f32> = s
        .std
        .iter()
        .map(|&s| if s == 0.0 { 0.0 } else { 1.0 / s })
        .collect();
    t.put_floats("Mean", &[1, width], &s.mean);
    t.put_floats("Scale", &[1, width], &scale);
}

/// Names each group after what sets it apart most: "Group 2: high temp_c".
/// When two groups would share a name, each adds its next words until they
/// differ, at most three: "Group 1: region north, high spend" and "Group
/// 3: region north, low spend".
fn group_names(m: &Means, cols: &[Column]) -> Vec<String> {
    let features = schema::features(cols);
    let of: Vec<(usize, &str)> = cols
        .iter()
        .enumerate()
        .flat_map(|(i, c)| std::iter::repeat_n((i, c.kind.as_str()), c.width()))
        .collect();
    let words: Vec<Vec<String>> = m
        .centers
        .chunks_exact(features.len().max(1))
        .map(|center| trait_words(center, &features, &of))
        .collect();
    let mut used: Vec<usize> = words.iter().map(|w| w.len().min(1)).collect();
    let said = |a: usize, used: &[usize]| -> Option<&[String]> {
        words.get(a)?.get(..used.get(a).copied()?)
    };
    for _ in 0..2 {
        let clash: Vec<bool> = (0..words.len())
            .map(|a| {
                let mine = said(a, &used).unwrap_or_default();
                !mine.is_empty() && (0..words.len()).any(|b| b != a && said(b, &used) == Some(mine))
            })
            .collect();
        let mut grew = false;
        for ((u, w), clash) in used.iter_mut().zip(&words).zip(clash) {
            if clash && *u < w.len().min(3) {
                *u += 1;
                grew = true;
            }
        }
        if !grew {
            break;
        }
    }
    (0..words.len())
        .map(|a| match said(a, &used) {
            Some(w) if !w.is_empty() => format!("Group {}: {}", a + 1, w.join(", ")),
            _ => format!("Group {}", a + 1),
        })
        .collect()
}

/// Puts a group's middle into words, the column furthest from the average
/// first, one word per column, leaving out text and numbers under a
/// quarter of a spread away. `of` is the column each number comes from,
/// and its kind. A category is named by the value the group holds more
/// often than everyone ("region north") and only by one it holds less
/// often ("not region north") when none stands out.
fn trait_words(center: &[f32], features: &[String], of: &[(usize, &str)]) -> Vec<String> {
    let at = |j: usize| center.get(j).copied().unwrap_or_default();
    let mut order: Vec<usize> = (0..center.len())
        .filter(|&j| of.get(j).is_some_and(|(_, k)| *k != TEXT) && at(j).abs() >= 0.25)
        .collect();
    order.sort_by(|&i, &j| {
        at(j)
            .abs()
            .partial_cmp(&at(i).abs())
            .unwrap_or(Ordering::Equal)
    });
    let mut out = Vec::new();
    let mut said = Vec::new();
    for mut j in order {
        let Some(&(owner, kind)) = of.get(j) else {
            continue;
        };
        if said.contains(&owner) {
            continue;
        }
        said.push(owner);
        if kind == CATEGORY && at(j) < 0.0 {
            for k in 0..center.len() {
                if of.get(k).is_some_and(|o| o.0 == owner)
                    && at(k) >= 0.25
                    && (at(j) < 0.0 || at(k) > at(j))
                {
                    j = k;
                }
            }
        }
        let name = features.get(j).map_or("", String::as_str);
        let high = at(j) > 0.0;
        out.push(match kind {
            CATEGORY | YES_NO => {
                let name = if kind == CATEGORY {
                    name.replacen('=', " ", 1)
                } else {
                    name.to_owned()
                };
                if high {
                    name
                } else {
                    format!("not {name}")
                }
            }
            _ if high => format!("high {name}"),
            _ => format!("low {name}"),
        });
    }
    out
}

/// What the kinds that look for unusual rows answer.
fn how_unusual() -> Vec<String> {
    vec!["how unusual".to_owned()]
}

/// Learns what usual rows look like with an isolation forest and answers
/// how unusual a row is, from 0 to 1.
fn odd_one(c: &Cells, w: &dyn Watch) -> Result<Learned> {
    go_on(w)?;
    let (cols, mut x) = c.encode(&c.all());
    let width: usize = cols.iter().map(Column::width).sum();
    if width == 0 {
        return table_error("no column holds numbers, categories or text to compare");
    }
    let mut rng = Rng::seed_from_u64(1);
    // A cell left empty counts as an ordinary one, as the forest compares
    // numbers only.
    let s = Scaler::fit(&x, width);
    for row in x.chunks_exact_mut(width) {
        for (v, mean) in row.iter_mut().zip(&s.mean) {
            if v.is_nan() {
                *v = *mean;
            }
        }
    }
    let rows = matrix(&x, width)?;
    drop(x);
    let forest = IsolationForest::new(ISOLATION_TREES);
    let m = tended(w, || Ok(forest.fit(&rows, &mut rng)?))?;
    w.progress(1, 1);
    Ok(Learned {
        model: keep(&m)?,
        columns: cols,
        labels: how_unusual(),
        ..Learned::default()
    })
}

/// The shape of a local outlier model, as the file notes it.
#[derive(Clone, Copy, Serialize, Deserialize)]
struct LocalShape {
    #[serde(rename = "Features")]
    features: usize,
    #[serde(rename = "Rows")]
    rows: usize,
    #[serde(rename = "K")]
    k: usize,
}

/// Rows compared with their neighbours, by the local outlier factor.
struct Local {
    shape: LocalShape,
    mean: Vec<f32>,
    scale: Vec<f32>,
    rows: Vec<f32>,
    /// Each row's distance to its k-th neighbour, and how crowded it is.
    reach: Vec<f32>,
    density: Vec<f32>,
}

impl Local {
    /// The k rows nearest z, nearest first, leaving out the one at skip.
    fn near(&self, z: &[f32], skip: Option<usize>, best: &mut Vec<(f64, usize)>) {
        best.clear();
        let k = self.shape.k;
        let rows = self.rows.chunks_exact(self.shape.features.max(1));
        for (j, row) in rows.enumerate() {
            if Some(j) == skip {
                continue;
            }
            let d = apart(z, row).sqrt();
            if best.len() == k && best.last().is_some_and(|l| d >= l.0) {
                continue;
            }
            let at = best.partition_point(|b| b.0 <= d);
            best.insert(at, (d, j));
            best.truncate(k);
        }
    }

    /// How crowded a row with these neighbours is.
    fn crowded(&self, near: &[(f64, usize)]) -> f64 {
        let reach = |j: usize| f64::from(self.reach.get(j).copied().unwrap_or_default());
        let s: f64 = near.iter().map(|&(d, j)| d.max(reach(j))).sum();
        near.len() as f64 / s.max(1e-10)
    }

    /// How unusual the row z of evened-out numbers is, from 0 to 1: 0.5
    /// when it is as crowded as its neighbours, near 1 in a gap next to a
    /// crowd.
    fn odd(&self, z: &[f32], best: &mut Vec<(f64, usize)>) -> f32 {
        self.near(z, None, best);
        let theirs: f64 = best
            .iter()
            .map(|&(_, j)| f64::from(self.density.get(j).copied().unwrap_or_default()))
            .sum();
        let factor = theirs / best.len().max(1) as f64 / self.crowded(best);
        (1.0 - 0.5 / factor.max(0.5)) as f32
    }
}

impl Module for Local {
    fn width(&self) -> usize {
        self.shape.features
    }

    fn answers(&self) -> usize {
        1
    }

    fn run(&self, rows: &[f32], out: &mut [f32]) -> Result<()> {
        questions(self.width(), rows)?;
        let mut best = Vec::with_capacity(self.shape.k + 1);
        let mut z = Vec::with_capacity(self.width());
        for (row, out) in rows.chunks_exact(self.width()).zip(out) {
            z.clear();
            z.extend(
                row.iter()
                    .zip(&self.mean)
                    .zip(&self.scale)
                    .map(|((v, m), s)| {
                        let z = (v - m) * s;
                        if z.is_nan() {
                            0.0
                        } else {
                            z
                        }
                    }),
            );
            *out = self.odd(&z, &mut best);
        }
        Ok(())
    }
}

/// Learns what usual rows look like by their neighbours, with the local
/// outlier factor.
fn odd_local(c: &Cells, w: &dyn Watch) -> Result<Learned> {
    go_on(w)?;
    let read = c.read(&c.all());
    let width = read.width();
    if width == 0 {
        return table_error("no column holds numbers, categories or text to compare");
    }
    let mut n = c.rows.len();
    if n < 25 {
        return table_error(format!(
            "spotting the odd one by its neighbors needs at least 25 rows; there are {n}"
        ));
    }
    let mut rows = c.rows.clone();
    if n > LOCAL_ROWS {
        // Every so many rows, evenly over the table.
        let some: Vec<usize> = (0..LOCAL_ROWS).map(|i| i * n / LOCAL_ROWS).collect();
        rows = rows.only(&some);
        n = LOCAL_ROWS;
    }
    let (x, cols) = (read.numbers(&rows), read.columns);
    let s = Scaler::fit(&x, width);
    let shape = LocalShape {
        features: width,
        rows: n,
        k: 20.min(n - 1),
    };
    let mut m = Local {
        shape,
        mean: s.mean.clone(),
        scale: Vec::new(),
        rows: s.transform(&x),
        reach: Vec::new(),
        density: Vec::new(),
    };
    let mut near: Vec<Vec<(f64, usize)>> = vec![Vec::new(); n];
    // No core teaches one, so this says how many CPUs there are.
    #[allow(clippy::disallowed_methods)]
    let threads = std::thread::available_parallelism().map_or(1, usize::from);
    let each = n.div_ceil(threads).max(1);
    let model = &m;
    std::thread::scope(|scope| {
        for (t, part) in near.chunks_mut(each).enumerate() {
            scope.spawn(move || {
                for (i, best) in (t * each..).zip(part) {
                    if w.stopped() {
                        return;
                    }
                    if let Some(z) = model.rows.get(i * width..(i + 1) * width) {
                        model.near(z, Some(i), best);
                    }
                }
            });
        }
    });
    go_on(w)?;
    m.reach = near
        .iter()
        .map(|b| b.last().map_or(0.0, |l| l.0 as f32))
        .collect();
    m.density = near.iter().map(|b| m.crowded(b) as f32).collect();
    w.progress(1, 1);
    let mut part = Tensors::new();
    put_scale(&mut part, &s);
    part.put_floats("Rows", &[n, width], &m.rows);
    part.put_floats("Reach", &[n], &m.reach);
    part.put_floats("Density", &[n], &m.density);
    let mut t = Tensors::new();
    t.put(LOCAL, &part);
    Ok(Learned {
        model: t.with_shape(serde_json::to_string(&shape)?),
        columns: cols,
        labels: how_unusual(),
        ..Learned::default()
    })
}

/// What a local outlier model's weights are kept under.
const LOCAL: &str = "Layers.0";

fn open_local(shape: &str, t: &Tensors) -> Result<Arc<dyn Module>> {
    let shape: LocalShape = serde_json::from_str(shape)?;
    let t = t.part(LOCAL);
    let (f, n) = (shape.features, shape.rows);
    if f == 0 || shape.k == 0 || shape.k > n {
        return Err(Error::Weights("a local outlier model of no rows".into()));
    }
    let size = n
        .checked_mul(f)
        .ok_or_else(|| Error::Weights("a local outlier model too large to be one".into()))?;
    Ok(Arc::new(Local {
        shape,
        mean: t.floats_of("Mean", f)?,
        scale: t.floats_of("Scale", f)?,
        rows: t.floats_of("Rows", size)?,
        reach: t.floats_of("Reach", n)?,
        density: t.floats_of("Density", n)?,
    }))
}

/// What every row becomes, read by every column.
fn all_rows(c: &Cells) -> Makes {
    Makes {
        rows: c.rows.len(),
        width: c.read(&c.all()).width(),
        ..Makes::default()
    }
}

pub static GROUPS: Learner = Learner {
    how: How::Cells(ByCells {
        learn: groups,
        makes: all_rows,
        keeps: |_| Keeps::Any,
    }),
    build: table,
    merge: None,
    holds_back: false,
};

pub static ODD_ONE: Learner = Learner {
    how: How::Cells(ByCells {
        learn: odd_one,
        makes: all_rows,
        keeps: |_| Keeps::Any,
    }),
    build: table,
    merge: None,
    holds_back: false,
};

pub static ODD_LOCAL: Learner = Learner {
    how: How::Cells(ByCells {
        learn: odd_local,
        makes: |c| {
            let made = all_rows(c);
            Makes {
                rows: made.rows.min(LOCAL_ROWS),
                ..made
            }
        },
        keeps: |_| Keeps::Any,
    }),
    build: open_local,
    merge: None,
    holds_back: false,
};

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn a_hierarchy_is_cut_by_first_row() {
        let x = Matrix::from_rows(&[
            vec![0.0],
            vec![5.0],
            vec![0.1],
            vec![9.0],
            vec![5.2],
            vec![9.1],
        ])
        .unwrap();
        let m = AgglomerativeClustering::new(1).fit(&x).unwrap();
        assert_eq!(cut(m.merges(), 3), [0, 1, 0, 2, 1, 2]);
        assert_eq!(cut(m.merges(), 1), [0; 6]);
        assert_eq!(cut(m.merges(), 6), [0, 1, 2, 3, 4, 5]);
    }
}
