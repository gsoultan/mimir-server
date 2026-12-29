// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Go's pattern-defeating quicksort (`sort.Slice`, `slices.SortFunc`):
//! where the Go code sorts with ties, the order of equal elements shows in
//! what is answered.

/// Go's `sort.Slice` and `slices.SortFunc`: v sorted by less, equal
/// elements ending where Go's sort leaves them.
pub fn sort_by<T>(v: &mut [T], mut less: impl FnMut(&T, &T) -> bool) {
    let n = v.len();
    let limit = usize::BITS - n.leading_zeros();
    pdqsort(v, &mut less, 0, n, limit);
}

fn lt<T>(v: &[T], less: &mut impl FnMut(&T, &T) -> bool, i: usize, j: usize) -> bool {
    match (v.get(i), v.get(j)) {
        (Some(a), Some(b)) => less(a, b),
        _ => false,
    }
}

fn insertion_sort<T>(v: &mut [T], less: &mut impl FnMut(&T, &T) -> bool, a: usize, b: usize) {
    for i in a + 1..b {
        let mut j = i;
        while j > a && lt(v, less, j, j - 1) {
            v.swap(j, j - 1);
            j -= 1;
        }
    }
}

fn sift_down<T>(
    v: &mut [T],
    less: &mut impl FnMut(&T, &T) -> bool,
    lo: usize,
    hi: usize,
    first: usize,
) {
    let mut root = lo;
    loop {
        let mut child = 2 * root + 1;
        if child >= hi {
            break;
        }
        if child + 1 < hi && lt(v, less, first + child, first + child + 1) {
            child += 1;
        }
        if !lt(v, less, first + root, first + child) {
            return;
        }
        v.swap(first + root, first + child);
        root = child;
    }
}

fn heap_sort<T>(v: &mut [T], less: &mut impl FnMut(&T, &T) -> bool, a: usize, b: usize) {
    let first = a;
    let hi = b - a;
    let mut i = (hi as isize - 1) / 2;
    while i >= 0 {
        sift_down(v, less, i as usize, hi, first);
        i -= 1;
    }
    let mut i = hi as isize - 1;
    while i >= 0 {
        v.swap(first, first + i as usize);
        sift_down(v, less, 0, i as usize, first);
        i -= 1;
    }
}

#[derive(PartialEq, Eq, Clone, Copy)]
enum Hint {
    Unknown,
    Increasing,
    Decreasing,
}

fn pdqsort<T>(
    v: &mut [T],
    less: &mut impl FnMut(&T, &T) -> bool,
    mut a: usize,
    mut b: usize,
    mut limit: u32,
) {
    const MAX_INSERTION: usize = 12;
    let mut was_balanced = true;
    let mut was_partitioned = true;
    loop {
        let length = b - a;
        if length <= MAX_INSERTION {
            insertion_sort(v, less, a, b);
            return;
        }
        if limit == 0 {
            heap_sort(v, less, a, b);
            return;
        }
        if !was_balanced {
            break_patterns(v, a, b);
            limit -= 1;
        }
        let (mut pivot, mut hint) = choose_pivot(v, less, a, b);
        if hint == Hint::Decreasing {
            reverse_range(v, a, b);
            pivot = (b - 1) - (pivot - a);
            hint = Hint::Increasing;
        }
        if was_balanced
            && was_partitioned
            && hint == Hint::Increasing
            && partial_insertion_sort(v, less, a, b)
        {
            return;
        }
        if a > 0 && !lt(v, less, a - 1, pivot) {
            a = partition_equal(v, less, a, b, pivot);
            continue;
        }
        let (mid, already) = partition(v, less, a, b, pivot);
        was_partitioned = already;
        let (left, right) = (mid - a, b - mid);
        let threshold = length / 8;
        if left < right {
            was_balanced = left >= threshold;
            pdqsort(v, less, a, mid, limit);
            a = mid + 1;
        } else {
            was_balanced = right >= threshold;
            pdqsort(v, less, mid + 1, b, limit);
            b = mid;
        }
    }
}

fn partition<T>(
    v: &mut [T],
    less: &mut impl FnMut(&T, &T) -> bool,
    a: usize,
    b: usize,
    pivot: usize,
) -> (usize, bool) {
    v.swap(a, pivot);
    let (mut i, mut j) = (a as isize + 1, b as isize - 1);
    let at = |x: isize| x as usize;
    while i <= j && lt(v, less, at(i), a) {
        i += 1;
    }
    while i <= j && !lt(v, less, at(j), a) {
        j -= 1;
    }
    if i > j {
        v.swap(at(j), a);
        return (at(j), true);
    }
    v.swap(at(i), at(j));
    i += 1;
    j -= 1;
    loop {
        while i <= j && lt(v, less, at(i), a) {
            i += 1;
        }
        while i <= j && !lt(v, less, at(j), a) {
            j -= 1;
        }
        if i > j {
            break;
        }
        v.swap(at(i), at(j));
        i += 1;
        j -= 1;
    }
    v.swap(at(j), a);
    (at(j), false)
}

fn partition_equal<T>(
    v: &mut [T],
    less: &mut impl FnMut(&T, &T) -> bool,
    a: usize,
    b: usize,
    pivot: usize,
) -> usize {
    v.swap(a, pivot);
    let (mut i, mut j) = (a as isize + 1, b as isize - 1);
    let at = |x: isize| x as usize;
    loop {
        while i <= j && !lt(v, less, a, at(i)) {
            i += 1;
        }
        while i <= j && lt(v, less, a, at(j)) {
            j -= 1;
        }
        if i > j {
            break;
        }
        v.swap(at(i), at(j));
        i += 1;
        j -= 1;
    }
    at(i)
}

fn partial_insertion_sort<T>(
    v: &mut [T],
    less: &mut impl FnMut(&T, &T) -> bool,
    a: usize,
    b: usize,
) -> bool {
    const MAX_STEPS: usize = 5;
    const SHORTEST_SHIFTING: usize = 50;
    let mut i = a + 1;
    for _ in 0..MAX_STEPS {
        while i < b && !lt(v, less, i, i - 1) {
            i += 1;
        }
        if i == b {
            return true;
        }
        if b - a < SHORTEST_SHIFTING {
            return false;
        }
        v.swap(i, i - 1);
        if i - a >= 2 {
            let mut j = i - 1;
            while j >= 1 {
                if !lt(v, less, j, j - 1) {
                    break;
                }
                v.swap(j, j - 1);
                j -= 1;
            }
        }
        if b - i >= 2 {
            for j in i + 1..b {
                if !lt(v, less, j, j - 1) {
                    break;
                }
                v.swap(j, j - 1);
            }
        }
    }
    false
}

fn break_patterns<T>(v: &mut [T], a: usize, b: usize) {
    let length = b - a;
    if length >= 8 {
        let mut random = length as u64;
        let modulus = 1usize << (usize::BITS - length.leading_zeros());
        let mid = a + (length / 4) * 2;
        for idx in mid - 1..=mid + 1 {
            random ^= random << 13;
            random ^= random >> 7;
            random ^= random << 17;
            let mut other = (random as usize) & (modulus - 1);
            if other >= length {
                other -= length;
            }
            v.swap(idx, a + other);
        }
    }
}

fn choose_pivot<T>(
    v: &mut [T],
    less: &mut impl FnMut(&T, &T) -> bool,
    a: usize,
    b: usize,
) -> (usize, Hint) {
    const SHORTEST_NINTHER: usize = 50;
    const MAX_SWAPS: usize = 4 * 3;
    let l = b - a;
    let mut swaps = 0;
    let mut i = a + l / 4;
    let mut j = a + l / 4 * 2;
    let mut k = a + l / 4 * 3;
    if l >= 8 {
        if l >= SHORTEST_NINTHER {
            i = median_adjacent(v, less, i, &mut swaps);
            j = median_adjacent(v, less, j, &mut swaps);
            k = median_adjacent(v, less, k, &mut swaps);
        }
        j = median(v, less, i, j, k, &mut swaps);
    }
    match swaps {
        0 => (j, Hint::Increasing),
        MAX_SWAPS => (j, Hint::Decreasing),
        _ => (j, Hint::Unknown),
    }
}

fn order2<T>(
    v: &[T],
    less: &mut impl FnMut(&T, &T) -> bool,
    a: usize,
    b: usize,
    swaps: &mut usize,
) -> (usize, usize) {
    if lt(v, less, b, a) {
        *swaps += 1;
        (b, a)
    } else {
        (a, b)
    }
}

fn median<T>(
    v: &[T],
    less: &mut impl FnMut(&T, &T) -> bool,
    a: usize,
    b: usize,
    c: usize,
    swaps: &mut usize,
) -> usize {
    let (a, b) = order2(v, less, a, b, swaps);
    let (b, c) = order2(v, less, b, c, swaps);
    let _ = c;
    let (_, b) = order2(v, less, a, b, swaps);
    b
}

fn median_adjacent<T>(
    v: &[T],
    less: &mut impl FnMut(&T, &T) -> bool,
    a: usize,
    swaps: &mut usize,
) -> usize {
    median(v, less, a - 1, a, a + 1, swaps)
}

fn reverse_range<T>(v: &mut [T], a: usize, b: usize) {
    if let Some(s) = v.get_mut(a..b) {
        s.reverse();
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::visits::gorand::{Pcg, Rand};
    use serde_json::Value;

    /// testdata/tidy.json holds Go's own sorts (with many equal keys) and
    /// the draws `profile.Of` makes with `rand.Int64N` (with
    /// `visits::gorand`).
    #[test]
    fn sorts_and_draws_as_go_does() {
        let all: Value = serde_json::from_str(include_str!("../../testdata/tidy.json")).unwrap();
        for c in all["sorts"].as_array().unwrap() {
            let keys: Vec<i64> = c["Keys"]
                .as_array()
                .unwrap()
                .iter()
                .map(|k| k.as_i64().unwrap())
                .collect();
            let mut idx: Vec<usize> = (0..keys.len()).collect();
            sort_by(&mut idx, |&a, &b| keys[a] < keys[b]);
            let want: Vec<usize> = c["Order"]
                .as_array()
                .unwrap()
                .iter()
                .map(|k| k.as_u64().unwrap() as usize)
                .collect();
            assert_eq!(idx, want, "{keys:?}");
            // slices.SortFunc is the same algorithm.
            let want: Vec<usize> = c["FuncOrder"]
                .as_array()
                .unwrap()
                .iter()
                .map(|k| k.as_u64().unwrap() as usize)
                .collect();
            assert_eq!(idx, want, "{keys:?}");
        }
        let d = &all["draws"];
        let mut r = Rand::new(Pcg::new(7, 11));
        for (n, want) in d["N"]
            .as_array()
            .unwrap()
            .iter()
            .zip(d["Got"].as_array().unwrap())
        {
            assert_eq!(
                r.int_n(n.as_u64().unwrap() as usize) as u64,
                want.as_u64().unwrap()
            );
        }
    }
}
