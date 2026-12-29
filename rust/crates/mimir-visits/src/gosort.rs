// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Go's `slices.SortFunc`, by a comparison: elements it calls equal end
//! up in the order Go leaves them in. (A stable sort needs no port: every
//! stable sort gives the same order.)

use std::cmp::Ordering;

/// Go's `cmp.Compare` for floats: NaN below every number and equal to
/// itself.
pub fn compare_f64(a: f64, b: f64) -> Ordering {
    match (a.is_nan(), b.is_nan()) {
        (true, true) => Ordering::Equal,
        (true, false) => Ordering::Less,
        (false, true) => Ordering::Greater,
        _ => a.partial_cmp(&b).unwrap_or(Ordering::Equal),
    }
}

/// Go's `slices.SortFunc(v, cmp)`.
pub fn sort_func<T>(v: &mut [T], cmp: impl Fn(&T, &T) -> Ordering) {
    mimir_data::gosort::sort_by(v, |a, b| cmp(a, b) == Ordering::Less);
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn sorts() {
        let mut v: Vec<i64> = (0..500).map(|i| (i * 7919) % 263).collect();
        sort_func(&mut v, |a, b| a.cmp(b));
        assert!(v.windows(2).all(|w| w[0] <= w[1]));
        let mut v: Vec<i64> = (0..300).rev().collect();
        sort_func(&mut v, |a, b| a.cmp(b));
        assert_eq!(v, (0..300).collect::<Vec<_>>());
        assert_eq!(compare_f64(f64::NAN, 1.0), Ordering::Less);
    }
}
