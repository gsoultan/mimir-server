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
//! A model without slots has a reader for each slot, made when an answer
//! starts there, and the answers share the processors.
//!
//! A cache is large, so an answer starts only once there is room for its
//! own in the memory that all models share (see [`crate::budget`]). A cache
//! in a slot is only kept for later: it goes when an answer of any model
//! needs its room, and with it the slot is as good as new. While an answer
//! waits for room it has a slot, but holds no cache.

use std::ops::Range;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::{Duration, Instant};

use ferrostat::model::Model;
use mimir_os::cpus;

use super::engine::{graph_at_once, Engine, Graph, Reader, Takes};
use crate::budget::{self, Idle, Place, Room};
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
    /// Each with a reader of its own, which the answer in it has to itself.
    Apart(Engine),
    /// All in one run of the graph, whose cache is that of all slots.
    Together(Model, Takes),
}

#[derive(Default)]
struct Slots {
    list: Vec<Slot>,
    /// How many answers are under way: those that have started, not those
    /// that have a slot and wait for room.
    live: usize,
    /// For a batched model: its graph, unless someone runs it, and whether
    /// there is one at all.
    graph: Option<Box<Graph>>,
    made: bool,
    /// The reads that wait for a run, and whether someone runs others now.
    queue: Vec<Ask>,
    running: bool,
}

#[derive(Default)]
struct Slot {
    taken: bool,
    /// What read the tokens the slot holds, for a model whose slots have
    /// readers of their own. An answer under way has it instead.
    reader: Option<Box<dyn Reader>>,
    /// The tokens the slot's cache holds, from position 0.
    cached: Vec<u32>,
    /// When the slot was last used, by [`budget::tick`]; 0 when it holds
    /// nothing.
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
        Sequences::new(Runs::Apart(engine), context, slots)
    }

    /// The slots of a batched model, whose graph takes so much.
    pub fn together(model: Model, takes: Takes, context: usize, slots: usize) -> Sequences {
        Sequences::new(Runs::Together(model, takes), context, slots)
    }

    fn new(runs: Runs, context: usize, slots: usize) -> Sequences {
        let slots = Arc::new(Watched::new(Slots {
            list: (0..slots).map(|_| Slot::default()).collect(),
            ..Slots::default()
        }));
        let keeper: Weak<Watched<Slots>> = Arc::downgrade(&slots);
        budget::keeper(keeper);
        Sequences {
            context,
            slots,
            runs,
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

    /// How long a cache a conversation of most tokens gets, and the bytes
    /// it takes. Fails if this server never has as many for it, and says
    /// what to do.
    fn takes(&self, most: usize) -> Result<(usize, usize)> {
        match &self.runs {
            Runs::Apart(engine) => {
                let length = engine.length(most.min(self.context), self.context);
                Ok((length, engine.takes(length)?))
            }
            Runs::Together(_, takes) => {
                takes.fits(self.context, true)?;
                Ok((self.context, takes.bytes()))
            }
        }
    }

    /// Waits for a free slot and takes the one whose cache starts with the
    /// longest part of prompt, short of its last token, which must be read
    /// for the logits that follow it. Then waits for room if that cache
    /// isn't there any more or is too short. The sequence holds that part;
    /// the caller reads the rest, and no more than most tokens in all.
    pub fn acquire(&self, cancel: &Cancel, prompt: &[u32], most: usize) -> Result<Sequence<'_>> {
        // One that never fits doesn't wait to hear so.
        let (_, bytes) = self.takes(most)?;
        let slot = self.slots.wait(cancel, |s| s.take(prompt))?;
        let mut s = self.sequence(slot);
        let place = budget::line_up(bytes);
        place.turn(cancel)?;
        s.start(Some((place, cancel)), prompt, most)?;
        Ok(s)
    }

    /// Takes a slot if one is free now. It never waits, neither for that
    /// nor for room, and nobody's cache goes for it but one of this model.
    pub fn try_acquire(&self, prompt: &[u32], most: usize) -> Option<Result<Sequence<'_>>> {
        let slot = self.slots.lock().take(prompt)?;
        let mut s = self.sequence(slot);
        Some(s.start(None, prompt, most).map(|()| s))
    }

    /// A slot that was taken. From here on it is given back, whatever
    /// happens.
    fn sequence(&self, slot: usize) -> Sequence<'_> {
        Sequence {
            of: self,
            slot,
            started: false,
            epoch: 0,
            tokens: Vec::new(),
            reader: None,
        }
    }

    /// Takes the reader last used then from its slot, if it is one of these
    /// and long enough for a conversation of length tokens; with `None`,
    /// the least recently used that is.
    fn take_over(&self, used: Option<u64>, length: usize) -> Option<Box<dyn Reader>> {
        let mut slots = self.slots.lock();
        let fits = |s: &Slot| s.reader.as_ref().is_some_and(|r| r.length() >= length);
        let s = slots
            .list
            .iter_mut()
            .filter(|s| used.map_or(!s.taken, |used| s.used == used) && fits(s))
            .min_by_key(|s| s.used)?;
        s.empty()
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
        while slots.queue.len() < slots.live && Instant::now() < until {
            slots = self.slots.sleep(slots, Some(until));
        }
        let batch = std::mem::take(&mut slots.queue);
        let mut graph = slots.graph.take();
        drop(slots);
        self.widest.fetch_max(batch.len(), Ordering::Relaxed);
        let ran = safe::run(
            || "running a language model batch".to_owned(),
            || answer(graph.as_mut().ok_or_else(lost)?, &batch),
        );
        if ran.is_err() {
            // The cache may be left unreadable. It is emptied, or goes if
            // it can't be: the next answer then starts with a new one.
            let emptied = safe::run(
                || "emptying a cache".to_owned(),
                || graph.as_mut().map_or(Ok(()), |g| g.reset()),
            );
            if emptied.is_err() {
                graph = None;
            }
        }
        let mut slots = self.slots.lock();
        if let Err(e) = ran {
            // Every slot starts afresh.
            for s in &mut slots.list {
                s.epoch += 1;
                s.cached.clear();
            }
            for a in &batch {
                *lock(&a.done) = Some(Err(e.clone()));
            }
        }
        slots.made = graph.is_some();
        slots.graph = graph;
        slots.running = false;
        self.slots.ring();
        slots
    }
}

/// Runs a batch and gives each read its logits.
fn answer(graph: &mut Graph, batch: &[Ask]) -> Result<()> {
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

impl Slot {
    /// The first tokens of prompt that the slot's cache holds, short of the
    /// last of it.
    fn part_of(&self, prompt: &[u32]) -> usize {
        let short = prompt.len().saturating_sub(1);
        short.min(common(&self.cached, prompt))
    }

    /// Takes out those tokens, and forgets the others.
    fn take_part(&mut self, prompt: &[u32]) -> Vec<u32> {
        let n = self.part_of(prompt);
        let mut tokens = std::mem::take(&mut self.cached);
        tokens.truncate(n);
        tokens
    }

    /// Leaves the slot as new, and returns its reader.
    fn empty(&mut self) -> Option<Box<dyn Reader>> {
        self.cached.clear();
        self.used = 0;
        self.reader.take()
    }
}

impl Slots {
    /// Takes the free slot whose cache starts with the longest part of
    /// prompt, and says which. What it holds stays in it until its answer
    /// starts.
    fn take(&mut self, prompt: &[u32]) -> Option<usize> {
        let (_, _, i) = self
            .list
            .iter()
            .enumerate()
            .filter(|(_, s)| !s.taken)
            .map(|(i, s)| (s.part_of(prompt), s.used, i))
            // The longest part, then the least recently used.
            .min_by_key(|&(n, used, i)| (usize::MAX - n, used, i))?;
        let s = self.list.get_mut(i)?;
        (s.taken, s.used) = (true, budget::tick());
        Some(i)
    }
}

/// The caches that no answer has now are kept for the next ones.
impl Idle for Watched<Slots> {
    fn kept(&self) -> Vec<(u64, usize)> {
        let slots = self.lock();
        let apart = slots.list.iter();
        let apart = apart.filter_map(|s| Some((s.used, s.reader.as_ref()?.bytes())));
        let mut all: Vec<_> = apart.collect();
        all.extend(slots.at_rest().map(|g| (slots.used(), g.bytes())));
        all
    }

    fn let_go(&self, used: u64) {
        let mut slots = self.lock();
        let kept = |s: &&mut Slot| s.used == used && s.reader.is_some();
        let reader = slots.list.iter_mut().find(kept).and_then(Slot::empty);
        let mut graph = None;
        if slots.at_rest().is_some() && slots.used() == used {
            graph = slots.graph.take();
            slots.made = false;
            for s in &mut slots.list {
                s.cached.clear();
            }
        }
        // Freed without the lock, since that takes a while.
        drop(slots);
        drop((reader, graph));
    }
}

impl Slots {
    /// The graph of a batched model, if no answer is under way.
    fn at_rest(&self) -> Option<&Graph> {
        self.graph.as_deref().filter(|_| self.live == 0)
    }

    /// When any of the slots was last used.
    fn used(&self) -> u64 {
        self.list.iter().map(|s| s.used).max().unwrap_or(0)
    }
}

/// How many tokens a and b start with alike.
pub(super) fn common(a: &[u32], b: &[u32]) -> usize {
    a.iter().zip(b).take_while(|(a, b)| a == b).count()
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
    /// Whether it has taken what the slot held, and gives back what it has
    /// of its own in place of it.
    started: bool,
    epoch: u64,
    /// The tokens the cache holds, from position 0.
    tokens: Vec<u32>,
    /// What reads them, unless the slots of the model read together. It
    /// goes if it fails.
    reader: Option<Box<dyn Reader>>,
}

/// Room for bytes. Whoever has a place in line waits for them; whoever has
/// none gets what is free. What mine takes back of the asker's own does as
/// well, and so does what is there meanwhile.
fn room<T>(
    place: Option<&(Place, &Cancel)>,
    bytes: usize,
    there: impl Fn() -> Option<T>,
    mine: impl Fn(Option<u64>) -> Option<T>,
) -> Result<Room<T>> {
    match place {
        Some((place, cancel)) => place.room(cancel, there, |used| mine(Some(used))),
        None => budget::spare(bytes)
            .map(Room::New)
            .or_else(|| mine(None).map(Room::Kept))
            .ok_or_else(|| Error::MemoryBudget(String::new())),
    }
}

impl Sequence<'_> {
    /// Gets what it reads a conversation of most tokens with, which starts
    /// with prompt: what its slot kept, if that is still there and long
    /// enough, or a new one once there is room. It holds nothing while it
    /// waits for that. With no place in line it doesn't wait.
    fn start(
        &mut self,
        place: Option<(Place, &Cancel)>,
        prompt: &[u32],
        most: usize,
    ) -> Result<()> {
        let (length, bytes) = self.of.takes(most)?;
        let engine = match &self.of.runs {
            Runs::Apart(engine) => engine,
            Runs::Together(model, _) => return self.join(model, place.as_ref(), bytes, prompt),
        };
        let kept = self.of.slots.lock().list.get_mut(self.slot).and_then(|s| {
            let tokens = s.take_part(prompt);
            s.empty().map(|reader| (reader, tokens))
        });
        self.started = true;
        // One that is too short goes here, before the wait.
        if let Some((reader, tokens)) = kept.filter(|(r, _)| r.length() >= length) {
            (self.reader, self.tokens) = (Some(reader), tokens);
            return Ok(());
        }
        let mine = |used| self.of.take_over(used, length);
        let room = room(place.as_ref(), bytes, || None, mine)?;
        // The next in line may look for room while this cache is made.
        drop(place);
        self.reader = Some(match room {
            Room::Kept(reader) => reader,
            Room::New(share) => safe::run(
                || "starting a language model".to_owned(),
                || engine.reader(length, share),
            )?,
        });
        Ok(())
    }

    /// Joins the answers under way in a batched model, whose graph the
    /// first of them makes. It keeps its place until then, so that others
    /// of the model don't look for room for one more.
    fn join(
        &mut self,
        model: &Model,
        place: Option<&(Place, &Cancel)>,
        bytes: usize,
        prompt: &[u32],
    ) -> Result<()> {
        let mut made = None;
        let there = || self.of.slots.lock().made.then_some(());
        loop {
            let mut slots = self.of.slots.lock();
            if !slots.made {
                slots.made = made.is_some();
                slots.graph = made.take();
            }
            if slots.made {
                slots.live += 1;
                self.started = true;
                if let Some(s) = slots.list.get_mut(self.slot) {
                    (self.epoch, self.tokens) = (s.epoch, s.take_part(prompt));
                }
                // One that somebody else made meanwhile, without the lock.
                drop(slots);
                drop(made);
                return Ok(());
            }
            drop(slots);
            let share = match room(place, bytes, there, |_| None)? {
                Room::New(share) => share,
                Room::Kept(()) => continue,
            };
            made = Some(Box::new(safe::run(
                || "starting a language model".to_owned(),
                || Graph::new(model, share),
            )?));
        }
    }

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
        let reader = &mut self.reader;
        let read = safe::run(
            || "running a language model".to_owned(),
            || {
                let r = reader.as_mut().ok_or_else(lost)?;
                let n = r.at_once(ids.len(), all);
                cpus::share(|| r.read(some(n), pos, all, out))?;
                Ok(n)
            },
        );
        read.map_err(|e| {
            // What it read may be left unreadable.
            self.reader = None;
            self.tokens.clear();
            match e {
                Error::Other(m) => Error::Other(format!("runtime: run language model: {m}")),
                e => e,
            }
        })
    }
}

impl Drop for Sequence<'_> {
    fn drop(&mut self) {
        let batched = self.of.batched();
        let mut slots = self.of.slots.lock();
        if batched && self.started {
            slots.live = slots.live.saturating_sub(1);
        }
        if let Some(s) = slots.list.get_mut(self.slot) {
            // One that never started left all in the slot.
            if self.started && (!batched || s.epoch == self.epoch) {
                s.cached = std::mem::take(&mut self.tokens);
                s.reader = self.reader.take();
            }
            let holds = batched || s.reader.is_some();
            s.used = if holds { budget::tick() } else { 0 };
            s.taken = false;
        }
        drop(slots);
        // Everyone who waits looks: one may have left meanwhile.
        self.of.slots.ring();
        // So does whoever waits for room, which this may give now.
        budget::changed();
    }
}
