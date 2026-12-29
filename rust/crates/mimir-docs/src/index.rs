// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Finds the vectors nearest a question's: by comparing it with every one,
//! or through a hierarchical navigable small world graph (HNSW, Malkov and
//! Yashunin), over embeddings kept in a byte per number.
//!
//! Each vector is linked to a few of its nearest on each of a few layers,
//! the upper layers holding fewer vectors and longer links; a search walks
//! down from the top, greedily nearer, then searches the bottom layer
//! widely. It finds nearly all the true nearest (the tests hold it to 95
//! in 100) in time that grows with the logarithm of the number of vectors.

use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashSet};

/// Links of a vector on the upper layers; twice as many on the bottom one.
const M: usize = 16;

/// How widely a vector's links are searched for.
const WIDE: usize = 100;

/// The most layers above the bottom one.
const LAYERS: usize = 16;

/// Vectors of one length, end to end, with their Euclidean norms.
#[derive(Clone, Debug, Default)]
pub struct Vectors {
    width: usize,
    all: Vec<i8>,
    norms: Vec<f32>,
}

impl Vectors {
    pub fn new(width: usize) -> Vectors {
        Vectors {
            width,
            ..Vectors::default()
        }
    }

    /// Adds a vector; false when it is of another length.
    pub fn push(&mut self, v: &[i8]) -> bool {
        if v.len() != self.width {
            return false;
        }
        let sum: i64 = v.iter().map(|&x| i64::from(x) * i64::from(x)).sum();
        self.all.extend(v);
        self.norms.push((sum as f64).sqrt() as f32);
        true
    }

    pub fn width(&self) -> usize {
        self.width
    }

    pub fn len(&self) -> usize {
        self.norms.len()
    }

    pub fn is_empty(&self) -> bool {
        self.norms.is_empty()
    }

    /// A vector and its norm.
    pub fn get(&self, i: usize) -> Option<(&[i8], f32)> {
        let start = i.checked_mul(self.width)?;
        let v = self.all.get(start..start.checked_add(self.width)?)?;
        Some((v, *self.norms.get(i)?))
    }

    fn at(&self, i: u32) -> &[i8] {
        let i = i as usize * self.width;
        self.all.get(i..i + self.width).unwrap_or_default()
    }

    fn norm(&self, i: u32) -> f32 {
        self.norms.get(i as usize).copied().unwrap_or(1.0)
    }

    /// The cosine of vectors a and b.
    fn alike(&self, a: u32, b: u32) -> f32 {
        let dot: i32 = self
            .at(a)
            .iter()
            .zip(self.at(b))
            .map(|(&x, &y)| i32::from(x) * i32::from(y))
            .sum();
        dot as f32 / (self.norm(a) * self.norm(b))
    }

    /// How alike vector i is to q, which needn't be of length 1.
    fn near(&self, i: u32, q: &[f32]) -> f32 {
        let v = self.at(i);
        // In lanes, which the compiler makes one instruction of.
        let mut lanes = [0f32; 16];
        let (vs, qs) = (v.as_chunks::<16>(), q.as_chunks::<16>());
        for (v, q) in vs.0.iter().zip(qs.0) {
            for ((s, &x), &y) in lanes.iter_mut().zip(v).zip(q) {
                *s += f32::from(x) * y;
            }
        }
        let rest: f32 = vs.1.iter().zip(qs.1).map(|(&x, &y)| f32::from(x) * y).sum();
        (lanes.iter().sum::<f32>() + rest) / self.norm(i)
    }

    /// Up to k of the vectors nearest q, best first, found by comparing it
    /// with every one.
    pub fn nearest(&self, q: &[f32], k: usize) -> Vec<Hit> {
        if q.len() != self.width || k == 0 {
            return Vec::new();
        }
        let mut found = BinaryHeap::with_capacity(k + 1);
        for (i, &norm) in self.norms.iter().enumerate() {
            if norm == 0.0 {
                continue;
            }
            let s = Scored(self.near(i as u32, q), i as u32);
            if found.len() < k || found.peek().is_some_and(|Reverse(f)| s > *f) {
                found.push(Reverse(s));
                if found.len() > k {
                    found.pop();
                }
            }
        }
        hits(found.into_sorted_vec().into_iter().map(|Reverse(s)| s))
    }
}

/// A vector found, by its place among those it was looked for in, and its
/// cosine similarity to the question, times the question's norm.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Hit {
    pub index: usize,
    pub similarity: f32,
}

fn hits(all: impl Iterator<Item = Scored>) -> Vec<Hit> {
    all.map(|Scored(similarity, i)| Hit {
        index: i as usize,
        similarity,
    })
    .collect()
}

/// How alike a vector is, and which; the more alike is the greater, and of
/// two as alike, the earlier.
#[derive(Clone, Copy, Debug)]
struct Scored(f32, u32);

impl Ord for Scored {
    fn cmp(&self, other: &Scored) -> std::cmp::Ordering {
        self.0.total_cmp(&other.0).then(other.1.cmp(&self.1))
    }
}

impl PartialOrd for Scored {
    fn partial_cmp(&self, other: &Scored) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl PartialEq for Scored {
    fn eq(&self, other: &Scored) -> bool {
        self.cmp(other).is_eq()
    }
}

impl Eq for Scored {}

/// The vectors a search has looked at.
enum Seen<'a> {
    /// Marked with the number of the search, so the many searches of a
    /// build share one list without clearing it.
    Marks(&'a mut [u32], u32),
    /// For searches side by side.
    Set(HashSet<u32>),
}

impl Seen<'_> {
    /// Marks i; whether it was new.
    fn first(&mut self, i: u32) -> bool {
        match self {
            Seen::Marks(at, now) => at
                .get_mut(i as usize)
                .is_some_and(|m| std::mem::replace(m, *now) != *now),
            Seen::Set(s) => s.insert(i),
        }
    }
}

/// An HNSW graph over vectors compared by cosine similarity. Build it once;
/// any number of threads may then search it.
#[derive(Debug, Default)]
pub struct Graph {
    /// The links on the bottom layer, and on those above it, which few
    /// vectors have.
    bottom: Vec<Vec<u32>>,
    upper: Vec<Vec<Vec<u32>>>,
    entry: Option<u32>,
    top: usize,
}

fn most(layer: usize) -> usize {
    if layer == 0 {
        2 * M
    } else {
        M
    }
}

impl Graph {
    /// Makes the graph of vectors; one of norm 0 is never found. It stops
    /// early, with None, once stop says so.
    pub fn build(of: &Vectors, stop: &dyn Fn() -> bool) -> Option<Graph> {
        let mut g = Graph {
            bottom: vec![Vec::new(); of.len()],
            upper: vec![Vec::new(); of.len()],
            entry: None,
            top: 0,
        };
        let mut marks = vec![0; of.len()];
        let mut searches = 0;
        // The same graph for the same vectors.
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        for (i, &norm) in of.norms.iter().enumerate() {
            if i % 256 == 0 && stop() {
                return None;
            }
            if norm == 0.0 {
                continue;
            }
            let u = (next(&mut seed) >> 11) as f64 / (1u64 << 53) as f64;
            let level = (-(1.0 - u).ln() / (M as f64).ln()) as usize;
            g.insert(of, i as u32, level.min(LAYERS), &mut marks, &mut searches);
        }
        Some(g)
    }

    fn links(&self, i: u32, layer: usize) -> &[u32] {
        let all = match layer.checked_sub(1) {
            None => self.bottom.get(i as usize),
            Some(l) => self.upper.get(i as usize).and_then(|u| u.get(l)),
        };
        all.map_or(&[], |l| l)
    }

    fn links_mut(&mut self, i: u32, layer: usize) -> Option<&mut Vec<u32>> {
        match layer.checked_sub(1) {
            None => self.bottom.get_mut(i as usize),
            Some(l) => self.upper.get_mut(i as usize)?.get_mut(l),
        }
    }

    fn insert(&mut self, of: &Vectors, q: u32, level: usize, marks: &mut [u32], n: &mut u32) {
        if let Some(u) = self.upper.get_mut(q as usize) {
            *u = vec![Vec::new(); level];
        }
        let Some(mut at) = self.entry else {
            (self.entry, self.top) = (Some(q), level);
            return;
        };
        let alike = |i| of.alike(q, i);
        for l in (level + 1..=self.top).rev() {
            at = self.greedy(&alike, at, l);
        }
        for l in (0..=level.min(self.top)).rev() {
            *n += 1;
            let found = self.look(&alike, at, WIDE, l, Seen::Marks(marks, *n));
            let picked = pick(of, &found, most(l));
            for &p in &picked {
                let Some(links) = self.links_mut(p, l) else {
                    continue;
                };
                links.push(q);
                // Past half again the most, the links are picked again down
                // to the most: picking at every new link would cost most of
                // the build.
                if links.len() > most(l) * 3 / 2 {
                    let mut all: Vec<Scored> =
                        links.iter().map(|&o| Scored(of.alike(p, o), o)).collect();
                    all.sort_unstable_by(|a, b| b.cmp(a));
                    *links = pick(of, &all, most(l));
                }
            }
            if let Some(links) = self.links_mut(q, l) {
                *links = picked;
            }
            at = found.first().map_or(at, |f| f.1);
        }
        if level > self.top {
            (self.entry, self.top) = (Some(q), level);
        }
    }

    /// Walks from at to ever more alike vectors, until none it is linked to
    /// is.
    fn greedy(&self, alike: &impl Fn(u32) -> f32, mut at: u32, layer: usize) -> u32 {
        let mut best = alike(at);
        loop {
            let from = at;
            for &n in self.links(from, layer) {
                let s = alike(n);
                if s > best {
                    (best, at) = (s, n);
                }
            }
            if at == from {
                return at;
            }
        }
    }

    /// The wide vectors of a layer most alike found from one, best first.
    fn look(
        &self,
        alike: &impl Fn(u32) -> f32,
        from: u32,
        wide: usize,
        layer: usize,
        mut seen: Seen,
    ) -> Vec<Scored> {
        let first = Scored(alike(from), from);
        seen.first(from);
        let mut next = BinaryHeap::from([first]);
        let mut found = BinaryHeap::from([Reverse(first)]);
        let worst = |f: &BinaryHeap<Reverse<Scored>>| f.peek().map_or(f32::MIN, |w| w.0 .0);
        while let Some(c) = next.pop() {
            if found.len() >= wide && c.0 < worst(&found) {
                break;
            }
            for &n in self.links(c.1, layer) {
                if !seen.first(n) {
                    continue;
                }
                let s = Scored(alike(n), n);
                if found.len() < wide || s.0 > worst(&found) {
                    next.push(s);
                    found.push(Reverse(s));
                    if found.len() > wide {
                        found.pop();
                    }
                }
            }
        }
        let best = found.into_sorted_vec();
        best.into_iter().map(|Reverse(s)| s).collect()
    }

    /// Up to k of the vectors the graph was built of nearest q, best first,
    /// looking at wide candidates on the bottom layer (at least k): more
    /// finds the true nearest more often, and takes longer.
    pub fn nearest(&self, of: &Vectors, q: &[f32], k: usize, wide: usize) -> Vec<Hit> {
        let Some(mut at) = self.entry.filter(|_| q.len() == of.width) else {
            return Vec::new();
        };
        let alike = |i| of.near(i, q);
        for l in (1..=self.top).rev() {
            at = self.greedy(&alike, at, l);
        }
        let wide = wide.max(k).max(1);
        let seen = Seen::Set(HashSet::with_capacity(wide * 8));
        let found = self.look(&alike, at, wide, 0, seen);
        hits(found.into_iter().take(k))
    }
}

/// Keeps up to n of all, which are sorted best first, as links, preferring
/// those not nearer to one already picked than to the vector itself (the
/// paper's heuristic), which keeps links spread across clusters.
fn pick(of: &Vectors, all: &[Scored], n: usize) -> Vec<u32> {
    let mut out: Vec<u32> = Vec::with_capacity(n);
    let mut left = Vec::new();
    for c in all {
        if out.len() == n {
            return out;
        }
        if out.iter().any(|&o| of.alike(c.1, o) > c.0) {
            left.push(c.1);
        } else {
            out.push(c.1);
        }
    }
    // Fill up with the nearest left out, so no vector is left with too few
    // links.
    let room = n - out.len();
    out.extend(left.into_iter().take(room));
    out
}

/// The next number of a splitmix64 sequence.
fn next(seed: &mut u64) -> u64 {
    *seed = seed.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let z = (*seed ^ (*seed >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    let z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A number around 0, spread by about 1.
    fn normal(seed: &mut u64) -> f32 {
        let all: f32 = (0..12)
            .map(|_| (next(seed) >> 40) as f32 / 16_777_216.0)
            .sum();
        all - 6.0
    }

    /// Vectors in clusters, as embeddings of passages on a few subjects
    /// are.
    fn made(seed: &mut u64, n: usize, width: usize) -> Vectors {
        let middles: Vec<Vec<f32>> = (0..20)
            .map(|_| (0..width).map(|_| normal(seed)).collect())
            .collect();
        let mut all = Vectors::new(width);
        for _ in 0..n {
            let m = &middles[(next(seed) % 20) as usize];
            let v: Vec<i8> = m
                .iter()
                .map(|c| {
                    (30.0 * (c + 0.8 * normal(seed)))
                        .round()
                        .clamp(-127.0, 127.0) as i8
                })
                .collect();
            assert!(all.push(&v));
        }
        all
    }

    #[test]
    fn a_search_finds_nearly_all_the_nearest() {
        let mut seed = 3;
        let all = made(&mut seed, 2000, 40);
        let g = Graph::build(&all, &|| false).unwrap_or_default();
        let mut found = 0;
        for _ in 0..50 {
            let from = (next(&mut seed) % 2000) as u32;
            let q: Vec<f32> = all
                .at(from)
                .iter()
                .map(|&x| f32::from(x) + 10.0 * normal(&mut seed))
                .collect();
            let got = g.nearest(&all, &q, 40, 80);
            assert_eq!(got.len(), 40);
            assert!(got.is_sorted_by(|a, b| a.similarity >= b.similarity));
            let want = all.nearest(&q, 40);
            assert!(want.is_sorted_by(|a, b| a.similarity >= b.similarity));
            assert_eq!(want.len(), 40);
            found += got.iter().filter(|h| want.contains(h)).count();
        }
        assert!(found >= 1900, "found {found} of 2000");
    }

    #[test]
    fn odd_vectors_and_questions_are_no_trouble() {
        let mut all = Vectors::new(2);
        for v in [[0, 0], [1, 0], [0, 1]] {
            assert!(all.push(&v));
        }
        assert!(!all.push(&[1]));
        let g = Graph::build(&all, &|| false).unwrap_or_default();
        for got in [
            g.nearest(&all, &[1.0, 0.1], 5, 5),
            all.nearest(&[1.0, 0.1], 5),
        ] {
            assert_eq!(got.iter().map(|h| h.index).collect::<Vec<_>>(), [1, 2]);
        }
        assert!(g.nearest(&all, &[1.0, 2.0, 3.0], 5, 5).is_empty());
        assert!(Graph::default().nearest(&all, &[1.0, 2.0], 5, 5).is_empty());
        assert!(all.nearest(&[1.0, 2.0], 0).is_empty());
        assert!(Graph::build(&all, &|| true).is_none());
        assert_eq!(g.nearest(&all, &[f32::NAN, 1.0], 5, 5).len(), 2);
    }
}
