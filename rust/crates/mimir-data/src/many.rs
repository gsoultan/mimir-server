// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! About how many different values a column holds, in sixteen kilobytes
//! however many these are (`HyperLogLog`, Flajolet and others, 2007).

use crate::schema::stands_for;

/// How many bits of what stands for a value say which place it goes to.
const BITS: u32 = 14;
const PLACES: usize = 1 << BITS;

/// Counts different values, give or take 1 in 100.
pub struct Many {
    /// The longest run of zeros, and one more, in what stands for the values
    /// that went to each place.
    longest: Vec<u8>,
}

impl Default for Many {
    fn default() -> Many {
        Many {
            longest: vec![0; PLACES],
        }
    }
}

impl Many {
    pub fn add(&mut self, v: &str) {
        let h = stands_for(v);
        let place = usize::try_from(h >> (u64::BITS - BITS)).unwrap_or(0);
        // The bit at the end bounds the run.
        let run = ((h << BITS) | 1 << (BITS - 1)).leading_zeros() + 1;
        if let Some(longest) = self.longest.get_mut(place) {
            *longest = (*longest).max(u8::try_from(run).unwrap_or(u8::MAX));
        }
    }

    pub fn count(&self) -> usize {
        let places = PLACES as f64;
        let empty = self.longest.iter().filter(|&&n| n == 0).count();
        let went = self.longest.iter().filter(|&&n| n > 0);
        let sum: f64 = went.map(|&n| (-f64::from(n)).exp2()).sum();
        let sum = sum + places * nothing_went(empty as f64 / places);
        let all = places * places / (2.0 * std::f64::consts::LN_2 * sum);
        all.round() as usize
    }
}

/// What the places that nothing went to, a part x of all, say of how few
/// values there are (Ertl, 2017): endless when nothing went to any.
fn nothing_went(mut x: f64) -> f64 {
    if x >= 1.0 {
        return f64::INFINITY;
    }
    let (mut all, mut times) = (x, 1.0);
    loop {
        x *= x;
        let before = all;
        all += x * times;
        times *= 2.0;
        if all <= before {
            return all;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn different_values_are_counted() {
        for n in [10_usize, 1_500, 9_000, 40_000, 60_000, 130_000] {
            let mut many = Many::default();
            for i in 0..3 * n {
                many.add(&format!("C-{}", i % n));
            }
            let off = many.count().abs_diff(n) as f64 / n as f64;
            assert!(off < 0.03, "{} for {n}", many.count());
        }
        assert_eq!(Many::default().count(), 0);
    }
}
