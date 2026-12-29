// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Learning what marks a detail: a softmax over the stretches of each text
//! that could be it, and nothing.

use std::collections::HashMap;

use mimir_data::gorand::{Pcg, Rand};

/// The most clues a detail is judged by, the commonest.
const MOST_CLUES: usize = 4000;
/// How many times learning goes over the texts.
const PASSES: usize = 40;
/// How far each step goes, and how much weights are held down.
const RATE: f64 = 0.3;
const HOLD: f64 = 1e-4;

/// Clues by number, so that each is kept as text once.
#[derive(Default)]
pub struct Clues {
    number: HashMap<String, u32>,
}

impl Clues {
    /// The number of a clue.
    pub fn number(&mut self, clue: &str) -> u32 {
        if let Some(n) = self.number.get(clue) {
            return *n;
        }
        let n = u32::try_from(self.number.len()).unwrap_or(u32::MAX);
        self.number.insert(clue.to_owned(), n);
        n
    }
}

/// A text a detail is learned from: the clues of each stretch that could
/// be it, by number, and which one is; none when the text doesn't hold it.
#[derive(Default)]
pub struct Text {
    pub stretches: Vec<Vec<u32>>,
    pub answer: Option<usize>,
}

/// How much each clue says a stretch is the detail, and how much nothing
/// in a text is.
#[derive(Default)]
pub struct Weights {
    pub clues: HashMap<String, f64>,
    pub none: f64,
}

/// The chance of each of some scores, by a softmax over them and none's,
/// with the place of the highest, if any is above none's. The chances are
/// written to scores; none's is given.
pub fn chances(scores: &mut [f64], none: f64) -> (Option<usize>, f64) {
    let (mut best, mut most) = (None, none);
    for (i, s) in scores.iter().enumerate() {
        if *s > most {
            (best, most) = (Some(i), *s);
        }
    }
    let of_none = (none - most).exp();
    scores.iter_mut().for_each(|s| *s = (*s - most).exp());
    let sum = scores.iter().fold(of_none, |sum, s| sum + s);
    scores.iter_mut().for_each(|s| *s /= sum);
    (best, of_none / sum)
}

/// One weight, with the sum of the squares of its steps so far, by which
/// AdaGrad makes them smaller.
#[derive(Clone, Default)]
struct Weight {
    is: f64,
    squares: f64,
}

impl Weight {
    fn step(&mut self, gradient: f64) {
        self.squares += gradient * gradient;
        self.is -= RATE * gradient / (self.squares + 1e-8).sqrt();
    }
}

/// Fits weights to texts. Only clues seen at least twice are kept.
pub fn learn(clues: &Clues, texts: &[&Text]) -> Weights {
    let mut count = vec![0usize; clues.number.len()];
    let all = || texts.iter().flat_map(|t| t.stretches.iter().flatten());
    for c in all() {
        if let Some(n) = count.get_mut(*c as usize) {
            *n += 1;
        }
    }
    let seen = |c: u32| count.get(c as usize).copied().unwrap_or(0);
    let mut kept: Vec<(&str, u32)> = clues
        .number
        .iter()
        .filter(|(_, c)| seen(**c) >= 2)
        .map(|(name, c)| (name.as_str(), *c))
        .collect();
    kept.sort_unstable_by(|a, b| seen(b.1).cmp(&seen(a.1)).then_with(|| a.0.cmp(b.0)));
    kept.truncate(MOST_CLUES);
    let mut place = vec![None; count.len()];
    for (i, (_, c)) in kept.iter().enumerate() {
        if let Some(p) = place.get_mut(*c as usize) {
            *p = Some(i);
        }
    }
    // Each stretch's clues as places among those kept.
    let rows: Vec<Vec<Vec<usize>>> = texts
        .iter()
        .map(|t| {
            let of = |s: &Vec<u32>| {
                s.iter()
                    .filter_map(|c| place.get(*c as usize).copied().flatten())
                    .collect()
            };
            t.stretches.iter().map(of).collect()
        })
        .collect();
    let mut weights = vec![Weight::default(); kept.len()];
    let mut none = Weight::default();
    let order = Rand::new(Pcg::new(113, 127)).perm(texts.len());
    let mut scores = Vec::new();
    for _ in 0..PASSES {
        for &i in &order {
            let (Some(row), Some(text)) = (rows.get(i), texts.get(i)) else {
                continue;
            };
            scores.clear();
            scores.extend(row.iter().map(|s| {
                let own = s.iter().filter_map(|j| weights.get(*j));
                own.map(|w| w.is).sum::<f64>()
            }));
            let (_, nothing) = chances(&mut scores, none.is);
            // The gradient of the log loss: the chance, less 1 for the
            // answer.
            let less = |right: bool| if right { 1.0 } else { 0.0 };
            none.step(nothing - less(text.answer.is_none()));
            for (s, (own, chance)) in row.iter().zip(&scores).enumerate() {
                let gradient = chance - less(text.answer == Some(s));
                for j in own {
                    if let Some(w) = weights.get_mut(*j) {
                        w.step(gradient + HOLD * w.is);
                    }
                }
            }
        }
    }
    let round = |v: f64| (v * 1e4).round() / 1e4;
    Weights {
        clues: kept
            .iter()
            .zip(&weights)
            .filter(|(_, w)| w.is.abs() > 1e-4)
            .map(|((name, _), w)| ((*name).to_owned(), round(w.is)))
            .collect(),
        none: none.is,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chances_add_up() {
        let mut s = [1.0, 3.0, 2.0];
        let (best, none) = chances(&mut s, 0.0);
        assert_eq!(best, Some(1));
        assert!((s.iter().sum::<f64>() + none - 1.0).abs() < 1e-12);
        assert!(s[1] > s[2] && s[2] > s[0] && s[0] > none);
        assert_eq!(chances(&mut [], 0.5), (None, 1.0));
        // One no surer than nothing isn't it.
        assert_eq!(chances(&mut [0.5], 0.5), (None, 0.5));
    }

    #[test]
    fn learns_the_word_before() {
        let mut clues = Clues::default();
        let (order, total, seen_once) = (
            clues.number("before=order"),
            clues.number("before=total"),
            clues.number("before=oddly"),
        );
        let mut texts: Vec<Text> = (0..40)
            .map(|i| Text {
                stretches: vec![vec![total], vec![order]],
                answer: (i % 4 != 0).then_some(1),
            })
            .collect();
        for t in texts.iter_mut().step_by(4) {
            t.stretches.pop();
        }
        if let Some(t) = texts.first_mut() {
            t.stretches.push(vec![seen_once]);
        }
        let w = learn(&clues, &texts.iter().collect::<Vec<_>>());
        assert!(w.clues["before=order"] > 1.0 && w.clues["before=total"] < -1.0);
        assert!(!w.clues.contains_key("before=oddly"));
    }
}
