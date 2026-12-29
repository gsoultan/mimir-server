// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Many conversations at once, and what each has read already.
//!
//! A language model writes several answers at once, each in a slot of its
//! key-value cache, and keeps what each slot read after its answer is done:
//! the prompt cache. A new answer takes the free slot whose cache starts
//! with the longest part of its prompt and reads only the rest, so the next
//! turn of a chat reads only the new message instead of the whole
//! conversation, and questions that share instructions or document passages
//! read them once.
//!
//! A model converted with several slots holds them all in one session and
//! reads the next token of every answer being written in one run:
//! continuous batching. No thread waits to do that: the first to ask runs
//! what all have asked, and those that ask meanwhile wait for the next.
//! A model without slots has a reader for each slot, made when the slot is
//! first taken, and the answers share the processors.

use std::ops::Range;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use ferrostat::model::Model;

use super::engine::{graph_at_once, Engine, Graph, Reader};
use crate::cancel::{lock, Cancel, Watched};
use crate::error::{Error, Result};
use crate::safe;

/// How long a batched run waits for the answers of the run before to ask
/// for their next token, so they go together rather than one run each. An
/// answer whose writer is slow, as one streaming to a slow client is,
/// misses the run rather than holding it up.
const GATHER: Duration = Duration::from_millis(5);

/// The slots of a language model and their caches.
pub(super) struct Sequences {
    /// Tokens each slot holds.
    context: usize,
    slots: Arc<Watched<Slots>>,
    runs: Runs,
    /// The most reads one run took.
    widest: AtomicUsize,
}

/// What the slots read with.
enum Runs {
    /// Each with a reader of its own, which whoever holds the slot has to
    /// itself; `None` until it is first needed, and after it failed.
    Apart(Engine, Vec<Mutex<Option<Box<dyn Reader>>>>),
    /// All in one run of the graph.
    Together(Model, Box<Mutex<Graph>>),
}

#[derive(Default)]
struct Slots {
    list: Vec<Slot>,
    clock: u64,
    /// For a batched model: the reads that wait for a run, and whether
    /// someone runs others now.
    queue: Vec<Ask>,
    running: bool,
}

struct Slot {
    free: bool,
    /// The tokens the slot's cache holds, from position 0.
    cached: Vec<u32>,
    /// When the slot was last taken, for least recently used.
    used: u64,
    /// Raised when the slot's cache is lost.
    epoch: u64,
}

/// A slot's wish to read ids at the positions from pos on.
pub(super) struct Read {
    pub slot: usize,
    pub ids: Vec<u32>,
    pub pos: usize,
}

/// A read that waits for a batched run.
struct Ask {
    read: Read,
    /// Wants the logits of every token, not only the last.
    all: bool,
    done: Arc<Mutex<Option<Result<Vec<f32>>>>>,
}

impl Sequences {
    /// The slots of a model that has none in its graph, each with a reader
    /// of its own.
    pub fn apart(engine: Engine, context: usize, slots: usize) -> Sequences {
        let readers = (0..slots).map(|_| Mutex::new(None)).collect();
        Sequences::new(Runs::Apart(engine, readers), context, slots)
    }

    /// The slots of a batched model.
    pub fn together(model: Model, context: usize, slots: usize) -> Result<Sequences> {
        let graph = Box::new(Mutex::new(Graph::new(&model)?));
        Ok(Sequences::new(Runs::Together(model, graph), context, slots))
    }

    fn new(runs: Runs, context: usize, slots: usize) -> Sequences {
        let empty = |_| Slot {
            free: true,
            cached: Vec::new(),
            used: 0,
            epoch: 0,
        };
        Sequences {
            context,
            runs,
            slots: Arc::new(Watched::new(Slots {
                list: (0..slots).map(empty).collect(),
                ..Slots::default()
            })),
            widest: AtomicUsize::new(0),
        }
    }

    /// How many answers the model writes at once.
    pub fn len(&self) -> usize {
        self.slots.lock().list.len()
    }

    /// Whether the slots read in one run.
    pub fn batched(&self) -> bool {
        matches!(self.runs, Runs::Together(..))
    }

    /// The most reads one run took.
    #[cfg(test)]
    pub fn widest(&self) -> usize {
        self.widest.load(Ordering::Relaxed)
    }

    /// Waits for a free slot and takes the one whose cache starts with the
    /// longest part of prompt, short of its last token, which must be read
    /// for the logits that follow it. The sequence holds that part; the
    /// caller reads the rest, and no more than most tokens in all.
    pub fn acquire(&self, cancel: &Cancel, prompt: &[u32], most: usize) -> Result<Sequence<'_>> {
        let taken = self.slots.wait(cancel, |s| s.take(prompt))?;
        self.sequence(taken, most)
    }

    /// Takes a slot if one is free now.
    pub fn try_acquire(&self, prompt: &[u32], most: usize) -> Option<Result<Sequence<'_>>> {
        let taken = self.slots.lock().take(prompt)?;
        Some(self.sequence(taken, most))
    }

    /// Readies a slot that was taken for a conversation of most tokens.
    fn sequence(&self, (slot, epoch, tokens): Taken, most: usize) -> Result<Sequence<'_>> {
        // From here on the slot is given back, whatever happens.
        let mut s = Sequence {
            of: self,
            slot,
            epoch,
            tokens,
        };
        if let Runs::Apart(engine, _) = &self.runs {
            let kept = s.with(|reader| {
                let fresh = reader.is_none();
                let r = match reader {
                    Some(r) => r,
                    None => reader.insert(engine.reader()?),
                };
                Ok(r.hold(most.min(self.context), self.context)? && !fresh)
            })?;
            if !kept {
                s.tokens.clear();
            }
        }
        Ok(s)
    }

    /// Runs a read in a batch with the others that wait.
    fn batched_read(
        &self,
        cancel: &Cancel,
        epoch: u64,
        read: Read,
        all: bool,
        out: &mut Vec<f32>,
    ) -> Result<()> {
        let done = Arc::new(Mutex::new(None));
        let _hook = self.slots.ring_on(cancel);
        let mut slots = self.slots.lock();
        if slots.list.get(read.slot).is_none_or(|s| s.epoch != epoch) {
            return Err(lost());
        }
        slots.queue.push(Ask {
            read,
            all,
            done: Arc::clone(&done),
        });
        self.slots.ring();
        loop {
            if let Some(got) = lock(&done).take() {
                out.append(&mut got?);
                return Ok(());
            }
            let mine = slots.queue.iter().position(|a| Arc::ptr_eq(&a.done, &done));
            if let (Err(e), Some(at)) = (cancel.check(), mine) {
                slots.queue.remove(at);
                return Err(e);
            }
            slots = match mine {
                Some(_) if !slots.running => self.lead(slots),
                // Its run goes on, and the cache is written either way.
                None => self.slots.sleep(slots, None),
                Some(_) => self.slots.sleep(slots, cancel.deadline()),
            };
        }
    }

    /// Runs all the reads that wait, after giving the answers of the last
    /// run a moment to ask again so they share this one.
    fn lead<'a>(&'a self, mut slots: MutexGuard<'a, Slots>) -> MutexGuard<'a, Slots> {
        slots.running = true;
        let until = Instant::now() + GATHER;
        while slots.queue.len() < slots.taken() && Instant::now() < until {
            slots = self.slots.sleep(slots, Some(until));
        }
        let batch = std::mem::take(&mut slots.queue);
        drop(slots);
        self.widest.fetch_max(batch.len(), Ordering::Relaxed);
        let ran = safe::run(
            || "running a language model batch".to_owned(),
            || self.run(&batch),
        );
        let mut slots = self.slots.lock();
        if let Err(e) = ran {
            // The cache may be left unreadable: every slot starts afresh.
            for s in &mut slots.list {
                s.epoch += 1;
                s.cached.clear();
            }
            for a in &batch {
                *lock(&a.done) = Some(Err(e.clone()));
            }
            self.renew();
        }
        slots.running = false;
        self.slots.ring();
        slots
    }

    /// Runs a batch and gives each read its logits.
    fn run(&self, batch: &[Ask]) -> Result<()> {
        let Runs::Together(_, graph) = &self.runs else {
            return Ok(());
        };
        let mut graph = lock(graph);
        let logits = graph.run(batch.iter().map(|a| &a.read), true)?;
        let tokens: usize = batch.iter().map(|a| a.read.ids.len()).sum();
        let width = logits.len() / tokens.max(1);
        let mut end = 0;
        for a in batch {
            end += a.read.ids.len();
            let n = if a.all { a.read.ids.len() } else { 1 };
            let rows = Range {
                start: end.saturating_sub(n) * width,
                end: end * width,
            };
            let rows = logits.get(rows).unwrap_or(&[]);
            *lock(&a.done) = Some(Ok(rows.to_vec()));
        }
        Ok(())
    }

    /// Empties the cache of a batched model after a failed run, with a new
    /// session if the old one can't be.
    fn renew(&self) {
        if let Runs::Together(model, graph) = &self.runs {
            let mut graph = lock(graph);
            let reset = safe::run(|| "emptying a cache".to_owned(), || graph.reset());
            if reset.is_err() {
                if let Ok(new) = Graph::new(model) {
                    *graph = new;
                }
            }
        }
    }
}

/// A slot that was taken: which, its epoch, and the tokens its cache holds
/// of the prompt.
type Taken = (usize, u64, Vec<u32>);

impl Slots {
    fn take(&mut self, prompt: &[u32]) -> Option<Taken> {
        let short = prompt.len().saturating_sub(1);
        let (_, _, i) = self
            .list
            .iter()
            .enumerate()
            .filter(|(_, s)| s.free)
            .map(|(i, s)| (short.min(common(&s.cached, prompt)), s.used, i))
            // The longest part, then the least recently used.
            .min_by_key(|&(n, used, i)| (usize::MAX - n, used, i))?;
        self.clock += 1;
        let clock = self.clock;
        let s = self.list.get_mut(i)?;
        (s.free, s.used) = (false, clock);
        let mut tokens = std::mem::take(&mut s.cached);
        tokens.truncate(short.min(common(&tokens, prompt)));
        Some((i, s.epoch, tokens))
    }

    /// How many slots are taken.
    fn taken(&self) -> usize {
        self.list.iter().filter(|s| !s.free).count()
    }
}

/// How many tokens a and b start with alike.
pub(super) fn common(a: &[u32], b: &[u32]) -> usize {
    a.iter().zip(b).take_while(|(a, b)| a == b).count()
}

/// How many answers read with a reader of their own now, over all models.
static READING: AtomicUsize = AtomicUsize::new(0);

/// A read that goes on.
struct Reading(usize);

impl Reading {
    /// Does a read on its share of the processors. One answer alone reads
    /// fastest on all of them, but several that each use all wait for one
    /// another: four at once then wrote less in all than one alone.
    fn share<R>(read: impl FnOnce() -> R) -> R {
        let now = Reading(READING.fetch_add(1, Ordering::Relaxed) + 1);
        let all = looma::current_num_threads();
        looma::with_max_threads(all / now.0, read)
    }
}

impl Drop for Reading {
    fn drop(&mut self) {
        READING.fetch_sub(1, Ordering::Relaxed);
    }
}

fn lost() -> Error {
    Error::Other("runtime: the model's cache was reset after a failed run".into())
}

/// A slot taken for one answer: the tokens its cache holds, which it reads
/// more of and may go back on. Dropping it gives the slot back, with what
/// its cache holds for the next answer.
pub(super) struct Sequence<'a> {
    of: &'a Sequences,
    slot: usize,
    epoch: u64,
    /// The tokens the cache holds, from position 0.
    tokens: Vec<u32>,
}

impl Sequence<'_> {
    /// The tokens the slot's cache holds.
    pub fn tokens(&self) -> &[u32] {
        &self.tokens
    }

    /// Forgets the cache past its first n tokens, as when a guess at the
    /// next tokens turned out wrong. The keys and values past n stay in the
    /// cache but no later read sees them: a token reads only the positions
    /// before its own.
    pub fn rewind(&mut self, n: usize) {
        self.tokens.truncate(n);
    }

    /// Reads ids after the tokens the cache holds, and puts the logits of
    /// the last in out, or of every one with all set. It reads a long
    /// prompt a part at a time.
    pub fn feed(
        &mut self,
        cancel: &Cancel,
        mut ids: &[u32],
        all: bool,
        out: &mut Vec<f32>,
    ) -> Result<()> {
        out.clear();
        while !ids.is_empty() {
            cancel.check()?;
            let end = self.tokens.len().saturating_add(ids.len());
            if end > self.of.context {
                let most = self.of.context;
                return Err(Error::Other(format!(
                    "runtime: {end} tokens don't fit a context of {most}"
                )));
            }
            if !all {
                out.clear();
            }
            let n = self.read(cancel, ids, all, out)?;
            let (read, rest) = ids.split_at(n.min(ids.len()));
            self.tokens.extend_from_slice(read);
            ids = rest;
        }
        Ok(())
    }

    /// Reads the first of ids, and says how many.
    fn read(
        &mut self,
        cancel: &Cancel,
        ids: &[u32],
        all: bool,
        out: &mut Vec<f32>,
    ) -> Result<usize> {
        let pos = self.tokens.len();
        let some = |n: usize| ids.get(..n).unwrap_or(ids);
        if self.of.batched() {
            let n = graph_at_once(ids.len(), all);
            let read = Read {
                slot: self.slot,
                ids: some(n).to_vec(),
                pos,
            };
            self.of.batched_read(cancel, self.epoch, read, all, out)?;
            return Ok(n);
        }
        let read = self.with(|reader| {
            let r = reader.as_mut().ok_or_else(lost)?;
            let n = r.at_once(ids.len(), all);
            Reading::share(|| r.read(some(n), pos, all, out))?;
            Ok(n)
        });
        read.map_err(|e| match e {
            Error::Other(m) => Error::Other(format!("runtime: run language model: {m}")),
            e => e,
        })
    }

    /// Does f with the slot's reader, which goes if it fails: what it read
    /// may be left unreadable.
    fn with<R>(&mut self, f: impl FnOnce(&mut Option<Box<dyn Reader>>) -> Result<R>) -> Result<R> {
        let Runs::Apart(_, readers) = &self.of.runs else {
            return Err(lost());
        };
        let mut reader = lock(readers.get(self.slot).ok_or_else(lost)?);
        let done = safe::run(|| "running a language model".to_owned(), || f(&mut reader));
        if done.is_err() {
            *reader = None;
            self.tokens.clear();
        }
        done
    }
}

impl Drop for Sequence<'_> {
    fn drop(&mut self) {
        let mut slots = self.of.slots.lock();
        if let Some(s) = slots.list.get_mut(self.slot) {
            if s.epoch == self.epoch {
                s.cached = std::mem::take(&mut self.tokens);
            }
            s.free = true;
        }
        drop(slots);
        // Everyone who waits looks: one may have left meanwhile.
        self.of.slots.ring();
    }
}
