// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Photos that are probably under the wrong answer, found before anything is
//! taught.
//!
//! What a network that knows a great many photos sees in each
//! ([`eyes`](mimir_arch::starting::eyes)) is told apart by straight lines
//! between the answers (least squares, each answer counting the same however
//! many photos it has). What the lines say of a photo is worked out as though
//! they had been drawn without it, which takes no second drawing, so that no
//! photo vouches for the folder it is in. One is doubted when it is nearly as
//! much more like another answer as photos mostly are more like their own.
//!
//! With five in a hundred put under a wrong answer on purpose, it finds 90 in a
//! hundred of them among 700 photos of 10 kinds of flowers, and doubts no other.
//! Among 2,996 from a satellite it finds 85 in a hundred and doubts 22 others;
//! among 2,040 of 102 kinds of flowers, 94 in a hundred and 48 others, which
//! mostly do look like the kind they are taken for (`examples/misplaced.rs`).

use std::thread;

use ferrostat::linalg::{dot, norm2, Cholesky, Matrix};

use crate::error::{Error, Result};

/// How much the lines are kept from bending to single photos, where the photos
/// are as far from their average as 1 and each counts as 1.
const CALM: f64 = 1.0;

/// How many times as much more like another answer a photo has to be as the
/// photos that are like their own are more like that. From 1 to 0.6, one in ten
/// more of the misplaced ones are found, and four times as many others doubted.
const SURE: f64 = 0.8;

/// The share of the photos, each answer counting the same, that have to be most
/// like their own answer for the others to mean anything. With fewer, more than
/// one in twenty photos would be doubted for no reason.
const CLEAR: f64 = 2.0 / 3.0;

/// The fewest photos that show what an answer looks like.
pub(crate) const SHOWS: usize = 5;

/// How many photos are worked on together, and in how many threads.
const TOGETHER: usize = 256;
const AT_ONCE: usize = 4;

/// What is seen in a photo, in few bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sight(Box<[u8]>);

impl Sight {
    /// Of how much there is of each thing looked for. None when there is
    /// nothing of any.
    pub fn of(seen: &[f32]) -> Option<Sight> {
        // The roots, so that one thing seen strongly doesn't drown the rest.
        let roots = || seen.iter().map(|v| v.max(0.0).sqrt());
        let most = roots().fold(0.0_f32, f32::max);
        if !most.is_finite() || most <= 0.0 {
            return None;
        }
        Some(Sight(
            roots().map(|v| (v * 255.0 / most).round() as u8).collect(),
        ))
    }

    /// How many things are looked for.
    pub(crate) fn len(&self) -> usize {
        self.0.len()
    }

    /// As numbers whose squares add up to 1.
    pub(crate) fn numbers(&self, to: &mut [f64]) {
        for (to, &v) in to.iter_mut().zip(&self.0) {
            *to = f64::from(v);
        }
        let length = norm2(to);
        if length > 0.0 {
            to.iter_mut().for_each(|v| *v /= length);
        }
    }
}

/// A photo that is probably under the wrong answer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Doubt {
    /// Which photo.
    pub photo: usize,
    /// The answer it looks like.
    pub like: usize,
    /// How much so: 1 is as much as photos mostly are like their own.
    pub sure: f64,
}

/// What looking at photos under their answers comes to.
#[derive(Clone, Debug, PartialEq)]
pub struct Found {
    /// The doubted ones, the surest first. Empty when they aren't `clear`.
    pub doubts: Vec<Doubt>,
    /// Whether the answers can be told apart well enough to say.
    pub clear: bool,
    /// For each answer the photo that is most like it, of its own.
    pub typical: Vec<Option<usize>>,
}

/// What the lines say of one photo.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Said {
    /// How much it is like the answer it is under.
    pub own: f64,
    /// The other answer it is most like, and how much.
    pub like: usize,
    pub other: f64,
    /// How much it is like the one after that.
    pub third: f64,
}

/// Looks for those of `photos` that are under the wrong answer: what is seen in
/// each, and which of `answers` it is under.
pub fn misplaced(photos: &[(&Sight, usize)], answers: usize) -> Result<Found> {
    let mut each = vec![0_usize; answers];
    for (_, answer) in photos {
        *each.get_mut(*answer).ok_or_else(odd)? += 1;
    }
    let mut found = Found {
        doubts: Vec::new(),
        clear: false,
        typical: vec![None; answers],
    };
    if each.iter().filter(|&&n| n >= SHOWS).count() < 2 {
        return Ok(found);
    }
    let said = Lines::drawn(photos, &each)?.say(photos)?;

    // How many of each answer are most like it, and how much more so.
    let mut right = vec![0_usize; answers];
    let mut more = Vec::with_capacity(photos.len());
    let mut best = vec![f64::MIN; answers];
    for (i, (s, (_, answer))) in said.iter().zip(photos).enumerate() {
        if s.own <= s.other {
            continue;
        }
        more.push(s.own - s.other);
        *right.get_mut(*answer).ok_or_else(odd)? += 1;
        let best = best.get_mut(*answer).ok_or_else(odd)?;
        if s.own > *best {
            *best = s.own;
            *found.typical.get_mut(*answer).ok_or_else(odd)? = Some(i);
        }
    }
    let shares = right.iter().zip(&each).filter(|(_, &n)| n >= SHOWS);
    let shares = shares.map(|(&right, &n)| right as f64 / n as f64);
    let (sum, n) = shares.fold((0.0, 0.0), |(sum, n), share| (sum + share, n + 1.0));
    found.clear = sum / n >= CLEAR;
    if !found.clear {
        return Ok(found);
    }
    let middle = more.len() / 2;
    let (_, usual, _) = more.select_nth_unstable_by(middle, f64::total_cmp);
    let usual = *usual;
    let doubts = said.iter().enumerate().filter_map(|(photo, s)| {
        let sure = (s.other - s.own) / usual;
        let shown = each.get(s.like).is_some_and(|&n| n >= SHOWS);
        (shown && sure >= SURE).then_some(Doubt {
            photo,
            like: s.like,
            sure,
        })
    });
    found.doubts = doubts.collect();
    found.doubts.sort_by(|a, b| b.sure.total_cmp(&a.sure));
    Ok(found)
}

pub(crate) fn odd() -> Error {
    Error::Other("a photo's answer isn't one of the answers".into())
}

/// The lines between the answers.
pub(crate) struct Lines {
    /// The average of what is seen, and one over how far photos are from it.
    middle: Vec<f64>,
    scale: f64,
    /// How much each photo of an answer counts.
    counts: Vec<f64>,
    /// How an answer's share grows with what is seen, a column for each.
    slopes: Matrix,
    /// The inverse of how what is seen goes together.
    inverse: Matrix,
    /// The share an answer has to begin with.
    base: f64,
    /// How many photos there are.
    photos: f64,
}

impl Lines {
    pub(crate) fn drawn(photos: &[(&Sight, usize)], each: &[usize]) -> Result<Lines> {
        let wide = photos.first().map_or(0, |(s, _)| s.0.len());
        let n = photos.len() as f64;
        let used = each.iter().filter(|&&n| n > 0).count() as f64;
        let counts = each.iter().map(|&of| match of {
            0 => 0.0,
            of => n / (used * of as f64),
        });
        let counts: Vec<f64> = counts.collect();

        // The sum of what is seen under each answer gives the average, and the
        // right side of the equations.
        let mut sums = Matrix::try_zeros(each.len(), wide)?;
        let mut seen = vec![0.0; wide];
        for (sight, answer) in photos {
            if sight.0.len() != wide || *answer >= each.len() {
                return Err(odd());
            }
            sight.numbers(&mut seen);
            add(sums.row_mut(*answer), &seen, 1.0);
        }
        let mut middle = vec![0.0; wide];
        for (answer, count) in counts.iter().enumerate() {
            add(&mut middle, sums.row(answer), count / n);
        }
        let mut lines = Lines {
            middle,
            scale: 1.0,
            counts,
            slopes: Matrix::zeros(0, 0),
            inverse: Matrix::zeros(0, 0),
            base: 1.0 / used,
            photos: n,
        };
        let grams = lines.in_parts(photos, |lines, part| {
            let mut rows = lines.seen(part)?;
            for (i, (_, answer)) in part.iter().enumerate() {
                let count = lines.counts.get(*answer).copied().unwrap_or_default();
                let root = count.sqrt();
                rows.row_mut(i).iter_mut().for_each(|v| *v *= root);
            }
            Ok(rows.gram())
        })?;
        let mut together = Matrix::try_zeros(wide, wide)?;
        for gram in grams {
            add(together.as_mut_slice(), gram.as_slice(), 1.0);
        }
        // As far from the average as 1, in all.
        let far = (together.trace() / n).sqrt();
        if far <= 0.0 || !far.is_finite() {
            return Err(Error::Other("the photos all look the same".into()));
        }
        lines.scale = far.recip();
        let mut together = together.scale(lines.scale * lines.scale);
        for i in 0..wide {
            if let Some(v) = together.row_mut(i).get_mut(i) {
                *v += CALM;
            }
        }
        lines.inverse = Cholesky::new(&together)?.inverse()?;
        for (answer, (&of, &count)) in each.iter().zip(&lines.counts).enumerate() {
            let sum = sums.row_mut(answer);
            add(sum, &lines.middle, -(of as f64));
            sum.iter_mut().for_each(|v| *v *= count * lines.scale);
        }
        lines.slopes = sums.matmul(&lines.inverse)?.transpose();
        Ok(lines)
    }

    /// What is seen in some photos, from the average and by the scale.
    fn seen(&self, photos: &[(&Sight, usize)]) -> Result<Matrix> {
        let mut rows = Matrix::try_zeros(photos.len(), self.middle.len())?;
        for (i, (sight, _)) in photos.iter().enumerate() {
            let row = rows.row_mut(i);
            sight.numbers(row);
            for (v, middle) in row.iter_mut().zip(&self.middle) {
                *v = (*v - middle) * self.scale;
            }
        }
        Ok(rows)
    }

    /// What they say of each photo they were drawn from, had it not been one of
    /// those.
    pub(crate) fn say(&self, photos: &[(&Sight, usize)]) -> Result<Vec<Said>> {
        let said = self.in_parts(photos, |lines, part| {
            let seen = lines.seen(part)?;
            let shares = seen.matmul(&lines.slopes)?;
            let pulls = seen.matmul(&lines.inverse)?;
            let said = part.iter().enumerate().map(|(i, &(_, answer))| {
                let count = lines.counts.get(answer).copied().unwrap_or_default();
                // How much of what is said of it comes from itself.
                let pull = dot(pulls.row(i), seen.row(i)) + lines.photos.recip();
                let rest = (1.0 - count * pull).max(f64::EPSILON);
                let mut said = Said {
                    other: f64::MIN,
                    third: f64::MIN,
                    ..Said::default()
                };
                let shares = shares.row(i).iter().zip(&lines.counts).enumerate();
                for (a, (share, _)) in shares.filter(|(_, (_, &count))| count > 0.0) {
                    let share = share + lines.base;
                    if a == answer {
                        said.own = (share - count * pull) / rest;
                    } else if share / rest > said.other {
                        said.third = said.other;
                        said.other = share / rest;
                        said.like = a;
                    } else {
                        said.third = said.third.max(share / rest);
                    }
                }
                said
            });
            Ok(said.collect::<Vec<Said>>())
        })?;
        Ok(said.into_iter().flatten().collect())
    }

    /// What `make` makes of how much each of other photos is like each answer, in
    /// order; what is said of an answer without photos means nothing.
    pub(crate) fn of_others<T: Send>(
        &self,
        photos: &[&Sight],
        make: impl Fn(&Sight, &[f64]) -> T + Sync,
    ) -> Result<Vec<T>> {
        // They are under none, which nothing here looks at.
        let photos: Vec<(&Sight, usize)> = photos.iter().map(|&sight| (sight, 0)).collect();
        let made = self.in_parts(&photos, |lines, part| {
            let mut shares = lines.seen(part)?.matmul(&lines.slopes)?;
            let made = part.iter().enumerate().map(|(i, (sight, _))| {
                let row = shares.row_mut(i);
                row.iter_mut().for_each(|share| *share += lines.base);
                make(sight, row)
            });
            Ok(made.collect::<Vec<T>>())
        })?;
        Ok(made.into_iter().flatten().collect())
    }

    /// What `make` makes of the photos, some at a time, in order.
    fn in_parts<T: Send>(
        &self,
        photos: &[(&Sight, usize)],
        make: impl Fn(&Lines, &[(&Sight, usize)]) -> Result<T> + Sync,
    ) -> Result<Vec<T>> {
        let parts: Vec<_> = photos.chunks(TOGETHER).collect();
        let make = &make;
        thread::scope(|s| {
            let each = parts.len().div_ceil(AT_ONCE).max(1);
            let threads: Vec<_> = parts
                .chunks(each)
                .map(|some| {
                    let all = move || some.iter().map(|part| make(self, part)).collect();
                    s.spawn(all)
                })
                .collect();
            let mut made = Vec::with_capacity(parts.len());
            for t in threads {
                let some: Result<Vec<T>> = t
                    .join()
                    .map_err(|_| Error::Other("looking at photos broke".into()))?;
                made.extend(some?);
            }
            Ok(made)
        })
    }
}

/// Adds `times` `more` to `to`.
fn add(to: &mut [f64], more: &[f64], times: f64) {
    for (to, more) in to.iter_mut().zip(more) {
        *to += more * times;
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use ferrostat::random::Rng;

    use super::*;

    /// What is seen in `n` photos of each of `answers` things, which have
    /// `apart` in common with the others of their own and the rest with none.
    fn photos(answers: usize, n: usize, apart: f32) -> Vec<(Sight, usize)> {
        let mut rng = Rng::seed_from_u64(7);
        let mut any = || (rng.next_u64() % 1000) as f32 / 1000.0;
        let things: Vec<Vec<f32>> = (0..answers)
            .map(|_| (0..64).map(|_| any()).collect())
            .collect();
        let mut out = Vec::new();
        for (answer, thing) in things.iter().enumerate() {
            for _ in 0..n {
                let seen = thing.iter().map(|v| v * apart + any());
                let seen: Vec<f32> = seen.collect();
                out.push((Sight::of(&seen).unwrap(), answer));
            }
        }
        out
    }

    fn look(photos: &[(Sight, usize)], answers: usize) -> Found {
        let photos: Vec<(&Sight, usize)> = photos.iter().map(|(s, a)| (s, *a)).collect();
        misplaced(&photos, answers).unwrap()
    }

    #[test]
    fn those_in_the_wrong_folder_are_found_and_no_others() {
        let mut all = photos(4, 40, 1.5);
        let found = look(&all, 4);
        assert!(found.clear && found.doubts.is_empty(), "{:?}", found.doubts);
        for (answer, typical) in found.typical.iter().enumerate() {
            assert_eq!(all[typical.unwrap()].1, answer);
        }
        // Three are put elsewhere, one of them in a folder of its own.
        for (photo, wrong) in [(3, 2), (50, 0), (159, 4)] {
            all[photo].1 = wrong;
        }
        let found = look(&all, 5);
        let mut doubts: Vec<_> = found.doubts.iter().map(|d| (d.photo, d.like)).collect();
        doubts.sort_unstable();
        assert_eq!(doubts, [(3, 0), (50, 1), (159, 3)]);
        assert!(found.doubts.is_sorted_by(|a, b| a.sure >= b.sure));
    }

    #[test]
    fn what_is_said_of_a_photo_is_what_the_others_say_of_it() {
        let all = photos(3, 12, 0.5);
        let all: Vec<(&Sight, usize)> = all.iter().map(|(s, a)| (s, *a)).collect();
        let each = [12, 12, 12];
        let lines = Lines::drawn(&all, &each).unwrap();
        let said = lines.say(&all).unwrap();
        // The same equations, without the photo: what it pulled is taken out
        // of them by hand.
        let wide = lines.middle.len();
        for left_out in [0, 17, 35] {
            let mut rows = Vec::new();
            let mut right = vec![vec![0.0; wide + 1]; 3];
            for (i, (sight, answer)) in all.iter().enumerate() {
                let mut row = vec![0.0; wide];
                sight.numbers(&mut row);
                for (v, middle) in row.iter_mut().zip(&lines.middle) {
                    *v = (*v - middle) * lines.scale;
                }
                row.push(1.0);
                if i != left_out {
                    add(&mut right[*answer], &row, 1.0);
                }
                rows.push(row);
            }
            let asked = rows.remove(left_out);
            let mut together = Matrix::from_rows(&rows).unwrap().gram();
            for i in 0..wide {
                together[(i, i)] += CALM;
            }
            let shares: Vec<f64> = right
                .iter()
                .map(|right| dot(&together.solve(right).unwrap(), &asked))
                .collect();
            let (s, answer) = (said[left_out], all[left_out].1);
            assert!((s.own - shares[answer]).abs() < 1e-6, "{s:?} {shares:?}");
            assert!((s.other - shares[s.like]).abs() < 1e-6, "{s:?} {shares:?}");
        }
    }

    #[test]
    fn nothing_is_said_where_the_answers_cant_be_told_apart() {
        let found = look(&photos(4, 40, 0.0), 4);
        assert!(!found.clear && found.doubts.is_empty());
        // Nor of one answer, or of too few photos.
        assert!(!look(&photos(1, 40, 1.0), 1).clear);
        assert!(!look(&photos(3, 4, 1.0), 3).clear);
        assert!(!look(&[], 0).clear);
        let all = photos(2, 6, 1.0);
        let all: Vec<(&Sight, usize)> = all.iter().map(|(s, a)| (s, *a)).collect();
        assert!(misplaced(&all, 1).is_err());
        assert_eq!(Sight::of(&[0.0, -1.0]), None);
    }
}
