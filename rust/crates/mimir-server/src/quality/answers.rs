// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Answers on their way to the database: written in batches, like usage
//! counts, so predictions never wait for it.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use chrono::{DateTime, Utc};
use kakarot::Error;
use mimir_store as tables;
use stormbreaker::driver::postgres::AsyncPgDb;

use super::store;
use crate::accounts::store::new_id;
use crate::log;

/// The most answers that wait for the next flush. Past it, answers are
/// still given but not kept, so a slow database never holds up
/// predictions.
pub const MAX_PENDING: usize = 20_000;

/// The most a question's fields may take, names and values, to be kept
/// with its answer; a larger one is kept without them.
const MAX_FIELDS: usize = 8 << 10;

/// One prediction a model made: Go's `store.Answer`, as it is kept.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Answer {
    /// Set by [`Answers::keep`].
    pub id: String,
    pub model_id: String,
    pub version_id: String,
    pub time: DateTime<Utc>,
    /// A picking model's answer; "" for a number model, whose answer is
    /// `value`.
    pub label: String,
    pub value: f64,
    pub confidence: f64,
    /// What was asked, by column.
    pub fields: BTreeMap<String, String>,
    /// For a version on trial's answer to a copy of a question: the live
    /// version's answer the asker got. Such answers aren't counted.
    pub shadow_of: String,
    /// Whether the two were the same.
    pub agrees: bool,
}

/// The fields a question was asked with, to keep with its answer, or none
/// when they are too large.
pub fn kept_fields(fields: HashMap<String, String>) -> BTreeMap<String, String> {
    let sizes = fields.iter().map(|(k, v)| k.len().saturating_add(v.len()));
    if sizes.fold(0, usize::saturating_add) > MAX_FIELDS {
        return BTreeMap::new();
    }
    fields.into_iter().collect()
}

/// Whether what was said, a label and a number, matches the truth: the
/// same label, or a number within 10% of the real one (0.1 of it when it
/// is 0), as a number model's training score counts it. Go's `Judge`.
pub fn matches_truth(number: bool, said: (&str, f64), truth: (&str, f64)) -> bool {
    if !number {
        return said.0 == truth.0;
    }
    let value = truth.1;
    let tolerance = if value == 0.0 { 0.1 } else { 0.1 * value.abs() };
    (said.1 - value).abs() <= tolerance
}

/// Whether answer `a` matches the truth.
pub fn right(a: &tables::Answer, label: &str, value: f64) -> bool {
    matches_truth(a.label.is_empty(), (&a.label, a.value), (label, value))
}

#[derive(Default)]
struct Queue {
    pending: Vec<Answer>,
    dropped: u64,
    /// How often each known answer was given since the last flush.
    hits: HashMap<String, i64>,
}

/// The answers of every core that wait to be written.
#[derive(Default)]
pub struct Answers {
    queue: Mutex<Queue>,
}

impl Answers {
    pub fn new() -> Arc<Answers> {
        Arc::default()
    }

    fn queue(&self) -> MutexGuard<'_, Queue> {
        // Every change under the lock is complete in itself.
        self.queue.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Queues `a` for the database and gives its id, or none when the
    /// queue is full.
    pub fn keep(&self, mut a: Answer) -> Option<String> {
        a.id = new_id();
        let id = a.id.clone();
        let mut q = self.queue();
        if q.pending.len() >= MAX_PENDING {
            q.dropped = q.dropped.saturating_add(1);
            return None;
        }
        q.pending.push(a);
        Some(id)
    }

    /// Counts one time known answer `id` was given.
    pub fn hit(&self, id: &str) {
        let mut q = self.queue();
        if let Some(n) = q.hits.get_mut(id) {
            *n = n.saturating_add(1);
        } else if q.hits.len() < MAX_PENDING {
            q.hits.insert(id.to_owned(), 1);
        }
    }

    /// Whether answer `id` still waits. It looks through the queue rather
    /// than keep an index of it: feedback on an answer not yet written is
    /// rare, and predictions, which would each fill the index, are many.
    pub fn waits(&self, id: &str) -> bool {
        self.queue().pending.iter().any(|a| a.id == id)
    }

    /// Writes what waits. What can't be written goes back to wait for next
    /// time, as room allows.
    pub async fn flush(&self, db: &AsyncPgDb) -> Result<(), Error> {
        let hits = std::mem::take(&mut self.queue().hits);
        if !hits.is_empty() {
            let mut back = HitsBack {
                queue: self,
                hits: Some(hits),
            };
            match store::count_hits(db, back.hits.as_ref()).await {
                Ok(()) => back.hits = None,
                Err(e) => log::warn(
                    "known answers: couldn't count their hits",
                    &[("error", e.message.as_str().into())],
                ),
            }
        }
        let (batch, dropped) = {
            let mut q = self.queue();
            (
                std::mem::take(&mut q.pending),
                std::mem::take(&mut q.dropped),
            )
        };
        if dropped > 0 {
            log::warn(
                "answers: queue full, some not kept for feedback",
                &[("dropped", dropped.into())],
            );
        }
        if batch.is_empty() {
            return Ok(());
        }
        let mut back = AnswersBack {
            queue: self,
            batch: Some(batch),
        };
        if let Some(batch) = &back.batch {
            store::add(db, batch).await?;
        }
        back.batch = None;
        Ok(())
    }
}

/// Answers being written: back in the queue unless they were, even when
/// the write is dropped part way.
struct AnswersBack<'a> {
    queue: &'a Answers,
    batch: Option<Vec<Answer>>,
}

impl Drop for AnswersBack<'_> {
    fn drop(&mut self) {
        let Some(mut batch) = self.batch.take() else {
            return;
        };
        let mut q = self.queue.queue();
        let room = MAX_PENDING.saturating_sub(q.pending.len());
        batch.truncate(room);
        // They came first, and Go counts none of those left out.
        batch.append(&mut q.pending);
        q.pending = batch;
    }
}

struct HitsBack<'a> {
    queue: &'a Answers,
    hits: Option<HashMap<String, i64>>,
}

impl Drop for HitsBack<'_> {
    fn drop(&mut self) {
        let Some(hits) = self.hits.take() else {
            return;
        };
        let mut q = self.queue.queue();
        for (id, n) in hits {
            let c = q.hits.entry(id).or_insert(0);
            *c = c.saturating_add(n);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_queue_has_an_end() {
        let q = Answers::new();
        let first = q.keep(Answer::default());
        assert!(first.as_deref().is_some_and(|id| q.waits(id)));
        for _ in 1..MAX_PENDING {
            assert!(q.keep(Answer::default()).is_some());
        }
        assert_eq!(q.keep(Answer::default()), None);
        assert!(!q.waits("x"));
    }

    #[test]
    fn only_small_questions_keep_their_fields() {
        let two = |a: &str, b: &str| {
            let of = |k: &str, v: &str| (k.to_owned(), v.to_owned());
            HashMap::from([of("a", a), of("b", b)])
        };
        let long = "x".repeat(MAX_FIELDS);
        assert_eq!(kept_fields(two("1", "2")).len(), 2);
        assert!(kept_fields(two("1", &long)).is_empty());
    }
}
