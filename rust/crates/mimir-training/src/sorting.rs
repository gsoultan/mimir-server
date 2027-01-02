// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Where photos that are in no folder yet belong, going by those that are.
//!
//! The folders are told apart as [`misplaced`](crate::misplaced) does it. What
//! the lines say of a photo in none is a guess, and how well such guesses go
//! shows in what they say of the photos that were sorted already, each as
//! though it had not been. Someone is asked about those least told apart first,
//! which teach a model the most: with 120 answers about photos from a satellite
//! the rest were guessed as well as with 300 about any.
//!
//! What is sure is put in together, once someone has seen those of it that are
//! least like what is in the folder. When these are right so are the others,
//! and a kind of thing that has no folder yet is among them, as it looks like
//! none. Going on this way, 400 photos of 10 kinds of flowers that were in no
//! folder at all took 139 taps to sort, and none ended in a wrong one; 2,996
//! from a satellite took 941, and about 1 in a thousand did
//! (`examples/sorting.rs`).
//!
//! As only the hard ones are asked about, how many of the guesses about those
//! were right says little of the others. So it is how likely a guess is to be
//! right by how far apart its first two answers are that is learned.

use crate::error::Result;
use crate::misplaced::{odd, Lines, Said, Sight, SHOWS};

/// How many answers a guess names.
pub const LIKES: usize = 3;

/// How much better than by chance the sorted photos have to be told apart, from
/// 0 to 1, for a guess to mean anything.
const BETTER: f64 = 0.4;

/// How likely a guess has to be right to be sure. Someone looks at the least
/// usual ones before any are put in, so most of these may be right, not all.
const SURE: f64 = 0.9;

/// The fewest sorted photos that say how likely that is.
const FEW: usize = 20;

/// What keeps the odds from being as steep as can be when they are clear, and
/// the most steps to find them.
const HOLD: f64 = 1e-3;
const STEPS: usize = 50;

/// How much being told apart counts beside looking like what is in the folder,
/// in how usual a photo is there, and the share of those in it that are less
/// usual than a sure one may be.
const TOLD: f64 = 0.2;
const UNUSUAL: f64 = 0.05;

/// The most photos that new ones are kept different from.
const DIFFERENT: usize = 200;

/// Where a photo probably belongs.
#[derive(Clone, Debug, PartialEq)]
pub struct Guess {
    /// The answers it looks like, the likeliest first.
    pub likes: Vec<usize>,
    /// How much more so the first than the second.
    pub apart: f64,
    /// How much it is like the photos that are under the first.
    pub usual: f64,
    /// Whether it surely belongs there.
    pub sure: bool,
}

/// The sum of what is seen under each answer, which points to its middle.
struct Middles(Vec<Vec<f64>>);

impl Middles {
    fn of(sorted: &[(&Sight, usize)], answers: usize) -> Result<Middles> {
        let wide = sorted.first().map_or(0, |(s, _)| s.len());
        let mut sums = vec![vec![0.0; wide]; answers];
        let mut seen = vec![0.0; wide];
        for (sight, answer) in sorted {
            sight.numbers(&mut seen);
            let sum = sums.get_mut(*answer).ok_or_else(odd)?;
            sum.iter_mut().zip(&seen).for_each(|(sum, v)| *sum += v);
        }
        Ok(Middles(sums))
    }

    /// How near a photo is to the middle of an answer, from 0 to 1, without the
    /// photo itself when it is one of those.
    fn near(&self, sight: &Sight, answer: usize, among: bool) -> f64 {
        let Some(sum) = self.0.get(answer) else {
            return 0.0;
        };
        let mut seen = vec![0.0; sum.len()];
        sight.numbers(&mut seen);
        let own = if among { 1.0 } else { 0.0 };
        let (mut with, mut length) = (0.0, 0.0);
        for (v, sum) in seen.iter().zip(sum) {
            let rest = sum - own * v;
            with += v * rest;
            length += rest * rest;
        }
        if length > 0.0 {
            with / length.sqrt()
        } else {
            0.0
        }
    }
}

/// Guesses where each of `rest` belongs: what is seen in it, and in the sorted
/// photos with which of `answers` each of these is under. None when the folders
/// don't say yet, as there are too few photos in them or they look the same.
pub fn guess(
    sorted: &[(&Sight, usize)],
    answers: usize,
    rest: &[&Sight],
) -> Result<Option<Vec<Guess>>> {
    let mut each = vec![0_usize; answers];
    for (_, answer) in sorted {
        *each.get_mut(*answer).ok_or_else(odd)? += 1;
    }
    let shown = |answer: usize| each.get(answer).is_some_and(|&n| n >= SHOWS);
    let many = (0..answers).filter(|&a| shown(a)).count();
    if many < 2 {
        return Ok(None);
    }
    let lines = Lines::drawn(sorted, &each)?;
    let said = lines.say(sorted)?;
    if better(sorted, &said, &each, many) < BETTER {
        return Ok(None);
    }

    let middles = Middles::of(sorted, answers)?;
    let right = sorted.iter().zip(&said).filter(|(_, s)| s.own > s.other);
    let mut usual: Vec<f64> = right
        .map(|((sight, answer), s)| middles.near(sight, *answer, true) + TOLD * s.own)
        .collect();
    usual.sort_by(f64::total_cmp);
    let unusual = (usual.len() as f64 * UNUSUAL) as usize;
    let unusual = usual.get(unusual).copied().unwrap_or(f64::INFINITY);
    let odds = Odds::of(&said);

    let guesses = lines.of_others(rest, |sight, shares| {
        let mut all: Vec<(usize, f64)> = shares
            .iter()
            .copied()
            .enumerate()
            .filter(|(a, _)| each.get(*a).is_some_and(|&n| n > 0))
            .collect();
        all.sort_by(|a, b| b.1.total_cmp(&a.1));
        let (first, share) = all.first().copied().unwrap_or_default();
        let more = share - all.get(1).map_or(0.0, |(_, share)| *share);
        let usual = middles.near(sight, first, false) + TOLD * share;
        Guess {
            likes: all.iter().take(LIKES).map(|(a, _)| *a).collect(),
            apart: more,
            usual,
            sure: shown(first) && odds.right(more) >= SURE && usual >= unusual,
        }
    })?;
    Ok(Some(guesses))
}

/// How much better than by chance the sorted photos are told apart, each answer
/// that is shown counting the same.
fn better(sorted: &[(&Sight, usize)], said: &[Said], each: &[usize], many: usize) -> f64 {
    let mut right = vec![0_usize; each.len()];
    for ((_, answer), s) in sorted.iter().zip(said) {
        if let Some(right) = right.get_mut(*answer) {
            *right += usize::from(s.own > s.other);
        }
    }
    let shares = right.iter().zip(each).filter(|(_, &n)| n >= SHOWS);
    let sum: f64 = shares.map(|(&right, &n)| right as f64 / n as f64).sum();
    let chance = (many as f64).recip();
    (sum / many as f64 - chance) / (1.0 - chance)
}

/// How likely the first answer is right, by how much more so it is than the
/// second. It is drawn through what the sorted photos show, and holds although
/// these are mostly hard ones, as those are what someone is asked about: how
/// many of them are right would say too little of the easy ones that are left.
struct Odds {
    from: f64,
    by: f64,
}

impl Odds {
    fn of(said: &[Said]) -> Odds {
        let all: Vec<(f64, bool)> = said
            .iter()
            .map(|s| match s.own > s.other {
                true => (s.own - s.other, true),
                false => (s.other - s.own.max(s.third), false),
            })
            .collect();
        if all.len() < FEW {
            return Odds {
                from: f64::NEG_INFINITY,
                by: 0.0,
            };
        }
        let right = all.iter().filter(|(_, is)| *is).count() as f64;
        let wrong = all.len() as f64 - right;
        // As though one more had been right and one wrong (Platt, 1999), so
        // that few photos never say that all of them will be.
        let is = (right + 1.0) / (right + 2.0);
        let isnt = (wrong + 2.0).recip();
        let wide = all.iter().map(|(apart, _)| apart).sum::<f64>() / all.len() as f64;
        let wide = wide.max(f64::EPSILON);
        let points: Vec<(f64, f64)> = all
            .iter()
            .map(|(apart, right)| (apart / wide, if *right { is } else { isnt }))
            .collect();
        let off = |from: f64, by: f64| {
            let each = points.iter().map(|(x, share)| {
                let at = from + by * x;
                at.max(0.0) + (-at.abs()).exp().ln_1p() - share * at
            });
            each.sum::<f64>() + HOLD * by * by
        };
        let (mut from, mut by) = (0.0, 1.0);
        let mut now = off(from, by);
        for _ in 0..STEPS {
            let (mut down, mut along) = (0.0, 2.0 * HOLD * by);
            let (mut a, mut b, mut c) = (HOLD, 0.0, 2.0 * HOLD);
            for (x, share) in &points {
                let p = likely(from + by * x);
                let bend = p * (1.0 - p);
                down += p - share;
                along += (p - share) * x;
                a += bend;
                b += bend * x;
                c += bend * x * x;
            }
            // Never zero: a and c have something held in them.
            let flat = a * c - b * b;
            let (to, turn) = ((c * down - b * along) / flat, (a * along - b * down) / flat);
            // A step that overshoots is halved until it helps.
            let mut step = 1.0;
            let mut next = off(from - to, by - turn);
            while next > now && step > 1e-4 {
                step /= 2.0;
                next = off(from - step * to, by - step * turn);
            }
            let better = now - next;
            if better.is_nan() || better <= 0.0 {
                break;
            }
            (from, by, now) = (from - step * to, by - step * turn, next);
            if better < 1e-9 {
                break;
            }
        }
        Odds {
            from,
            by: by / wide,
        }
    }

    fn right(&self, apart: f64) -> f64 {
        likely(self.from + self.by * apart)
    }
}

fn likely(at: f64) -> f64 {
    (1.0 + (-at).exp()).recip()
}

/// Up to `n` of `rest` that look the least like each other and like the sorted
/// ones, as their places in it: where nothing says what is what yet, each kind
/// of thing comes up soon this way, a rare one too.
#[must_use]
pub fn varied(sorted: &[&Sight], rest: &[&Sight], n: usize) -> Vec<usize> {
    let wide = rest.first().map_or(0, |s| s.len());
    let numbers = |sight: &Sight| {
        let mut seen = vec![0.0; wide];
        sight.numbers(&mut seen);
        seen
    };
    let like = |a: &[f64], b: &[f64]| a.iter().zip(b).map(|(a, b)| a * b).sum::<f64>();
    let rest: Vec<Vec<f64>> = rest.iter().map(|s| numbers(s)).collect();
    // How much each is like the one of the others it is most like.
    let mut most = vec![f64::MIN; rest.len()];
    let beside = |other: &[f64], most: &mut Vec<f64>| {
        for (most, seen) in most.iter_mut().zip(&rest) {
            *most = most.max(like(seen, other));
        }
    };
    let step = sorted.len().div_ceil(DIFFERENT).max(1);
    for sight in sorted.iter().step_by(step) {
        beside(&numbers(sight), &mut most);
    }
    let mut picked: Vec<usize> = Vec::with_capacity(n.min(rest.len()));
    if sorted.is_empty() {
        // The most ordinary one, so that an odd one doesn't come first.
        let mut middle = vec![0.0; wide];
        for seen in &rest {
            middle.iter_mut().zip(seen).for_each(|(m, v)| *m += v);
        }
        let near = rest.iter().map(|seen| like(seen, &middle)).enumerate();
        let ordinary = near.max_by(|a, b| a.1.total_cmp(&b.1));
        if let Some((i, seen)) = ordinary.and_then(|(i, _)| Some((i, rest.get(i)?))) {
            picked.push(i);
            beside(seen, &mut most);
        }
    }
    while picked.len() < n.min(rest.len()) {
        let left = most.iter().enumerate().filter(|(i, _)| !picked.contains(i));
        let Some((i, _)) = left.min_by(|a, b| a.1.total_cmp(b.1)) else {
            break;
        };
        picked.push(i);
        if let Some(seen) = rest.get(i) {
            beside(seen, &mut most);
        }
    }
    picked
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    /// Photo `i` of answer `of`: each answer has a thing of its own, and every
    /// photo something that no other has.
    fn sight(of: usize, i: usize, apart: f32) -> Sight {
        let mut seen = vec![0.2_f32; 32];
        seen[of] += apart;
        seen[8 + (i * 7 + of * 3) % 24] += 1.0;
        seen[8 + (i * 5 + of) % 24] += 0.5;
        Sight::of(&seen).unwrap()
    }

    fn photos(answers: usize, n: usize, apart: f32) -> Vec<(Sight, usize)> {
        let all = (0..n).flat_map(|i| (0..answers).map(move |a| (sight(a, i, apart), a)));
        all.collect()
    }

    fn told(sorted: &[(Sight, usize)], answers: usize, rest: &[Sight]) -> Option<Vec<Guess>> {
        let sorted: Vec<(&Sight, usize)> = sorted.iter().map(|(s, a)| (s, *a)).collect();
        guess(&sorted, answers, &rest.iter().collect::<Vec<_>>()).unwrap()
    }

    #[test]
    fn where_photos_belong_is_guessed() {
        let sorted = photos(3, 40, 3.0);
        let rest: Vec<Sight> = (0..30).map(|i| sight(i % 3, 50 + i, 3.0)).collect();
        let guesses = told(&sorted, 3, &rest).unwrap();
        for (i, g) in guesses.iter().enumerate() {
            assert_eq!((g.likes[0], g.likes.len()), (i % 3, 3), "{g:?}");
        }
        assert!(guesses.iter().filter(|g| g.sure).count() > 20);

        // A thing that has no folder isn't sure to be in one of these, nor is
        // one that is halfway between two.
        let half = {
            let mut seen = vec![0.2_f32; 32];
            (seen[0], seen[1]) = (1.7, 1.7);
            Sight::of(&seen).unwrap()
        };
        let guesses = told(&sorted, 3, &[sight(5, 1, 3.0), half]).unwrap();
        assert!(guesses.iter().all(|g| !g.sure), "{guesses:?}");
        assert!(guesses[1].apart < 0.1 && !guesses[1].likes[..2].contains(&2));
    }

    #[test]
    fn nothing_is_guessed_before_the_folders_say_something() {
        let rest = [sight(0, 90, 3.0)];
        // Too few in them, and too much alike.
        assert_eq!(told(&photos(3, 4, 3.0), 3, &rest), None);
        assert_eq!(told(&photos(3, 40, 0.0), 3, &rest), None);
        assert_eq!(told(&[], 0, &rest), None);
        // With a few of each there are guesses, and none is sure.
        let guesses = told(&photos(3, 6, 3.0), 3, &rest).unwrap();
        assert_eq!((guesses[0].likes[0], guesses[0].sure), (0, false));
        // A folder without photos is never named.
        let guesses = told(&photos(3, 40, 3.0), 5, &rest).unwrap();
        assert!(guesses[0].likes.iter().all(|&a| a < 3));
    }

    #[test]
    fn easy_ones_are_sure_though_hard_ones_were_asked_about() {
        let said = |own: f64, other: f64| Said {
            own,
            other,
            third: 0.0,
            ..Said::default()
        };
        let mut all = Vec::new();
        for i in 0..60 {
            let more = 0.03 + f64::from(i % 5) / 100.0;
            all.push(match i % 3 {
                0 => said(0.4, 0.4 + more),
                _ => said(0.4 + more, 0.4),
            });
        }
        all.extend((0..15).map(|i| said(0.8 + f64::from(i) / 100.0, 0.2)));
        let odds = Odds::of(&all);
        assert!(odds.right(0.6) > 0.95, "{}", odds.right(0.6));
        assert!((0.4..0.8).contains(&odds.right(0.05)));
        // All of them right, and too few of them.
        let odds = Odds::of(&all[60..]);
        assert!(odds.right(0.6) < SURE);
        let clear: Vec<Said> = (0..30).map(|_| said(0.9, 0.1)).collect();
        assert!(Odds::of(&clear).right(0.8) > SURE);
    }

    #[test]
    fn each_kind_comes_up_soon() {
        // Ninety of one, and one of each other.
        let mut rest: Vec<Sight> = (0..90).map(|i| sight(0, i, 3.0)).collect();
        rest.extend((1..4).map(|a| sight(a, 1, 3.0)));
        let all: Vec<&Sight> = rest.iter().collect();
        let first = varied(&[], &all, 12);
        assert_eq!(first.len(), 12);
        assert!((90..93).all(|i| first.contains(&i)), "{first:?}");
        // Those sorted already don't come up again in another shape.
        let more = varied(&all[90..], &all[..90], 5);
        assert_eq!(more.len(), 5);
        assert!(varied(&all, &[], 5).is_empty());
        assert_eq!(varied(&[], &all[..3], 12).len(), 3);
    }
}
