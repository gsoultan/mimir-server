// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Making a model as sure as it is right. One that says 90% should be right
//! nine times in ten; many, above all those that learned from few rows, are
//! surer than that.
//!
//! One number, found on rows the model didn't learn from, tones all of its
//! chances down or up together (temperature scaling, Guo et al. 2017). Which
//! answer is the likeliest stays the same, so it is right as often as before.
//! The number is a note in the model's file, and whatever opens the file
//! answers by it.

use std::sync::Arc;

use crate::error::Result;
use crate::module::Module;
use crate::tensors::Tensors;

/// The note that holds what a model's logits are multiplied by.
pub const SURENESS: &str = "mimir.sureness";

/// How far from 1 the number may be, either way, as a power of e.
const FURTHEST: f64 = 3.0;
/// How strongly it is held to 1, so that a few rows all answered right don't
/// make a model sure of everything: as the logarithm of a bell curve around
/// it, of this spread.
const SPREAD: f64 = 0.5;
/// A number this near 1, as a power of e, changes nothing anyone would see.
const NOTHING: f64 = 0.02;

/// What to multiply a model's logits by for its chances to fit what really
/// was, from its answers to rows it didn't learn from: `width` logits each, end
/// to end, and the place of each one's real answer. None when they are fine as
/// they are, or nothing can be told from them.
pub fn fit(logits: &[f32], width: usize, real: &[usize]) -> Option<f64> {
    if width < 2 || real.is_empty() || logits.len() != width * real.len() {
        return None;
    }
    // How surprised it is by the real answers with its logits times e^s, as
    // one curve with a single lowest point.
    let surprise = |s: f64| {
        let by = s.exp();
        let of = |(row, &real): (&[f32], &usize)| {
            let top = row.iter().fold(f32::NEG_INFINITY, |m, &v| m.max(v));
            let over = |v: f32| f64::from(v - top) * by;
            let sum: f64 = row.iter().map(|&v| over(v).exp()).sum();
            sum.ln() - row.get(real).map_or(0.0, |&v| over(v))
        };
        let all: f64 = logits.chunks_exact(width).zip(real).map(of).sum();
        all + 0.5 * (s / SPREAD).powi(2)
    };
    if !surprise(0.0).is_finite() {
        return None;
    }
    let (mut low, mut high) = (-FURTHEST, FURTHEST);
    while high - low > 1e-4 {
        let third = (high - low) / 3.0;
        if surprise(low + third) <= surprise(high - third) {
            high -= third;
        } else {
            low += third;
        }
    }
    let s = f64::midpoint(low, high);
    (s.abs() > NOTHING && surprise(s) < surprise(0.0)).then(|| s.exp())
}

/// Notes in a model what its logits are multiplied by.
pub fn note(t: &mut Tensors, by: f64) {
    t.notes.insert(SURENESS.to_owned(), format!("{by:.6}"));
}

/// What a model's logits are multiplied by, when that is noted.
pub fn noted(t: &Tensors) -> Option<f64> {
    let by: f64 = t.notes.get(SURENESS)?.parse().ok()?;
    (by.is_finite() && by > 0.0).then_some(by)
}

/// The model t holds, answering as t notes.
pub(crate) fn evened(model: Arc<dyn Module>, t: &Tensors) -> Arc<dyn Module> {
    match noted(t) {
        Some(by) => Arc::new(Evened {
            model,
            by: by as f32,
        }),
        None => model,
    }
}

/// A model whose logits are multiplied by a number.
struct Evened {
    model: Arc<dyn Module>,
    by: f32,
}

impl Module for Evened {
    fn width(&self) -> usize {
        self.model.width()
    }

    fn answers(&self) -> usize {
        self.model.answers()
    }

    fn run(&self, rows: &[f32], out: &mut [f32]) -> Result<()> {
        self.model.run(rows, out)?;
        out.iter_mut().for_each(|v| *v *= self.by);
        Ok(())
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use mimir_data::gorand::{Pcg, Rand};

    use super::*;
    use crate::answer::softmax;

    /// Answers whose real chances are the softmax of logits, said `loud` times
    /// too surely.
    fn said(rows: usize, loud: f32) -> (Vec<f32>, Vec<usize>) {
        let mut r = Rand::new(Pcg::new(3, 3));
        let (mut logits, mut real) = (Vec::new(), Vec::new());
        for _ in 0..rows {
            let row: Vec<f32> = (0..3).map(|_| r.float64() as f32 * 4.0).collect();
            let (mut at, mut left) = (0, r.float64() as f32);
            for p in softmax(&row) {
                if left < p {
                    break;
                }
                left -= p;
                at += 1;
            }
            real.push(at.min(2));
            logits.extend(row.iter().map(|v| v * loud));
        }
        (logits, real)
    }

    #[test]
    fn a_model_too_sure_of_itself_is_toned_down() {
        for (loud, want) in [(4.0, 0.25), (0.5, 2.0)] {
            let (logits, real) = said(5000, loud);
            let by = fit(&logits, 3, &real).unwrap();
            assert!((by / want - 1.0).abs() < 0.1, "{loud}: {by}");
        }
        // An honest one of many rows is hardly changed.
        let (logits, real) = said(20_000, 1.0);
        let by = fit(&logits, 3, &real).unwrap_or(1.0);
        assert!((by - 1.0).abs() < 0.05, "{by}");
    }

    #[test]
    fn a_few_right_answers_make_nothing_sure() {
        // Ten of ten right would fit best with endless sureness.
        let logits = [1.0, 0.0].repeat(10);
        let by = fit(&logits, 2, &[0; 10]).unwrap();
        assert!(by > 1.0 && by < 3.0, "{by}");
    }

    #[test]
    fn what_can_t_be_told_is_left_alone() {
        assert_eq!(fit(&[], 2, &[]), None);
        assert_eq!(fit(&[1.0], 1, &[0]), None);
        assert_eq!(fit(&[1.0, 2.0, 3.0], 2, &[0]), None);
        assert_eq!(fit(&[f32::NAN, 1.0], 2, &[0]), None);
    }

    #[test]
    fn a_note_that_makes_no_sense_changes_nothing() {
        let mut t = Tensors::new();
        assert_eq!(noted(&t), None);
        for bad in ["", "many", "0", "-1", "inf", "NaN"] {
            t.notes.insert(SURENESS.to_owned(), bad.to_owned());
            assert_eq!(noted(&t), None, "{bad}");
        }
        note(&mut t, 0.5);
        assert_eq!(noted(&t), Some(0.5));
    }
}
