// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What was worked out of tables lately, so going back and forth while
//! teaching a model doesn't work it out again.

use std::collections::{HashMap, VecDeque};
use std::hash::Hash;
use std::sync::{Mutex, MutexGuard, PoisonError};

use mimir_store as tables;

/// How many answers are kept; past it the oldest go first.
const MOST: usize = 200;

/// The rows a dataset holds now: when they or how they are read change, it is
/// another of these.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct RowsOf {
    dataset: String,
    rows: i64,
    bytes: i64,
    /// How many numbers a row becomes, and how many answers there are.
    size: (usize, usize),
    target: String,
    /// When they were read again last.
    read: Option<i64>,
}

impl RowsOf {
    pub fn now(d: &tables::Dataset) -> RowsOf {
        RowsOf {
            dataset: d.id.clone(),
            rows: d.rows,
            bytes: d.size_bytes,
            size: (d.features.len(), d.labels.len()),
            target: d.target.clone(),
            read: d.refresh_time.and_then(|t| t.timestamp_nanos_opt()),
        }
    }
}

/// The latest answers, by what was asked.
pub struct Memo<K, V>(Mutex<Kept<K, V>>);

struct Kept<K, V> {
    answers: HashMap<K, V>,
    /// The oldest first.
    order: VecDeque<K>,
}

impl<K, V> Default for Memo<K, V> {
    fn default() -> Memo<K, V> {
        Memo(Mutex::new(Kept {
            answers: HashMap::new(),
            order: VecDeque::new(),
        }))
    }
}

impl<K: Clone + Eq + Hash, V: Clone> Memo<K, V> {
    fn kept(&self) -> MutexGuard<'_, Kept<K, V>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn get(&self, asked: &K) -> Option<V> {
        self.kept().answers.get(asked).cloned()
    }

    pub fn keep(&self, asked: K, answer: V) {
        let mut kept = self.kept();
        if kept.answers.insert(asked.clone(), answer).is_none() {
            kept.order.push_back(asked);
        }
        while kept.order.len() > MOST {
            if let Some(oldest) = kept.order.pop_front() {
                kept.answers.remove(&oldest);
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn the_oldest_answers_go_first() {
        let memo = Memo::default();
        for n in 0..=MOST {
            memo.keep(n, n * 2);
        }
        assert_eq!((memo.get(&0), memo.get(&1)), (None, Some(2)));
        // One that is known is kept in its place.
        memo.keep(1, 7);
        assert_eq!((memo.get(&1), memo.get(&MOST)), (Some(7), Some(MOST * 2)));
        memo.keep(MOST + 1, 0);
        assert_eq!((memo.get(&1), memo.get(&2)), (None, Some(4)));
    }
}
