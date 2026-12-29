// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Go's `Balance`: extra rows of the answers that come less often.

use mimir_data::gorand::{Pcg, Rand};
use std::collections::BTreeMap;
use std::ops::Range;

/// A run of a row's numbers that come from one column. `blend` says they
/// can be mixed between two rows, as a measurement can; others, like a
/// category's, are copied whole from one of them.
#[derive(Clone, Copy, Debug)]
pub struct Group {
    pub width: usize,
    pub blend: bool,
}

/// How many of a row's nearest rows of the same answer a made-up one may
/// be made towards, as SMOTE's k.
const NEIGHBOURS: usize = 5;

/// The most rows of one answer that neighbours are looked for among, so
/// a large answer costs no more than a small one.
const POOL: usize = 500;

/// A table's rows as numbers, and how to mix two of them.
pub struct Rows<'a> {
    /// The rows' numbers, `width` a row.
    pub x: &'a [f32],
    pub width: usize,
    /// Each row's answer.
    pub y: &'a [i32],
    pub groups: &'a [Group],
    /// Weighs each number when judging how near rows are: 1 over its
    /// spread, say.
    pub scale: &'a [f32],
}

impl Rows<'_> {
    fn row(&self, i: usize) -> &[f32] {
        let from = i.saturating_mul(self.width);
        let to = from.saturating_add(self.width);
        self.x.get(from..to).unwrap_or_default()
    }

    /// The numbers of each group, within a row.
    fn spans(&self) -> impl Iterator<Item = (Range<usize>, bool)> + '_ {
        let mut at = 0;
        self.groups.iter().map(move |g| {
            let from = at;
            at += g.width;
            (from.min(self.width)..at.min(self.width), g.blend)
        })
    }

    /// The numbers rows are compared by, each with its weight: those that
    /// blend, or all of them when none do.
    fn compared(&self) -> Vec<(usize, f32)> {
        let blend = self.spans().filter(|(_, blend)| *blend);
        let mut used: Vec<usize> = blend.flat_map(|(span, _)| span).collect();
        if used.is_empty() {
            used = (0..self.width).collect();
        }
        let weight = |j: usize| self.scale.get(j).copied().filter(|&s| s > 0.0);
        used.into_iter()
            .map(|j| (j, weight(j).unwrap_or(1.0)))
            .collect()
    }

    /// For each of `rows`, the places in it of its nearest others.
    fn nearest(&self, rows: &[usize]) -> Vec<Vec<usize>> {
        let used = self.compared();
        let apart = |a: &[f32], b: &[f32]| {
            let mut d = 0.0f32;
            for &(j, w) in &used {
                if let (Some(a), Some(b)) = (a.get(j), b.get(j)) {
                    let v = (a - b) * w;
                    d += v * v;
                }
            }
            d
        };
        let near = |(i, &a): (usize, &usize)| {
            let a = self.row(a);
            let others = rows.iter().enumerate().filter(|(j, _)| *j != i);
            let mut far: Vec<(f32, usize)> =
                others.map(|(j, &b)| (apart(a, self.row(b)), j)).collect();
            far.sort_unstable_by(|p, q| p.0.total_cmp(&q.0).then(p.1.cmp(&q.1)));
            far.into_iter().take(NEIGHBOURS).map(|(_, j)| j).collect()
        };
        rows.iter().enumerate().map(near).collect()
    }
}

/// Go's `Float32`: [0, 1) in steps of 2^-24.
fn float32(r: &mut Rand) -> f32 {
    let u = (r.uint64() >> 32) as u32;
    (u << 8 >> 8) as f32 / (1_u32 << 24) as f32
}

/// Makes rows of each answer that has fewer of `rows` than the most
/// common one, until it has as many: each made-up row lies between a real
/// row and one of its nearest neighbours with the same answer. At most
/// `limit` rows are made. Gives the made-up rows' numbers and answers.
pub fn balance(t: &Rows, rows: &[usize], limit: usize, seed: u64) -> (Vec<f32>, Vec<i32>) {
    let mut classes: BTreeMap<i32, Vec<usize>> = BTreeMap::new();
    for &i in rows {
        if let Some(&y) = t.y.get(i) {
            classes.entry(y).or_default().push(i);
        }
    }
    let most = classes.values().map(Vec::len).max().unwrap_or(0);
    let mut r = Rand::new(Pcg::new(seed, 0x5307e));
    let (mut x, mut y) = (Vec::new(), Vec::new());
    for (class, mut base) in classes {
        let need = (most - base.len()).min(limit.saturating_sub(y.len()));
        if need == 0 {
            continue;
        }
        if base.len() > POOL {
            r.shuffle(&mut base);
            base.truncate(POOL);
        }
        let near = t.nearest(&base);
        for _ in 0..need {
            blend(t, &base, &near, &mut r, &mut x);
            y.push(class);
        }
        if y.len() >= limit {
            break;
        }
    }
    (x, y)
}

/// Adds one made-up row to `out`, between a row of `base` and one of
/// those nearest to it.
fn blend(t: &Rows, base: &[usize], near: &[Vec<usize>], r: &mut Rand, out: &mut Vec<f32>) {
    let at = |k: usize| t.row(base.get(k).copied().unwrap_or(0));
    let k = r.int_n(base.len());
    let a = at(k);
    let near = near.get(k).map_or(&[][..], Vec::as_slice);
    let b = if near.is_empty() {
        a
    } else {
        near.get(r.int_n(near.len())).map_or(a, |&j| at(j))
    };
    let gap = float32(r);
    let start = out.len();
    // Numbers of no group stay as Go's zeros.
    out.resize(start + t.width, 0.0);
    let Some(row) = out.get_mut(start..) else {
        return;
    };
    for (span, _) in t.spans().filter(|(_, blend)| *blend) {
        for j in span {
            if let (Some(out), Some(a), Some(b)) = (row.get_mut(j), a.get(j), b.get(j)) {
                *out = a + gap * (b - a);
            }
        }
    }
    for (span, _) in t.spans().filter(|(s, blend)| !*blend && !s.is_empty()) {
        let from = if r.int_n(2) == 1 { b } else { a };
        if let (Some(out), Some(from)) = (row.get_mut(span.clone()), from.get(span)) {
            out.copy_from_slice(from);
        }
    }
}
