// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What a run's large columns say in a few numbers, remembered once the run
//! is over.
//!
//! A list that is asked for every few seconds shows a number or two of each
//! run's history or report, which take up to hundreds of kilobytes. A run
//! that is over keeps both as they are; taken up again, it ends at another
//! time. So each core reads them once for every run and end.

use std::cell::RefCell;
use std::collections::HashMap;

use chrono::{DateTime, Utc};
use kakarot::Result;

/// How many runs' columns are read at a time: the driver makes values of them
/// on the core, some hundred kilobytes for each at the very worst.
const AT_ONCE: usize = 10;

/// The most runs remembered, some megabytes of them; past it, it starts
/// again empty.
const MOST: usize = 20_000;

/// A run by its id, and when it ended.
pub(crate) type Run<'a> = (&'a str, Option<DateTime<Utc>>);

/// What one core remembers of the runs that are over.
pub(crate) struct Ended<T> {
    known: RefCell<HashMap<String, (DateTime<Utc>, T)>>,
}

impl<T> Default for Ended<T> {
    fn default() -> Ended<T> {
        Ended {
            known: RefCell::default(),
        }
    }
}

impl<T: Clone> Ended<T> {
    /// What each of `runs` comes to, by id, after `read` has worked out those
    /// not remembered, a few at a time. A run that isn't over is always
    /// read, and one that `read` doesn't find is left out.
    pub async fn of(
        &self,
        runs: &[Run<'_>],
        read: impl AsyncFn(Vec<String>) -> Result<Vec<(String, T)>>,
    ) -> Result<HashMap<String, T>> {
        let mut all = HashMap::with_capacity(runs.len());
        let mut unknown: Vec<Run<'_>> = Vec::new();
        for &(id, end) in runs {
            match end.and_then(|end| self.known(id, end)) {
                Some(what) => {
                    all.insert(id.to_owned(), what);
                }
                None => unknown.push((id, end)),
            }
        }
        for some in unknown.chunks(AT_ONCE) {
            let ids = some.iter().map(|(id, _)| (*id).to_owned()).collect();
            let ends: HashMap<&str, _> = some.iter().copied().collect();
            for (id, what) in read(ids).await? {
                if let Some(end) = ends.get(id.as_str()).copied().flatten() {
                    self.remember(&id, end, what.clone());
                }
                all.insert(id, what);
            }
        }
        Ok(all)
    }

    fn known(&self, id: &str, end: DateTime<Utc>) -> Option<T> {
        let known = self.known.borrow();
        let (at, what) = known.get(id)?;
        (*at == end).then(|| what.clone())
    }

    fn remember(&self, id: &str, end: DateTime<Utc>, what: T) {
        let mut known = self.known.borrow_mut();
        if known.len() >= MOST {
            known.clear();
        }
        known.insert(id.to_owned(), (end, what));
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn at(seconds: i64) -> Option<DateTime<Utc>> {
        DateTime::from_timestamp(seconds, 0)
    }

    /// Asks for these runs and gives which were read, each as the number of
    /// its reading.
    fn ask(e: &Ended<usize>, runs: &[Run<'_>], count: &RefCell<usize>) -> Vec<(String, usize)> {
        let read = async |ids: Vec<String>| {
            assert!(ids.len() <= AT_ONCE);
            let told = ids.into_iter().filter(|id| id != "gone").map(|id| {
                *count.borrow_mut() += 1;
                (id, *count.borrow())
            });
            Ok(told.collect())
        };
        let all = kinetio::block_on(e.of(runs, read)).unwrap();
        let mut all: Vec<_> = all.into_iter().collect();
        all.sort();
        all
    }

    #[test]
    fn a_run_that_is_over_is_read_once_for_each_end() {
        let (e, count) = (Ended::default(), RefCell::new(0));
        let was = |id: &str, n| (id.to_owned(), n);
        let runs = [("a", at(5)), ("b", None), ("gone", at(5))];
        assert_eq!(ask(&e, &runs, &count), [was("a", 1), was("b", 2)]);
        assert_eq!(ask(&e, &runs, &count), [was("a", 1), was("b", 3)]);
        // Taken up again, it says something else at its next end.
        assert_eq!(ask(&e, &[("a", None)], &count), [was("a", 4)]);
        assert_eq!(ask(&e, &[("a", at(9))], &count), [was("a", 5)]);
        assert_eq!(ask(&e, &[("a", at(9))], &count), [was("a", 5)]);
    }

    #[test]
    fn many_are_read_a_few_at_a_time() {
        let ids: Vec<String> = (0..3 * AT_ONCE + 1).map(|n| n.to_string()).collect();
        let runs: Vec<Run<'_>> = ids.iter().map(|id| (id.as_str(), at(1))).collect();
        let (e, count) = (Ended::default(), RefCell::new(0));
        assert_eq!(ask(&e, &runs, &count).len(), runs.len());
        assert_eq!(ask(&e, &runs, &count).len(), runs.len());
        assert_eq!(*count.borrow(), runs.len());
    }
}
