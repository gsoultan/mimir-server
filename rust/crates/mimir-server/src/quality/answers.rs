// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Answers on their way to the database: written in batches, like usage
//! counts, so predictions never wait for it.

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use chrono::{DateTime, Utc};
use kakarot::{Code, Error};
use mimir_store as tables;
use stormbreaker::driver::postgres::AsyncPgDb;

use super::store;
use crate::accounts::store::new_id;
use crate::again::Turns;
use crate::auth::internal;
use crate::log;

/// The most answers that wait for the next flush. Past it, answers are
/// still given but not kept, so a slow database never holds up
/// predictions.
pub const MAX_PENDING: usize = 20_000;

/// The most a question's fields may take, names and values, to be kept
/// with its answer; a larger one is kept without them.
const MAX_FIELDS: usize = 8 << 10;

/// The most characters of a label its column holds.
const MAX_LABEL: usize = 200;

/// The one turn flushes take, and how long one waits for it: a flush takes
/// moments, so past that the database is in trouble.
const FLUSH: &str = "answers";
const WAIT: Duration = Duration::from_secs(20);

/// One prediction a model made: as it is kept.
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
    /// What is told of the photo or sound that was asked about.
    pub looks: Vec<(&'static str, f64)>,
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

/// What is kept of a label: its first 200 characters, which is all its
/// column holds, and no NUL, which PostgreSQL's text can't hold. An answer
/// and the truth about it are both cut so, and a long label still matches
/// itself.
pub fn kept_label(label: &str) -> Cow<'_, str> {
    if label.len() <= MAX_LABEL && !label.contains('\0') {
        return label.into();
    }
    let kept = label.chars().filter(|&c| c != '\0').take(MAX_LABEL);
    kept.collect::<String>().into()
}

/// The one of a model's `labels` that `kept` is the start of, or `kept`
/// itself when it wasn't cut.
pub fn whole_label<'a>(labels: &'a [String], kept: &'a str) -> &'a str {
    if kept.chars().count() < MAX_LABEL {
        return kept;
    }
    let whole = labels.iter().find(|l| kept_label(l) == kept);
    whole.map_or(kept, String::as_str)
}

/// Makes `a` one the database takes, whatever was asked.
fn fit(a: &mut Answer) {
    if let Cow::Owned(kept) = kept_label(&a.label) {
        a.label = kept;
    }
    // JSON in PostgreSQL holds no NUL either.
    let odd = |s: &String| s.contains('\0');
    if a.fields.iter().any(|(name, cell)| odd(name) || odd(cell)) {
        // No model has a column with one in its name, so it read nothing
        // from such a field.
        a.fields.retain(|name, _| !odd(name));
        a.fields
            .values_mut()
            .for_each(|cell| *cell = cell.replace('\0', ""));
    }
}

/// Whether what was said, a label and a number, matches the truth: the same
/// label, or a number within 10% of the real one (0.1 of it when it is 0), as
/// a number model's training score counts it.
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
    /// What a flush is writing now, still found here until it is stored.
    writing: Arc<Vec<Answer>>,
    dropped: u64,
    /// How often each known answer was given since the last flush.
    hits: HashMap<String, i64>,
}

/// The answers of every core that wait to be written.
#[derive(Default)]
pub struct Answers {
    queue: Mutex<Queue>,
    /// One flush at a time, on whichever core. One asked for while another
    /// writes waits for it, so it returns only once those are stored too.
    turns: Turns,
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
        fit(&mut a);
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

    /// Whether answer `id` isn't stored yet: it waits, or is being written.
    /// It looks through the queue rather than keep an index of it: feedback
    /// on an answer not yet written is rare, and predictions, which would
    /// each fill the index, are many.
    pub fn waits(&self, id: &str) -> bool {
        let q = self.queue();
        q.writing.iter().chain(&q.pending).any(|a| a.id == id)
    }

    /// Takes what waits, to write it.
    fn begin(&self) -> Batch<'_> {
        let mut q = self.queue();
        let all = Arc::new(std::mem::take(&mut q.pending));
        q.writing = all.clone();
        Batch {
            of: self,
            all,
            done: 0,
        }
    }

    /// Writes what waits, after the flush under way if there is one: when it
    /// returns, every answer kept before it is stored. What can't be written
    /// goes back to wait for next time, as room allows; an answer the
    /// database will never take is let go, so that it holds up no others.
    ///
    /// It goes on to its end even when the caller leaves part way: hits
    /// given up while they are committed might be counted twice.
    pub async fn flush(self: &Arc<Self>, db: &AsyncPgDb) -> Result<(), Error> {
        let (answers, db) = (self.clone(), db.clone());
        match kinetio::spawn(async move { answers.write(&db).await }).await {
            Ok(done) => done,
            Err(e) => Err(internal("write answers", e)),
        }
    }

    async fn write(&self, db: &AsyncPgDb) -> Result<(), Error> {
        let Some(_turn) = self.turns.take(FLUSH, WAIT).await else {
            return Err(Error::new(
                Code::UNAVAILABLE,
                "The latest answers are still being saved. Try again in a moment.",
            ));
        };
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
        let dropped = std::mem::take(&mut self.queue().dropped);
        if dropped > 0 {
            log::warn(
                "answers: queue full, some not kept for feedback",
                &[("dropped", dropped.into())],
            );
        }
        let mut batch = self.begin();
        if batch.all.is_empty() {
            return Ok(());
        }
        batch.store(db).await
    }
}

/// Answers being written, in order. Those that aren't stored when it goes,
/// even part way, are back in the queue.
struct Batch<'a> {
    of: &'a Answers,
    all: Arc<Vec<Answer>>,
    /// How many of them, from the first, are stored or let go.
    done: usize,
}

impl Batch<'_> {
    /// Stores the answers in one go. When the database refuses them, each
    /// half is tried by itself, and so on until those it won't take are
    /// alone and can be let go. That ends: it is at most two tries for each
    /// answer, and a few dozen in all when only one is refused.
    async fn store(&mut self, db: &AsyncPgDb) -> Result<(), Error> {
        let all = self.all.clone();
        // What is left to try, the next part last.
        let mut parts = vec![all.as_slice()];
        while let Some(part) = parts.pop() {
            let stored = store::add(db, part).await;
            match (stored, part) {
                (Ok(()), _) => {}
                (Err(e), _) if !store::refused(&e) => return Err(internal("add answers", e)),
                (Err(e), [a]) => log::warn(
                    "answers: the database won't take one, so it isn't kept for feedback",
                    &[
                        ("model_id", (&a.model_id).into()),
                        ("error", e.to_string().into()),
                    ],
                ),
                (Err(_), _) => {
                    let (first, rest) = part.split_at(part.len() / 2);
                    parts.extend([rest, first]);
                    continue;
                }
            }
            self.done = self.done.saturating_add(part.len());
        }
        Ok(())
    }
}

impl Drop for Batch<'_> {
    fn drop(&mut self) {
        if self.done >= self.all.len() {
            // They are many, so they are let go of after the queue is.
            self.of.queue().writing = Arc::default();
            return;
        }
        self.all = Arc::default();
        let mut q = self.of.queue();
        let all = Arc::unwrap_or_clone(std::mem::take(&mut q.writing));
        let room = MAX_PENDING.saturating_sub(q.pending.len());
        // They came first, and Go counts none of those left out.
        let mut back: Vec<Answer> = all.into_iter().skip(self.done).take(room).collect();
        back.append(&mut q.pending);
        q.pending = back;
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
    fn an_answer_waits_until_it_is_stored() {
        let q = Answers::new();
        let ids: Vec<String> = (0..4).filter_map(|_| q.keep(Answer::default())).collect();
        let waiting = || ids.iter().map(|id| q.waits(id)).collect::<Vec<_>>();
        let mut batch = q.begin();
        assert_eq!(waiting(), [true; 4], "while they are being written");
        let later = q.keep(Answer::default());
        batch.done = 1;
        // It stopped after the first: the rest wait again, before what came
        // after them.
        drop(batch);
        assert_eq!(waiting(), [false, true, true, true]);
        let mut batch = q.begin();
        assert_eq!(batch.all.last().map(|a| &a.id), later.as_ref());
        batch.done = batch.all.len();
        drop(batch);
        assert_eq!(waiting(), [false; 4]);
        assert!(q.queue().pending.is_empty());
    }

    #[test]
    fn answers_are_made_to_fit_their_table() {
        let long = "é".repeat(MAX_LABEL + 1);
        let kept = "é".repeat(MAX_LABEL);
        assert_eq!(kept_label("yes"), "yes");
        assert_eq!(kept_label(&kept), kept);
        assert_eq!(kept_label(&long), kept);
        assert_eq!(kept_label("y\0es"), "yes");
        let labels = ["yes".to_owned(), long.clone()];
        assert_eq!(whole_label(&labels, &kept), long);
        assert_eq!(whole_label(&labels, "yes"), "yes");
        assert_eq!(whole_label(&labels, &"x".repeat(MAX_LABEL)).len(), 200);

        let q = Answers::new();
        let of = |k: &str, v: &str| (k.to_owned(), v.to_owned());
        q.keep(Answer {
            label: long,
            fields: BTreeMap::from([of("age", "3\x000"), of("age\0", "9"), of("job", "cook")]),
            ..Answer::default()
        });
        let queue = q.queue();
        let a = &queue.pending[0];
        assert_eq!(a.label, kept);
        assert_eq!(
            a.fields,
            BTreeMap::from([of("age", "30"), of("job", "cook")])
        );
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
