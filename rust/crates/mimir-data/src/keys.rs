// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Telling rows apart by a few bytes of each, so that finding the ones two
//! tables share, or copies in one, takes no second copy of them.

use std::collections::hash_map::RandomState;
use std::hash::BuildHasher;

/// What stands for a row: two hashes of its cells. Nobody can guess them, and
/// two different rows of a million share both less than once in 10^26 tables.
pub type Key = [u64; 2];

/// Gives rows their keys, the same for the same cells. Another `Keys` gives
/// other ones.
#[derive(Default)]
pub struct Keys {
    hashes: [RandomState; 2],
    /// The row being looked at, kept so that its memory is used again.
    row: String,
}

impl Keys {
    pub fn of<'a>(&mut self, row: impl Iterator<Item = &'a str>) -> Key {
        self.row.clear();
        for (n, v) in row.enumerate() {
            if n > 0 {
                self.row.push('\u{1f}');
            }
            self.row.push_str(v);
        }
        let hash = |h: &RandomState| h.hash_one(self.row.as_str());
        self.hashes.each_ref().map(hash)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_same_cells_have_the_same_key() {
        let mut keys = Keys::default();
        let rows = [&["a", "b"][..], &["ab"], &["a", "", "b"], &["b", "a"], &[]];
        let of: Vec<Key> = rows.iter().map(|r| keys.of(r.iter().copied())).collect();
        for (i, r) in rows.iter().enumerate() {
            let key = keys.of(r.iter().copied());
            let same: Vec<usize> = (0..rows.len())
                .filter(|&j| of.get(j) == Some(&key))
                .collect();
            assert_eq!(same, [i]);
        }
    }
}
