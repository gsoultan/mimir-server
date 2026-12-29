// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What a model's numbers say (the plain parts of Go's `runtime.Result` and
//! `arch.FoundIn`): which labels are the likeliest, by what cut-off, and
//! what was found in a photo. It touches no files, threads or clocks, so a
//! browser and mimir-one read answers the way the server does.

/// One label and the chance of it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Guess {
    pub label: String,
    pub probability: f32,
}

/// The softmax of the logits v, computed as f64.
pub fn softmax(v: &[f32]) -> Vec<f32> {
    let m = v
        .iter()
        .fold(f64::NEG_INFINITY, |m, &x| m.max(f64::from(x)));
    let e: Vec<f64> = v.iter().map(|&x| (f64::from(x) - m).exp()).collect();
    let sum: f64 = e.iter().sum();
    e.iter().map(|x| (x / sum) as f32).collect()
}

/// The k likeliest labels, likeliest first; one without a name goes by its
/// number.
pub fn top(chances: &[f32], labels: &[String], k: usize) -> Vec<Guess> {
    let mut order: Vec<usize> = (0..chances.len()).collect();
    let p = |i: usize| chances.get(i).copied().unwrap_or(0.0);
    // Chances that aren't numbers go last, as Go's cmp.Compare puts them.
    let sure = |i: usize| {
        let p = p(i);
        if p.is_nan() {
            f32::NEG_INFINITY
        } else {
            p
        }
    };
    let by = |a: &usize, b: &usize| sure(*b).total_cmp(&sure(*a));
    if k < order.len() / 8 {
        // Only the first of many, such as a few items of a long catalog.
        // Ties keep their order, as a stable sort leaves them.
        order.select_nth_unstable_by(k, |a, b| by(a, b).then(a.cmp(b)));
        order.truncate(k);
        order.sort_unstable_by(|a, b| by(a, b).then(a.cmp(b)));
    } else {
        order.sort_by(by);
        order.truncate(k);
    }
    order
        .into_iter()
        .map(|i| Guess {
            label: labels.get(i).cloned().unwrap_or_else(|| i.to_string()),
            probability: p(i),
        })
        .collect()
}

/// Has a yes/no model say label whenever it gives it a chance of at least
/// percent in 100, instead of whichever of its two answers is the likelier.
/// The default, or a percent outside 1 to 99, is off.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Cutoff {
    pub label: String,
    pub percent: i32,
}

impl Cutoff {
    /// Whether it has a model answer by it.
    pub fn on(&self) -> bool {
        !self.label.is_empty() && (1..=99).contains(&self.percent)
    }

    /// Whether it applies to a model that answers one of labels: it is on,
    /// the model has exactly two answers, and label is one of them.
    pub fn fits(&self, labels: &[String]) -> bool {
        self.on() && labels.len() == 2 && labels.contains(&self.label)
    }

    /// Whether a chance p of the label reaches it. It counts p in whole
    /// steps of 1% the way a run's report does, so a model answers as the
    /// report's cut-off picture showed it would.
    pub fn says(&self, p: f32) -> bool {
        ((f64::from(p) * 100.0) as i32).min(99) >= self.percent
    }
}

/// [`top`] for a model that answers by cut-off c: when c fits labels, the
/// first guess is c's label if its chance reaches c, and the other one if
/// not. Every guess keeps its own chance; with c off it is [`top`].
pub fn top_with(chances: &[f32], labels: &[String], k: usize, c: &Cutoff) -> Vec<Guess> {
    if !c.fits(labels) || chances.len() != 2 {
        return top(chances, labels, k);
    }
    let mut gs = top(chances, labels, 2);
    let at = labels.iter().position(|l| *l == c.label);
    let say = at.and_then(|i| chances.get(i)).is_some_and(|&p| c.says(p));
    if say != gs.first().is_some_and(|g| g.label == c.label) {
        gs.reverse();
    }
    gs.truncate(k);
    gs
}

/// The least a thing found in a photo scores to be shown.
pub const FIND_THRESHOLD: f32 = 0.3;

/// Something found in a photo, and where, as shares of the photo.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Found {
    pub label: String,
    pub score: f32,
    pub left: f32,
    pub top: f32,
    pub width: f32,
    pub height: f32,
}

/// Reads the output of a model that finds things for one photo, six numbers
/// for each: the things scoring at least [`FIND_THRESHOLD`], surest first,
/// their boxes kept within the photo.
pub fn found(out: &[f32], labels: &[String]) -> Vec<Found> {
    let mut all: Vec<Found> = out
        .as_chunks::<6>()
        .0
        .iter()
        .filter_map(|&[score, class, x, y, w, h]| {
            let known = score >= FIND_THRESHOLD && class > -1.0;
            if !known {
                return None;
            }
            let label = labels.get(class as usize)?.clone();
            let (left, top) = (x.max(0.0), y.max(0.0));
            let (right, bottom) = ((x + w).min(1.0), (y + h).min(1.0));
            (right > left && bottom > top).then_some(Found {
                label,
                score,
                left,
                top,
                width: right - left,
                height: bottom - top,
            })
        })
        .collect();
    all.sort_by(|a, b| b.score.total_cmp(&a.score));
    all
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn names(l: &[&str]) -> Vec<String> {
        l.iter().map(|&s| s.to_owned()).collect()
    }

    #[test]
    fn a_cut_off_changes_what_a_yes_no_model_says() {
        let labels = names(&["stays", "leaves"]);
        let at = |label: &str, percent| Cutoff {
            label: label.into(),
            percent,
        };
        for (p, c, want) in [
            (0.29, at("leaves", 30), "stays"),
            (0.30, at("leaves", 30), "leaves"),
            (0.45, at("leaves", 30), "leaves"),
            (0.9, at("leaves", 30), "leaves"),
            (0.8, at("leaves", 85), "stays"),
            (0.6, at("stays", 35), "stays"),
            (0.45, Cutoff::default(), "stays"),
            (0.45, at("leaves", 0), "stays"),
            (0.45, at("leaves", 100), "stays"),
            (0.45, at("maybe", 10), "stays"),
            (1.0, at("leaves", 99), "leaves"),
            (0.0, at("leaves", 1), "stays"),
        ] {
            let gs = top_with(&[1.0 - p, p], &labels, 3, &c);
            assert_eq!((gs.len(), gs[0].label.as_str()), (2, want), "{p} {c:?}");
            for g in &gs {
                let own = if g.label == "leaves" { p } else { 1.0 - p };
                assert_eq!(g.probability, own);
            }
            assert_eq!(top_with(&[1.0 - p, p], &labels, 1, &c)[0].label, want);
        }
        // More than two answers: the cut-off doesn't apply.
        let gs = top_with(&[0.5, 0.3, 0.2], &names(&["a", "b", "c"]), 3, &at("c", 10));
        assert_eq!(gs[0].label, "a");
    }

    #[test]
    fn the_likeliest_come_first_and_ties_keep_their_order() {
        let labels = names(&["a", "b"]);
        let few = top(&[0.2, 0.5, 0.3], &labels, 9);
        let said: Vec<&str> = few.iter().map(|g| g.label.as_str()).collect();
        assert_eq!(said, ["b", "2", "a"]);
        // A few of many are found without sorting them all.
        let many: Vec<f32> = (0..1000).map(|i| ((i * 7) % 10) as f32).collect();
        let all: Vec<String> = top(&many, &[], 1000).into_iter().map(|g| g.label).collect();
        let some: Vec<String> = top(&many, &[], 20).into_iter().map(|g| g.label).collect();
        assert_eq!(all[..20], some[..]);
        assert!(top(&[f32::NAN, 0.1], &[], 2)[0].label == "1");
        assert!(top(&[], &[], 3).is_empty() && top(&[1.0], &[], 0).is_empty());
    }

    #[test]
    fn things_found_stay_within_the_photo() {
        let labels = names(&["cup"]);
        let out = [
            0.5, 0.0, -0.1, 0.2, 0.4, 0.3, // over the left edge
            0.9, 0.0, 0.5, 0.5, 0.9, 0.1, // over the right edge
            0.2, 0.0, 0.0, 0.0, 1.0, 1.0, // not sure enough
            0.9, 4.0, 0.0, 0.0, 1.0, 1.0, // no such label
            0.9, 0.0, 1.2, 0.0, 1.0, 1.0, // outside
        ];
        let f = found(&out, &labels);
        assert_eq!(f.len(), 2);
        assert_eq!((f[0].left, f[0].width), (0.5, 0.5));
        assert!(f[1].left == 0.0 && (f[1].width - 0.3).abs() < 1e-6);
    }
}
