// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The pictures of a table before any model learns from it: how much each
//! column says about the answer, which columns go together, the rows on a map
//! and how a number answer is spread.

use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap};

use mimir_api::mimir::v1 as pb;

use super::check::is_id;
use super::gosort;
use super::schema;
use super::table::{Profile, Table};
use crate::gomath;
use crate::gorand::{Pcg, Rand};

pub const MIN_PICTURE_ROWS: usize = 20;
const PICTURE_ROWS: usize = 5000;
const MAP_POINTS: usize = 400;
const MAP_ANSWERS: usize = 6;
const TOGETHER_COLUMNS: usize = 12;
const SIGNAL_BINS: usize = 10;
const SIGNAL_CLASSES: usize = 20;
const MAP_FEATURES: usize = 400;
const ANSWER_BINS: usize = 20;

/// Go's `cmp.Less` for floats, the order `slices.Sort` keeps: NaN first.
fn go_less(a: &f64, b: &f64) -> bool {
    a < b || a.is_nan() && !b.is_nan()
}

/// Go's built-in `max` and `min` for floats: NaN wins, and +0 is the
/// larger zero.
fn go_max(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        f64::NAN
    } else if a == b {
        if a.is_sign_negative() {
            b
        } else {
            a
        }
    } else if a > b {
        a
    } else {
        b
    }
}

fn go_min(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        f64::NAN
    } else if a == b {
        if a.is_sign_negative() {
            a
        } else {
            b
        }
    } else if a < b {
        a
    } else {
        b
    }
}

/// Go's `clamp` here: `min(max(v, lo), hi)`.
fn clamp(v: f64, lo: f64, hi: f64) -> f64 {
    go_min(go_max(v, lo), hi)
}

/// Go's `cmp.Compare` for floats: NaN first, -0 equal to 0.
fn go_cmp(a: f64, b: f64) -> Ordering {
    match (a.is_nan(), b.is_nan()) {
        (true, true) => Ordering::Equal,
        (true, false) => Ordering::Less,
        (false, true) => Ordering::Greater,
        _ => a.partial_cmp(&b).unwrap_or(Ordering::Equal),
    }
}

struct PicColumn {
    name: String,
    kind: String,
    values: usize,
    off: usize,
    v: Vec<f64>,
    constant: bool,
    gives_away: bool,
}

fn perm(rng: &mut Rand, n: usize) -> Vec<usize> {
    let mut p: Vec<usize> = (0..n).collect();
    rng.shuffle(&mut p);
    p
}

/// None for a table of fewer than MIN_PICTURE_ROWS rows. b is the CSV it was
/// read from. Only the numbers of the PICTURE_ROWS drawn are made, 80 MB of
/// them at most.
pub fn pictures(tab: &Table, b: &[u8]) -> Option<pb::DataPictures> {
    if tab.rows < MIN_PICTURE_ROWS {
        return None;
    }
    let mut rng = Rand::new(Pcg::new(1, 2));
    let mut rows: Vec<usize> = (0..tab.rows).collect();
    if rows.len() > PICTURE_ROWS {
        rng.shuffle(&mut rows);
        rows.truncate(PICTURE_ROWS);
        rows.sort_unstable();
    }
    let mut p = pb::DataPictures {
        rows: i64::try_from(rows.len()).unwrap_or(0),
        ..pb::DataPictures::default()
    };
    let x = tab.numbers(b, rows.iter().copied());
    let cols = pic_columns(tab, &x, rows.len(), &mut p);

    let classes = tab.classes.as_ref();
    let number = tab.numeric && classes.is_none_or(|c| c.len() > SIGNAL_CLASSES);
    let mut ans: Option<Vec<usize>> = None;
    let mut rising: Option<Vec<f64>> = None;
    if number {
        let v: Vec<f64> = rows
            .iter()
            .map(|&r| f64::from(tab.v.get(r).copied().unwrap_or(0.0)))
            .collect();
        ans = Some(steps(&v, SIGNAL_BINS));
        rising = Some(v);
    } else if let Some(cl) = classes.filter(|_| tab.y.len() == tab.rows) {
        ans = Some(class_steps(tab, cl.len(), &rows));
        if cl.len() == 2 {
            p.rising_answer = cl.get(1).cloned().unwrap_or_default();
            rising = Some(
                rows.iter()
                    .map(|&r| f64::from(tab.y.get(r).copied().unwrap_or(0)))
                    .collect(),
            );
        }
    }

    if let Some(ans) = ans.as_ref().filter(|a| entropy(a) > 0.0) {
        let h = entropy(ans);
        let mut shuffled = ans.clone();
        for c in &cols {
            if c.kind == schema::TEXT || c.kind == schema::PHOTO {
                continue;
            }
            let x = if c.kind == schema::CATEGORY || c.kind == schema::YES_NO {
                codes(&c.v)
            } else {
                steps(&c.v, SIGNAL_BINS)
            };
            let mut chance = 0.0;
            for _ in 0..3 {
                rng.shuffle(&mut shuffled);
                chance += mutual(&x, &shuffled) / 3.0;
            }
            let mut s = pb::ColumnSignal {
                column: c.name.clone(),
                gives_away: c.gives_away,
                score: clamp((mutual(&x, ans) - chance) / h, 0.0, 1.0) as f32,
                ..pb::ColumnSignal::default()
            };
            if let Some(rising) = &rising {
                if !c.constant && (c.kind == schema::NUMBER || c.kind == schema::YES_NO) {
                    s.with_answer = Some(spearman(&c.v, rising) as f32);
                }
            }
            p.signals.push(s);
        }
        p.signals
            .sort_by(|a, b| go_cmp(f64::from(b.score), f64::from(a.score)));
    }

    together(&mut p, &cols);
    place_rows(&mut p, tab, (&rows, &x), &cols, number, &mut rng);
    if number {
        answer_spread(&mut p, &tab.v);
    }
    Some(p)
}

/// The columns that can be drawn; x holds the numbers of the n rows drawn.
fn pic_columns(tab: &Table, x: &[f32], n: usize, p: &mut pb::DataPictures) -> Vec<PicColumn> {
    let f = tab.features.len();
    let mut cols = Vec::new();
    let mut off = 0;
    for (j, col) in tab.columns.iter().enumerate() {
        let at = off;
        off += col.width();
        let prof = tab.profile.get(j).cloned().unwrap_or_else(Profile::default);
        let cc = pb::ColumnCheck {
            found: col.name.clone(),
            found_kind: col.kind.clone(),
            empty: i64::try_from(prof.empty).unwrap_or(0),
            distinct: i64::try_from(prof.distinct).unwrap_or(0),
            values: i64::try_from(prof.values).unwrap_or(0),
            ..pb::ColumnCheck::default()
        };
        if col.kind == schema::TEXT
            || col.kind == schema::PHOTO
            || is_id(&cc, i64::try_from(tab.rows).unwrap_or(0))
        {
            p.left_out.push(col.name.clone());
            continue;
        }
        if col.kind != schema::NUMBER && col.kind != schema::YES_NO && col.kind != schema::CATEGORY
        {
            continue;
        }
        let mut v = Vec::with_capacity(n);
        for i in 0..n {
            let x = x.get(i * f..(i + 1) * f).unwrap_or_default();
            if col.kind == schema::CATEGORY {
                let cells = x.get(at..at + col.values.len()).unwrap_or_default();
                let k = cells
                    .iter()
                    .position(|&c| c == 1.0)
                    .unwrap_or(col.values.len());
                v.push(k as f64);
            } else {
                v.push(f64::from(x.get(at).copied().unwrap_or(0.0)));
            }
        }
        let first = v.first().copied().unwrap_or(0.0);
        let constant = !v.iter().any(|&x| x != first);
        cols.push(PicColumn {
            name: col.name.clone(),
            kind: col.kind.clone(),
            values: col.values.len(),
            off: at,
            v,
            constant,
            gives_away: prof.tells_answer,
        });
    }
    cols
}

/// The classes in order of how many sampled rows have each, most first.
fn class_order(tab: &Table, classes: usize, rows: &[usize]) -> (Vec<usize>, Vec<usize>) {
    let mut n = vec![0usize; classes];
    for &r in rows {
        if let Some(c) = tab
            .y
            .get(r)
            .and_then(|&y| usize::try_from(y).ok())
            .and_then(|y| n.get_mut(y))
        {
            *c += 1;
        }
    }
    let mut order: Vec<usize> = (0..classes).collect();
    order.sort_by(|&a, &b| n[b].cmp(&n[a]));
    (order, n)
}

fn class_steps(tab: &Table, classes: usize, rows: &[usize]) -> Vec<usize> {
    let (order, _) = class_order(tab, classes, rows);
    let mut place = vec![0usize; classes];
    for (i, &c) in order.iter().enumerate() {
        if let Some(p) = place.get_mut(c) {
            *p = i.min(SIGNAL_CLASSES);
        }
    }
    rows.iter()
        .map(|&r| {
            tab.y
                .get(r)
                .and_then(|&y| usize::try_from(y).ok())
                .and_then(|y| place.get(y).copied())
                .unwrap_or(0)
        })
        .collect()
}

fn together(p: &mut pb::DataPictures, cols: &[PicColumn]) {
    let mut by_name: HashMap<&str, &PicColumn> = HashMap::new();
    let mut names: Vec<String> = Vec::new();
    for c in cols {
        if !c.constant && (c.kind == schema::NUMBER || c.kind == schema::YES_NO) {
            by_name.insert(c.name.as_str(), c);
            names.push(c.name.clone());
        }
    }
    if !p.signals.is_empty() {
        names = p
            .signals
            .iter()
            .filter(|s| by_name.contains_key(s.column.as_str()))
            .map(|s| s.column.clone())
            .collect();
    }
    names.truncate(TOGETHER_COLUMNS);
    if names.len() < 2 {
        return;
    }
    let ranks: Vec<Vec<f64>> = names
        .iter()
        .map(|n| {
            by_name
                .get(n.as_str())
                .map(|c| rank(&c.v))
                .unwrap_or_default()
        })
        .collect();
    let k = names.len();
    p.matrix = vec![0.0; k * k];
    for i in 0..k {
        p.matrix[i * k + i] = 1.0;
        for j in 0..i {
            let r = pearson(&ranks[i], &ranks[j]) as f32;
            p.matrix[i * k + j] = r;
            p.matrix[j * k + i] = r;
        }
    }
    p.together = names;
}

/// Puts the rows drawn on a map, from their numbers.
fn place_rows(
    p: &mut pb::DataPictures,
    tab: &Table,
    (rows, x): (&[usize], &[f32]),
    cols: &[PicColumn],
    number: bool,
    rng: &mut Rand,
) {
    let f = tab.features.len();
    let x = |i: usize, at: usize| f64::from(x.get(i * f + at).copied().unwrap_or(0.0));
    let mut feats: Vec<(usize, f64)> = Vec::new();
    for c in cols {
        if c.constant {
            continue;
        }
        if c.kind == schema::CATEGORY {
            let w = 1.0 / (c.values.max(1) as f64).sqrt();
            for k in 0..c.values {
                feats.push((c.off + k, w));
            }
        } else {
            feats.push((c.off, 1.0));
        }
        if feats.len() >= MAP_FEATURES {
            feats.truncate(MAP_FEATURES);
            break;
        }
    }
    let (n, d) = (rows.len(), feats.len());
    let mut z = vec![0.0f64; n * d];
    let mut cz = 0;
    for &(at, weight) in &feats {
        let mut mean = 0.0;
        for i in 0..n {
            mean += x(i, at);
        }
        mean /= n as f64;
        let mut sq = 0.0;
        for i in 0..n {
            let dv = x(i, at) - mean;
            sq += dv * dv;
        }
        let sd = (sq / n as f64).sqrt();
        if sd == 0.0 {
            continue;
        }
        for i in 0..n {
            z[i * d + cz] = (x(i, at) - mean) / sd * weight;
        }
        cz += 1;
    }
    if cz < 2 {
        return;
    }
    let mut d = d;
    if cz < d {
        for i in 0..n {
            z.copy_within(i * d..i * d + cz, i * cz);
        }
        z.truncate(n * cz);
        d = cz;
    }
    let (v1, v2, share) = plane(&z, n, d, rng);
    p.map_kept = share as f32;

    // Which answers get a colour of their own.
    let mut place: HashMap<i32, i32> = HashMap::new();
    if let Some(cl) = tab
        .classes
        .as_ref()
        .filter(|_| !number && tab.y.len() == tab.rows)
    {
        let (order, counts) = class_order(tab, cl.len(), rows);
        for (i, &c) in order.iter().take(MAP_ANSWERS).enumerate() {
            if counts[c] == 0 {
                break;
            }
            place.insert(i32::try_from(c).unwrap_or(0), i32::try_from(i).unwrap_or(0));
            p.map_answers.push(cl.get(c).cloned().unwrap_or_default());
        }
    }
    let colours = p.map_answers.len();
    let answer_of = |r: usize| -> i32 {
        if colours == 0 {
            return -1;
        }
        tab.y
            .get(r)
            .and_then(|y| place.get(y).copied())
            .unwrap_or(-1)
    };

    let order = perm(rng, n);
    let mut picked = vec![false; n];
    let mut chosen: Vec<usize> = Vec::new();
    if colours > 1 {
        let mut each = vec![0usize; colours + 1];
        let cap = MAP_POINTS / (2 * each.len());
        for &i in &order {
            let a = usize::try_from(answer_of(rows[i]) + 1).unwrap_or(0);
            if each[a] < cap {
                each[a] += 1;
                picked[i] = true;
                chosen.push(i);
            }
        }
    }
    for &i in &order {
        if chosen.len() >= MAP_POINTS {
            break;
        }
        if !picked[i] {
            picked[i] = true;
            chosen.push(i);
        }
    }
    chosen.sort_unstable();
    let values = number || tab.numeric && tab.v.len() == tab.rows;
    for &i in &chosen {
        let row = &z[i * d..(i + 1) * d];
        let mut pt = pb::MapPoint {
            x: dot(row, &v1) as f32,
            y: dot(row, &v2) as f32,
            answer: answer_of(rows[i]),
            ..pb::MapPoint::default()
        };
        if values {
            pt.value = f64::from(tab.v.get(rows[i]).copied().unwrap_or(0.0));
        }
        p.points.push(pt);
    }
    neighbours(p, number && tab.v.len() == tab.rows);
}

fn neighbours(p: &mut pb::DataPictures, number: bool) {
    const K: usize = 5;
    let pts = &p.points;
    if pts.len() <= K || !number && p.map_answers.len() < 2 {
        return;
    }
    let mut agree = 0.0;
    let mut own = vec![0.0; pts.len()];
    let mut around = vec![0.0; pts.len()];
    let mut ds: Vec<(usize, f64)> = Vec::with_capacity(pts.len());
    for (i, a) in pts.iter().enumerate() {
        ds.clear();
        for (j, b) in pts.iter().enumerate() {
            if j != i {
                let dx = f64::from(a.x - b.x);
                let dy = f64::from(a.y - b.y);
                ds.push((j, dx * dx + dy * dy));
            }
        }
        ds.sort_by(|x, y| go_cmp(x.1, y.1).then(x.0.cmp(&y.0)));
        let (mut same, mut sum) = (0, 0.0);
        for &(j, _) in ds.iter().take(K) {
            if pts[j].answer == a.answer {
                same += 1;
            }
            sum += pts[j].value;
        }
        agree += f64::from(same) / K as f64;
        own[i] = a.value;
        around[i] = sum / K as f64;
    }
    if number {
        p.map_neighbours = spearman(&own, &around) as f32;
        return;
    }
    p.map_neighbours = (agree / pts.len() as f64) as f32;
    let mut count: BTreeMap<i32, usize> = BTreeMap::new();
    for pt in pts {
        *count.entry(pt.answer).or_default() += 1;
    }
    let mut chance = 0.0;
    for &c in count.values() {
        let s = c as f64 / pts.len() as f64;
        chance += s * s;
    }
    p.map_chance = chance as f32;
}

fn answer_spread(p: &mut pb::DataPictures, v: &[f32]) {
    if v.is_empty() {
        return;
    }
    let mut s: Vec<f64> = v.iter().map(|&x| f64::from(x)).collect();
    gosort::sort_by(&mut s, go_less);
    let last = s.len() - 1;
    let at = |i: usize| s.get(i).copied().unwrap_or(0.0);
    let (mut lo, mut hi) = (
        at((last as f64 * 0.005) as usize),
        at((last as f64 * 0.995).ceil() as usize),
    );
    if lo == hi {
        lo = at(0);
        hi = at(last);
    }
    p.answer_clipped = at(0) < lo || at(last) > hi;
    if lo == hi {
        p.answer_bins = vec![pb::AnswerBin {
            from: lo,
            to: hi,
            count: i64::try_from(s.len()).unwrap_or(0),
        }];
        return;
    }
    let step = (hi - lo) / ANSWER_BINS as f64;
    p.answer_bins = (0..ANSWER_BINS)
        .map(|i| pb::AnswerBin {
            from: lo + i as f64 * step,
            to: lo + (i + 1) as f64 * step,
            count: 0,
        })
        .collect();
    if let Some(b) = p.answer_bins.last_mut() {
        b.to = hi;
    }
    for &x in &s {
        let i = go_int((x - lo) / step);
        if let Some(b) = p
            .answer_bins
            .get_mut(i.clamp(0, ANSWER_BINS as i64 - 1) as usize)
        {
            b.count += 1;
        }
    }
}

/// Go's float to int conversion on amd64: what doesn't fit is the
/// smallest int.
fn go_int(f: f64) -> i64 {
    const TOP: f64 = 9_223_372_036_854_775_808.0; // 2^63
    if f.is_nan() || f >= TOP || f < -TOP {
        i64::MIN
    } else {
        f as i64
    }
}

/// Numbers cut into at most k steps of about as many rows each, equal numbers
/// in one step.
fn steps(v: &[f64], k: usize) -> Vec<usize> {
    let mut s = v.to_vec();
    gosort::sort_by(&mut s, go_less);
    let mut cuts: Vec<f64> = Vec::new();
    for i in 1..k {
        let Some(&c) = s.get(i * s.len() / k) else {
            continue;
        };
        if cuts.last().is_none_or(|&l| c > l) {
            cuts.push(c);
        }
    }
    v.iter()
        .map(|&x| {
            // Go's slices.BinarySearch: the first cut not below x, one
            // further when it equals x.
            let at = cuts.partition_point(|c| go_less(c, &x));
            let found = cuts
                .get(at)
                .is_some_and(|&c| c == x || c.is_nan() && x.is_nan());
            at + usize::from(found)
        })
        .collect()
}

fn fk(f: f64) -> u64 {
    if f == 0.0 {
        0
    } else {
        f.to_bits()
    }
}

/// The different values numbered from 0.
fn codes(v: &[f64]) -> Vec<usize> {
    let mut seen: HashMap<u64, usize> = HashMap::new();
    v.iter()
        .map(|&x| {
            if x.is_nan() {
                // NaN is never found again in a Go map.
                let c = seen.len();
                seen.insert(u64::MAX - c as u64, c);
                return c;
            }
            let n = seen.len();
            *seen.entry(fk(x)).or_insert(n)
        })
        .collect()
}

fn ln(x: f64) -> f64 {
    gomath::log(x)
}

/// Go's `entropy`, in nats. Go adds in its map's order; this adds in the
/// values' order.
fn entropy(a: &[usize]) -> f64 {
    let mut n: BTreeMap<usize, usize> = BTreeMap::new();
    for &x in a {
        *n.entry(x).or_default() += 1;
    }
    let mut h = 0.0;
    for &c in n.values() {
        let p = c as f64 / a.len() as f64;
        h -= p * ln(p);
    }
    h
}

/// Go's `mutual`, in nats.
fn mutual(a: &[usize], b: &[usize]) -> f64 {
    let mut joint: BTreeMap<(usize, usize), usize> = BTreeMap::new();
    let mut na: HashMap<usize, usize> = HashMap::new();
    let mut nb: HashMap<usize, usize> = HashMap::new();
    for (&x, &y) in a.iter().zip(b) {
        *joint.entry((x, y)).or_default() += 1;
        *na.entry(x).or_default() += 1;
        *nb.entry(y).or_default() += 1;
    }
    let n = a.len() as f64;
    let mut m = 0.0;
    for (&(x, y), &c) in &joint {
        let pj = c as f64 / n;
        let (fa, fb) = (
            na.get(&x).copied().unwrap_or(1) as f64,
            nb.get(&y).copied().unwrap_or(1) as f64,
        );
        m += pj * ln(pj * n * n / (fa * fb));
    }
    m.max(0.0)
}

/// Places from 1, equal values sharing their average.
fn rank(v: &[f64]) -> Vec<f64> {
    let mut idx: Vec<usize> = (0..v.len()).collect();
    idx.sort_by(|&a, &b| go_cmp(v[a], v[b]));
    let mut out = vec![0.0; v.len()];
    let mut i = 0;
    while i < idx.len() {
        let mut j = i;
        while j < idx.len() && v[idx[j]] == v[idx[i]] {
            j += 1;
        }
        if j == i {
            // NaN equals nothing, not even itself: Go would loop here.
            j = i + 1;
        }
        let r = (i + j + 1) as f64 / 2.0;
        for &at in &idx[i..j] {
            out[at] = r;
        }
        i = j;
    }
    out
}

fn pearson(a: &[f64], b: &[f64]) -> f64 {
    let n = a.len() as f64;
    if a.is_empty() {
        return 0.0;
    }
    let (mut ma, mut mb) = (0.0, 0.0);
    for (x, y) in a.iter().zip(b) {
        ma += x;
        mb += y;
    }
    ma /= n;
    mb /= n;
    let (mut sab, mut saa, mut sbb) = (0.0, 0.0, 0.0);
    for (x, y) in a.iter().zip(b) {
        let (da, db) = (x - ma, y - mb);
        sab += da * db;
        saa += da * da;
        sbb += db * db;
    }
    if saa == 0.0 || sbb == 0.0 {
        return 0.0;
    }
    clamp(sab / (saa * sbb).sqrt(), -1.0, 1.0)
}

fn spearman(a: &[f64], b: &[f64]) -> f64 {
    pearson(&rank(a), &rank(b))
}

fn dot(a: &[f64], b: &[f64]) -> f64 {
    let mut s = 0.0;
    for (x, y) in a.iter().zip(b) {
        s += x * y;
    }
    s
}

fn axpy(a: f64, x: &[f64], y: &mut [f64]) {
    for (yi, xi) in y.iter_mut().zip(x) {
        *yi += a * xi;
    }
}

fn normalize(v: &mut [f64]) -> bool {
    let n = dot(v, v).sqrt();
    if n == 0.0 || n.is_nan() {
        return false;
    }
    for x in v.iter_mut() {
        *x /= n;
    }
    true
}

/// The two directions the rows of z (n × d) spread most along, and the share
/// of the spread they keep.
fn plane(z: &[f64], n: usize, d: usize, rng: &mut Rand) -> (Vec<f64>, Vec<f64>, f64) {
    let total: f64 = z.iter().fold(0.0, |s, v| s + v * v);
    let (v1, l1) = top_direction(z, n, d, None, rng);
    let (v2, l2) = top_direction(z, n, d, Some(&v1), rng);
    let kept = if total > 0.0 {
        clamp((l1 + l2) / total, 0.0, 1.0)
    } else {
        0.0
    };
    (v1, v2, kept)
}

fn top_direction(
    z: &[f64],
    n: usize,
    d: usize,
    not: Option<&[f64]>,
    rng: &mut Rand,
) -> (Vec<f64>, f64) {
    let mut v: Vec<f64> = (0..d).map(|_| rng.float64() - 0.5).collect();
    let mut u = vec![0.0; n];
    let mut l = 0.0;
    for _ in 0..100 {
        if let Some(not) = not {
            let a = -dot(&v, not);
            axpy(a, not, &mut v);
        }
        if !normalize(&mut v) {
            return (v, 0.0);
        }
        for (i, ui) in u.iter_mut().enumerate() {
            *ui = dot(&z[i * d..(i + 1) * d], &v);
        }
        let mut w = vec![0.0; d];
        for (i, &ui) in u.iter().enumerate() {
            axpy(ui, &z[i * d..(i + 1) * d], &mut w);
        }
        let next = dot(&w, &w).sqrt();
        v = w;
        if (next - l).abs() <= 1e-9 * next.max(1.0) {
            l = next;
            break;
        }
        l = next;
    }
    if let Some(not) = not {
        let a = -dot(&v, not);
        axpy(a, not, &mut v);
    }
    normalize(&mut v);
    let mut big = 0;
    for i in 0..v.len() {
        if v[i].abs() > v[big].abs() {
            big = i;
        }
    }
    if v.get(big).is_some_and(|&x| x < 0.0) {
        for x in v.iter_mut() {
            *x = -*x;
        }
    }
    (v, l)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn ranks_and_steps() {
        assert_eq!(rank(&[3.0, 1.0, 3.0, 2.0]), vec![3.5, 1.0, 3.5, 2.0]);
        assert_eq!(steps(&[1.0, 2.0, 2.0, 3.0, 4.0], 2), vec![0, 1, 1, 1, 1]);
        assert_eq!(codes(&[2.0, -0.0, 0.0, 2.0]), vec![0, 1, 1, 0]);
    }
}
