// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The collections that stay in memory for all cores to search, and how they
//! keep up with the database.
//!
//! A collection is read whole when it is first searched. A search that comes
//! [`KEEP`] after the database was last asked has it asked again: how many
//! documents there are, and which ended of late. That says what is new; only
//! when the numbers don't add up are the documents compared one by one. The
//! passages of new documents are read then, and all the others stay where
//! they are. One such reading of a collection goes on at a time. Whoever
//! searches meanwhile waits for it, for a [`MOMENT`] at most when there is
//! something to search already.
//!
//! What this server does to a document takes effect at once: one it deleted
//! is taken out before the call that deleted it is answered
//! ([`Indexes::take_out`]), and once it has read one, the next search has the
//! database asked ([`Indexes::ended`]). A document that couldn't be read
//! changes nothing.
//!
//! What limits memory: the collections searched last stay while they come to
//! no more than an eighth of what the server may use, and are no more than
//! [`MOST`]; the one searched last always stays. [`AT_ONCE`] collections are
//! read at a time, a page of rows each. When memory runs short,
//! [`Indexes::let_go`] gives back what isn't being searched.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::{Duration, Instant};

use chrono::{DateTime, TimeDelta, Utc};
use kakarot::{Code, Error};
use kinetio::sync::oneshot;
use kinetio::time::timeout;

use super::{Index, Named, Part};
use crate::auth::internal;
use crate::background::{caught, run};
use crate::files;
use crate::memguard;
use crate::predict::places::Places;

/// How long a collection is searched without asking the database whether it
/// changed: how late what another server did is seen.
const KEEP: Duration = Duration::from_secs(2);
/// How long until all its documents are compared though their number says
/// that nothing changed: a document that went and one that came late may
/// hide each other.
const COMPARE: Duration = Duration::from_secs(60);
/// How much earlier than the newest document one may have ended that wasn't
/// there yet: its passages took a while to be written, or the clock of the
/// server that read it is behind.
const LATE: TimeDelta = TimeDelta::seconds(10);
/// How long a search waits for what is new when it can do without.
const MOMENT: Duration = Duration::from_secs(1);
/// How long it waits for a collection that isn't in memory.
const PATIENCE: Duration = Duration::from_secs(120);
/// How long a reading may take, its wait for a turn included. None comes
/// near it unless the database hangs.
const LONGEST: Duration = Duration::from_secs(10 * 60);

/// How many collections stay in memory at most: as many teams may ask small
/// ones in turn, and none has to be read again for each question.
const MOST: usize = 64;
/// How many of them are read at once, but for the look whether anything
/// changed.
const AT_ONCE: usize = 2;
/// About how many bytes comparing a document goes through.
const COMPARED: usize = 100;

/// What the log calls it.
const READ: &str = "read a collection's passages";

/// A collection's documents that were read, as the database has them.
pub(in crate::documents) trait Source: Clone + 'static {
    /// How many there are.
    async fn count(&self) -> Result<usize, Error>;

    /// All there are, or those whose reading ended then or later.
    async fn documents(&self, since: Option<DateTime<Utc>>) -> Result<Vec<Named>, Error>;

    /// The passages of these documents.
    async fn passages(&self, of: Vec<Named>) -> Result<Part, Error>;
}

/// How much of the server's memory the collections may take together: an
/// eighth of it, within bounds.
fn share_of(budget: i64) -> usize {
    let share = usize::try_from(budget / 8).unwrap_or(0);
    share.clamp(64 << 20, 1 << 30)
}

/// The collections searched last, shared by all cores.
#[derive(Clone)]
pub struct Indexes(Arc<All>);

struct All {
    kept: Mutex<Kept>,
    /// The most bytes they may come to together.
    most_bytes: usize,
    /// [`PATIENCE`] and [`LONGEST`].
    patience: Duration,
    longest: Duration,
    /// The turns to read a collection, and to build a graph.
    reading: Places,
    building: Places,
}

#[derive(Default)]
struct Kept {
    /// The one searched last at the end.
    ready: Vec<Ready>,
    reading: HashMap<String, Reading>,
    /// How many readings were begun.
    count: u64,
}

/// A collection in memory.
struct Ready {
    collection: String,
    index: Arc<Index>,
    /// When the database is to be asked again whether it changed.
    ask: Instant,
    /// When all its documents are to be compared again.
    compare: Instant,
}

/// A collection being read.
struct Reading {
    number: u64,
    began: Instant,
    waiting: Vec<oneshot::Sender<Result<Done, Error>>>,
    /// The documents deleted since it began.
    deleted: Vec<String>,
    /// Whether another document was read since, which it may have missed.
    behind: bool,
}

/// What a reading came to.
#[derive(Clone)]
struct Done {
    index: Arc<Index>,
    /// See [`Reading::behind`].
    behind: bool,
}

impl Kept {
    fn find(&mut self, collection: &str) -> Option<&mut Ready> {
        self.ready.iter_mut().find(|r| r.collection == collection)
    }

    /// The same for a search, which makes it the one searched last.
    fn searched(&mut self, collection: &str) -> Option<&mut Ready> {
        let at = self.ready.iter().position(|r| r.collection == collection)?;
        let found = self.ready.remove(at);
        self.ready.push(found);
        self.ready.last_mut()
    }

    /// Lets those go that were searched longest ago while there are too
    /// many, or they take too much.
    fn make_room(&mut self, most_bytes: usize) {
        let mut bytes: usize = self.ready.iter().map(|r| r.index.work()).sum();
        while self.ready.len() > MOST || self.ready.len() > 1 && bytes > most_bytes {
            let first = self.ready.remove(0);
            bytes = bytes.saturating_sub(first.index.work());
        }
    }
}

/// What asking for a collection comes to.
enum Asked {
    Ready(Arc<Index>),
    /// It is being read.
    Wait(Wait),
    /// The same, once whoever asked has started it.
    Read(Turn, Wait),
}

/// The wait for a reading.
struct Wait {
    ended: oneshot::Receiver<Result<Done, Error>>,
    began: Instant,
    /// Whether there is nothing to search until then.
    first: bool,
}

impl Default for Indexes {
    fn default() -> Indexes {
        Indexes::within(share_of(memguard::budget()), PATIENCE, LONGEST)
    }
}

impl Indexes {
    fn within(most_bytes: usize, patience: Duration, longest: Duration) -> Indexes {
        Indexes(Arc::new(All {
            kept: Mutex::default(),
            most_bytes,
            patience,
            longest,
            reading: Places::new(AT_ONCE),
            building: Places::new(1),
        }))
    }

    fn lock(&self) -> MutexGuard<'_, Kept> {
        // Every change under the lock is complete in itself.
        self.0.kept.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn ask(&self, collection: &str) -> Asked {
        let mut kept = self.lock();
        let now = Instant::now();
        let (old, whole) = match kept.searched(collection) {
            Some(r) if now < r.ask => return Asked::Ready(r.index.clone()),
            Some(r) => (Some(r.index.clone()), now >= r.compare),
            None => (None, true),
        };
        let (tx, ended) = oneshot::channel();
        let number = kept.count + 1;
        let reading = kept.reading.entry(collection.to_owned());
        let r = reading.or_insert_with(|| Reading {
            number,
            began: now,
            waiting: Vec::new(),
            deleted: Vec::new(),
            behind: false,
        });
        // Those who left don't pile up.
        r.waiting.retain(|w| !w.is_closed());
        r.waiting.push(tx);
        let wait = Wait {
            ended,
            began: r.began,
            first: old.is_none(),
        };
        if r.number != number {
            return Asked::Wait(wait);
        }
        kept.count = number;
        let turn = Turn {
            all: self.clone(),
            collection: collection.to_owned(),
            number,
            old,
            whole,
            done: None,
        };
        Asked::Read(turn, wait)
    }

    /// The collection as it is in the database, or was a moment ago when
    /// what is new takes a while to be read or can't be.
    pub(in crate::documents) async fn get<S: Source>(
        &self,
        collection: &str,
        source: &S,
    ) -> Result<Arc<Index>, Error> {
        let began = Instant::now();
        let mut got: Option<Arc<Index>> = None;
        loop {
            let wait = match self.ask(collection) {
                Asked::Ready(index) => return Ok(index),
                Asked::Wait(wait) => wait,
                // A task of its own, so that the others get what they wait
                // for when this caller leaves.
                Asked::Read(turn, wait) => {
                    drop(kinetio::spawn(turn.read(source.clone())));
                    wait
                }
            };
            let (since, most) = if wait.first && got.is_none() {
                (began, self.0.patience)
            } else {
                (began.min(wait.began), MOMENT)
            };
            let left = most.saturating_sub(since.elapsed());
            match timeout(left, wait.ended).await {
                Ok(Ok(Ok(done))) if done.behind => got = Some(done.index),
                Ok(Ok(Ok(done))) => return Ok(done.index),
                ended => {
                    if let Some(index) = self.held(collection).or(got) {
                        return Ok(index);
                    }
                    return Err(match ended {
                        Ok(Ok(Err(e))) => e,
                        _ => still_being_read(),
                    });
                }
            }
        }
    }

    /// The collection as it is in memory now, without what was deleted
    /// through this server, if it is there.
    pub fn held(&self, collection: &str) -> Option<Arc<Index>> {
        self.lock().find(collection).map(|r| r.index.clone())
    }

    /// Has the next search look for a document this server has just read.
    pub fn ended(&self, collection: &str) {
        let mut kept = self.lock();
        if let Some(r) = kept.find(collection) {
            r.ask = Instant::now();
        }
        if let Some(r) = kept.reading.get_mut(collection) {
            r.behind = true;
        }
    }

    /// Takes out a document that was deleted. Should it still be there, it
    /// comes back when the database is next asked.
    pub fn take_out(&self, collection: &str, document: &str) {
        let mut kept = self.lock();
        if let Some(r) = kept.find(collection) {
            r.index = Arc::new(r.index.without(&[document]));
        }
        if let Some(r) = kept.reading.get_mut(collection) {
            r.deleted.push(document.to_owned());
        }
    }

    /// Forgets a collection that was deleted. Whoever waits for it asks once
    /// more, and finds nothing.
    pub fn forget(&self, collection: &str) {
        let mut kept = self.lock();
        kept.ready.retain(|r| r.collection != collection);
        let nothing = Done {
            index: Arc::default(),
            behind: true,
        };
        if let Some(r) = kept.reading.remove(collection) {
            tell(r.waiting, &Ok(nothing));
        }
    }

    /// Lets go of all collections but the one searched last, or of `all`,
    /// and says how many bytes that was. They are read again when they are
    /// next searched. One being read is left alone, as somebody waits for
    /// it.
    pub fn let_go(&self, all: bool) -> usize {
        let mut kept = self.lock();
        let go = kept.ready.len().saturating_sub(usize::from(!all));
        let gone = kept.ready.drain(..go);
        gone.map(|r| r.index.work()).sum()
    }

    /// How many bytes all but the one searched last take.
    pub fn beside_the_last(&self) -> usize {
        let kept = self.lock();
        let all = kept.ready.iter().rev().skip(1);
        all.map(|r| r.index.work()).sum()
    }
}

/// Said to whoever waited long enough for a collection to be read.
fn still_being_read() -> Error {
    Error::new(
        Code::UNAVAILABLE,
        "The server is still reading this collection. Try again in a minute.",
    )
}

/// Tells those who wait for a reading what it came to.
fn tell(waiting: Vec<oneshot::Sender<Result<Done, Error>>>, done: &Result<Done, Error>) {
    for w in waiting {
        let _ = w.send(done.clone());
    }
}

/// The turn to read a collection. Dropped, it ends the reading, however that
/// went.
struct Turn {
    all: Indexes,
    collection: String,
    number: u64,
    /// What there is already.
    old: Option<Arc<Index>>,
    /// Whether to compare all its documents.
    whole: bool,
    /// What came of it, and whether all documents were compared.
    done: Option<Result<(Arc<Index>, bool), Error>>,
}

impl Turn {
    async fn read<S: Source>(mut self, source: S) {
        let reading = timeout(self.all.0.longest, self.catch_up(&source));
        let done = caught("reading a collection", reading).await;
        self.done = Some(match done {
            Some(Ok(done)) => done,
            Some(Err(_)) => Err(internal(READ, "it takes too long")),
            None => Err(internal(READ, "it broke")),
        });
    }

    /// Brings the collection up to date with the database. Gives it, and
    /// whether all its documents were compared.
    async fn catch_up<S: Source>(&self, source: &S) -> Result<(Arc<Index>, bool), Error> {
        let old = self.old.clone().unwrap_or_default();
        let new = if self.whole {
            None
        } else {
            ended_lately(&old, source).await?
        };
        if new.as_ref().is_some_and(Vec::is_empty) && old.is_tidy() {
            return Ok((old, false));
        }
        let _turn = self.all.0.reading.take().await;
        let whole = new.is_none();
        let (mut index, new) = match new {
            Some(new) => (Index::clone(&old), new),
            None => {
                let all = source.documents(None).await?;
                let (size, old) = (all.len() * COMPARED, old.clone());
                files::work(size, move || old.compared(all)).await
            }
        };
        if !new.is_empty() {
            if index.count() < old.count() {
                // What is gone doesn't wait for what is new.
                self.keep(index.clone());
            }
            index = index.with(source.passages(new).await?);
        }
        if !index.is_tidy() {
            index = files::work(index.work(), move || index.tidied()).await;
        }
        Ok((self.keep(index), whole))
    }

    /// Has this searched from now on, without what was deleted since the
    /// reading began.
    fn keep(&self, index: Index) -> Arc<Index> {
        let mut kept = self.all.lock();
        let reading = kept.reading.get(&self.collection);
        let Some(r) = reading.filter(|r| r.number == self.number) else {
            return Arc::new(index); // the collection is gone
        };
        let (index, began) = (Arc::new(index.without(&r.deleted)), r.began);
        match kept.find(&self.collection) {
            Some(r) => r.index = index.clone(),
            None => kept.ready.push(Ready {
                collection: self.collection.clone(),
                index: index.clone(),
                ask: began,
                compare: began + COMPARE,
            }),
        }
        kept.make_room(self.all.0.most_bytes);
        drop(kept);
        for part in index.without_graphs() {
            build(self.all.0.building.clone(), part);
        }
        index
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        let mut kept = self.all.lock();
        let now = kept.reading.get(&self.collection).map(|r| r.number);
        if now != Some(self.number) {
            return; // the collection is gone
        }
        let Some(r) = kept.reading.remove(&self.collection) else {
            return;
        };
        let done = self.done.take();
        let mut held = None;
        if let Some(ready) = kept.find(&self.collection) {
            // One that failed is tried again as late as one that didn't.
            // Without an end, as its core is gone, the next search begins
            // another.
            if done.is_some() && !r.behind {
                ready.ask = r.began + KEEP;
            }
            if matches!(done, Some(Ok((_, true)))) {
                ready.compare = r.began + COMPARE;
            }
            held = Some(ready.index.clone());
        }
        drop(kept);
        // Without an answer, whoever waits is told that there is none.
        if let Some(done) = done {
            let done = done.map(|(index, _)| Done {
                index: held.unwrap_or(index),
                behind: r.behind,
            });
            tell(r.waiting, &done);
        }
    }
}

/// The documents that are new, going by those that ended lately; `None` when
/// that doesn't add up to how many there are, as some are gone or came late.
async fn ended_lately<S: Source>(old: &Index, source: &S) -> Result<Option<Vec<Named>>, Error> {
    let there = source.count().await?;
    let since = old.newest().and_then(|t| t.checked_sub_signed(LATE));
    let new = old.lacking(source.documents(since).await?);
    Ok((old.count() + new.len() == there).then_some(new))
}

/// Builds the graphs of a large part on a thread of its own, for one part at
/// a time. Until they are there every passage is compared.
fn build(turns: Places, part: Weak<Part>) {
    drop(kinetio::spawn(async move {
        let turn = turns.take().await;
        // It may be gone, or part of a larger one, by now.
        let Some(part) = part.upgrade() else { return };
        let building = files::aside(move || {
            let _turn = turn;
            part.build_graphs();
        });
        run("building a search index", building).await;
    }));
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
pub(super) mod tests {
    use std::collections::BTreeMap;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};

    use kinetio::time::sleep;
    use mimir_store as tables;

    use super::super::tests::{named, passage};
    use super::*;

    const TICK: Duration = Duration::from_millis(1);

    /// A collection's documents, as the database would have them, and what
    /// was asked about them.
    #[derive(Clone, Default)]
    struct Shop(Arc<Inner>);

    #[derive(Default)]
    struct Inner {
        /// When the reading of each ended, and its passages.
        documents: Mutex<BTreeMap<String, (i64, Vec<tables::Passage>)>>,
        /// How often it was asked, and how often for all documents.
        asked: AtomicUsize,
        listed: AtomicUsize,
        /// The documents whose passages were read, each time.
        read: Mutex<Vec<Vec<String>>>,
        fails: AtomicBool,
        /// Whether passages can't be read until it is opened again.
        shut: AtomicBool,
        /// How many read passages now, and did at most, among all who share
        /// this.
        reading: Arc<AtomicUsize>,
        most: Arc<AtomicUsize>,
    }

    impl Shop {
        /// One of documents of a passage each.
        fn of(ids: &[&str]) -> Shop {
            let shop = Shop::default();
            for (ended, id) in (100..).zip(ids) {
                shop.put(id, ended, &[id]);
            }
            shop
        }

        /// Has a document with these texts, whose reading ended then.
        fn put(&self, id: &str, ended: i64, texts: &[&str]) {
            let all = texts.iter().enumerate();
            let rows = all.map(|(i, text)| {
                let turn = (id.len() + text.len()) as f32;
                passage(&format!("{id}-{i}"), id, text, &[turn.cos(), turn.sin()])
            });
            let document = (ended, rows.collect());
            let mut all = self.0.documents.lock().unwrap();
            all.insert(id.into(), document);
        }

        fn delete(&self, id: &str) {
            self.0.documents.lock().unwrap().remove(id);
        }

        fn ask(&self) -> Result<(), Error> {
            self.0.asked.fetch_add(1, SeqCst);
            match self.0.fails.load(SeqCst) {
                true => Err(Error::new(Code::INTERNAL, "it is gone")),
                false => Ok(()),
            }
        }

        fn asked(&self) -> usize {
            self.0.asked.load(SeqCst)
        }

        fn listed(&self) -> usize {
            self.0.listed.load(SeqCst)
        }

        fn read(&self) -> Vec<Vec<String>> {
            self.0.read.lock().unwrap().clone()
        }

        fn fail(&self, fails: bool) {
            self.0.fails.store(fails, SeqCst);
        }

        fn shut(&self, shut: bool) {
            self.0.shut.store(shut, SeqCst);
        }

        /// Waits until its passages are being read.
        async fn is_read(&self) {
            while self.0.reading.load(SeqCst) == 0 {
                sleep(TICK).await;
            }
        }
    }

    impl Source for Shop {
        async fn count(&self) -> Result<usize, Error> {
            sleep(TICK).await;
            self.ask()?;
            Ok(self.0.documents.lock().unwrap().len())
        }

        async fn documents(&self, since: Option<DateTime<Utc>>) -> Result<Vec<Named>, Error> {
            sleep(TICK).await;
            self.ask()?;
            let since = since.map_or(i64::MIN, |t| t.timestamp());
            if since == i64::MIN {
                self.0.listed.fetch_add(1, SeqCst);
            }
            let all = self.0.documents.lock().unwrap();
            let found = all.iter().filter(|(_, (ended, _))| *ended >= since);
            Ok(found.map(|(id, (ended, _))| named(id, *ended)).collect())
        }

        async fn passages(&self, of: Vec<Named>) -> Result<Part, Error> {
            let s = &self.0;
            let now = s.reading.fetch_add(1, SeqCst) + 1;
            s.most.fetch_max(now, SeqCst);
            sleep(TICK).await;
            while s.shut.load(SeqCst) {
                sleep(TICK).await;
            }
            s.reading.fetch_sub(1, SeqCst);
            self.ask()?;
            let ids: Vec<String> = of.iter().map(|d| d.id.to_string()).collect();
            let mut rows = Vec::new();
            for id in &ids {
                let all = s.documents.lock().unwrap();
                rows.extend(all.get(id).into_iter().flat_map(|(_, rows)| rows.clone()));
            }
            rows.sort_by(|a, b| a.id.cmp(&b.id));
            s.read.lock().unwrap().push(ids);
            let mut part = Part::new(of);
            part.add(rows);
            Ok(part)
        }
    }

    /// Collections of a document each, searched in this order.
    pub async fn searched(collections: &[&str]) -> Indexes {
        let all = Indexes::default();
        for c in collections {
            all.get(c, &Shop::of(&["a"])).await.unwrap();
        }
        all
    }

    /// Has the next search ask the database, as one that comes later does.
    fn later(all: &Indexes) {
        for r in &mut all.lock().ready {
            r.ask = Instant::now();
        }
    }

    /// Has no search ask the database, however slow this machine is.
    fn soon(all: &Indexes) {
        for r in &mut all.lock().ready {
            r.ask = Instant::now() + LONGEST;
        }
    }

    fn there(index: &Index) -> Vec<String> {
        let mut all: Vec<_> = index.documents().map(|d| d.id.to_string()).collect();
        all.sort();
        all
    }

    #[test]
    fn those_who_ask_at_once_share_one_reading() {
        kinetio::block_on(async {
            let (all, shop) = (Indexes::default(), Shop::of(&["a", "b"]));
            let ask = || {
                let (all, shop) = (all.clone(), shop.clone());
                kinetio::spawn(async move { all.get("c", &shop).await.unwrap() })
            };
            let some: Vec<_> = (0..5).map(|_| ask()).collect();
            for one in some {
                assert_eq!(there(&one.await.unwrap()), ["a", "b"]);
            }
            assert_eq!(shop.read().len(), 1);
            // One who leaves takes nothing from the others.
            all.forget("c");
            shop.shut(true);
            assert!(timeout(TICK * 20, all.get("c", &shop)).await.is_err());
            let next = ask();
            shop.shut(false);
            assert_eq!(there(&next.await.unwrap()), ["a", "b"]);
            assert_eq!(shop.read().len(), 2);
        });
    }

    #[test]
    fn a_document_that_was_read_is_added_alone() {
        kinetio::block_on(async {
            let (all, shop) = (Indexes::default(), Shop::of(&["a", "b"]));
            let first = all.get("c", &shop).await.unwrap();
            soon(&all);
            shop.put("new", 200, &["new"]);
            assert_eq!(there(&all.get("c", &shop).await.unwrap()), ["a", "b"]);
            all.ended("c");
            let index = all.get("c", &shop).await.unwrap();
            assert_eq!(there(&index), ["a", "b", "new"]);
            assert_eq!(there(&first), ["a", "b"], "it changed under a search");
            let read = shop.read();
            assert_eq!(read, [vec!["a", "b"], vec!["new"]]);
            assert_eq!(shop.listed(), 1, "all were compared");

            // Nothing is made anew when nothing came, as when one couldn't
            // be read.
            later(&all);
            let asked = shop.asked();
            let same = all.get("c", &shop).await.unwrap();
            assert!(shop.asked() > asked);
            assert!(Arc::ptr_eq(&same, &index));
            assert_eq!(shop.read().len(), 2);
            assert_eq!(shop.listed(), 1);
        });
    }

    /// One that ends while the documents are read may have been missed.
    #[test]
    fn a_document_read_meanwhile_is_not_missed() {
        kinetio::block_on(async {
            let (all, shop) = (Indexes::default(), Shop::of(&["a"]));
            shop.shut(true);
            let (also, its) = (all.clone(), shop.clone());
            let asked = kinetio::spawn(async move { also.get("c", &its).await.unwrap() });
            shop.is_read().await;
            shop.put("b", 200, &["b"]);
            all.ended("c");
            shop.shut(false);
            assert_eq!(there(&asked.await.unwrap()), ["a", "b"]);
        });
    }

    #[test]
    fn what_another_server_does_is_seen_at_the_next_look() {
        kinetio::block_on(async {
            let (all, shop) = (Indexes::default(), Shop::of(&["a", "b"]));
            all.get("c", &shop).await.unwrap();
            soon(&all);
            shop.delete("a");
            shop.put("d", 200, &["d"]);
            assert_eq!(there(&all.get("c", &shop).await.unwrap()), ["a", "b"]);
            later(&all);
            assert_eq!(there(&all.get("c", &shop).await.unwrap()), ["b", "d"]);
            assert_eq!(shop.read(), [vec!["a", "b"], vec!["d"]]);

            // One goes and one comes that ended long before the newest, as
            // by a clock that is behind: their number says nothing. All are
            // compared now and then.
            shop.delete("b");
            shop.put("late", 100, &["late"]);
            later(&all);
            assert_eq!(there(&all.get("c", &shop).await.unwrap()), ["b", "d"]);
            for r in &mut all.lock().ready {
                (r.ask, r.compare) = (Instant::now(), Instant::now());
            }
            let index = all.get("c", &shop).await.unwrap();
            assert_eq!(there(&index), ["d", "late"]);
        });
    }

    #[test]
    fn a_deleted_document_is_gone_at_once() {
        kinetio::block_on(async {
            let (all, shop) = (Indexes::default(), Shop::of(&["a", "b"]));
            all.get("c", &shop).await.unwrap();
            soon(&all);
            let asked = shop.asked();
            shop.delete("a");
            all.take_out("c", "a");
            assert_eq!(there(&all.get("c", &shop).await.unwrap()), ["b"]);
            assert_eq!(there(&all.held("c").unwrap()), ["b"]);
            assert_eq!(shop.asked(), asked, "it needn't be asked");
            // It isn't one too few at the next look either.
            later(&all);
            all.get("c", &shop).await.unwrap();
            assert_eq!(shop.listed(), 1, "all were compared");

            // Nor does it come back with what was read when it was there,
            // the first time and later.
            for all in [Indexes::default(), all] {
                shop.put("x", 300, &["x"]);
                shop.put("y", 300, &["y"]);
                all.ended("c");
                shop.shut(true);
                let (also, its) = (all.clone(), shop.clone());
                let asked = kinetio::spawn(async move { also.get("c", &its).await.unwrap() });
                shop.is_read().await;
                shop.delete("x");
                all.take_out("c", "x");
                // What the reading has of it by now is found all the same.
                shop.put("x", 300, &["x"]);
                shop.shut(false);
                assert_eq!(there(&asked.await.unwrap()), ["b", "y"]);
                assert_eq!(there(&all.held("c").unwrap()), ["b", "y"]);
                shop.delete("x");
                shop.delete("y");
            }

            // One that is there after all comes back.
            all_there_again().await;
        });
    }

    async fn all_there_again() {
        let (all, shop) = (Indexes::default(), Shop::of(&["a", "b"]));
        all.get("c", &shop).await.unwrap();
        all.take_out("c", "a");
        later(&all);
        assert_eq!(there(&all.get("c", &shop).await.unwrap()), ["a", "b"]);
    }

    /// Sets it when it is dropped, so that a test ends that fails.
    struct Set<'a>(&'a AtomicBool);

    impl Drop for Set<'_> {
        fn drop(&mut self) {
            self.0.store(true, SeqCst);
        }
    }

    /// Whatever is read at that time, and on whichever core.
    #[test]
    fn no_core_finds_what_was_deleted() {
        const LAST: usize = 300;
        let (all, shop) = (Indexes::default(), Shop::default());
        // The documents whose deletion was answered, and whether that was
        // all.
        let (gone, over) = (Mutex::new(Vec::new()), AtomicBool::new(false));
        let search = async || {
            let gone: Vec<String> = gone.lock().unwrap().clone();
            let index = all.get("c", &shop).await.unwrap();
            assert_eq!(gone.iter().find(|id| index.holds(id)), None);
        };
        std::thread::scope(|cores| {
            let _over = Set(&over);
            for _ in 0..3 {
                cores.spawn(|| {
                    kinetio::block_on(async {
                        while !over.load(SeqCst) {
                            search().await;
                        }
                    });
                });
            }
            kinetio::block_on(async {
                for i in 0..=LAST {
                    shop.put(&i.to_string(), i as i64, &["one", "two"]);
                    all.ended("c");
                    if i % 3 == 2 {
                        // The others have it read by then, or halfway.
                        sleep(TICK * (i % 5) as u32).await;
                        let id = (i / 2).to_string();
                        shop.delete(&id);
                        all.take_out("c", &id);
                        gone.lock().unwrap().push(id);
                        search().await;
                    }
                }
            });
        });
        later(&all);
        let index = kinetio::block_on(all.get("c", &shop)).unwrap();
        assert!(index.holds(&LAST.to_string()));
        let mut found = there(&index);
        found.dedup();
        let left: Vec<String> = shop.0.documents.lock().unwrap().keys().cloned().collect();
        assert_eq!(found, left);
    }

    #[test]
    fn searches_go_on_while_a_document_is_read() {
        kinetio::block_on(async {
            let (all, shop) = (Indexes::default(), Shop::of(&["a", "b"]));
            all.get("c", &shop).await.unwrap();
            shop.shut(true);
            shop.put("large", 200, &["large"]);
            shop.delete("a");
            all.ended("c");
            // What is there does for those who search now, but for what is
            // gone.
            let began = Instant::now();
            for _ in 0..3 {
                assert_eq!(there(&all.get("c", &shop).await.unwrap()), ["b"]);
            }
            assert!(began.elapsed() < MOMENT * 10);
            shop.shut(false);
            while there(&all.held("c").unwrap()) != ["b", "large"] {
                sleep(TICK).await;
            }
            assert_eq!(shop.read().len(), 2);
        });
    }

    #[test]
    fn few_are_read_at_once() {
        kinetio::block_on(async {
            let (all, first) = (Indexes::default(), Shop::default());
            let shops = (0..6).map(|_| {
                let shop = Shop(Arc::new(Inner {
                    reading: first.0.reading.clone(),
                    most: first.0.most.clone(),
                    ..Inner::default()
                }));
                shop.put("a", 1, &["a"]);
                shop
            });
            let asked = shops.enumerate().map(|(i, shop)| {
                let all = all.clone();
                kinetio::spawn(async move { all.get(&i.to_string(), &shop).await.unwrap() })
            });
            for one in asked.collect::<Vec<_>>() {
                assert_eq!(there(&one.await.unwrap()), ["a"]);
            }
            assert_eq!(first.0.most.load(SeqCst), AT_ONCE);
        });
    }

    #[test]
    fn a_failed_reading_is_tried_again() {
        kinetio::block_on(async {
            let (all, shop) = (Indexes::default(), Shop::of(&["a"]));
            shop.fail(true);
            let ask = || {
                let (all, shop) = (all.clone(), shop.clone());
                kinetio::spawn(async move { all.get("c", &shop).await })
            };
            for one in [ask(), ask()] {
                let e = one.await.unwrap().unwrap_err();
                assert_eq!(e.message, "it is gone");
            }
            assert_eq!(shop.asked(), 1);
            shop.fail(false);
            assert_eq!(there(&all.get("c", &shop).await.unwrap()), ["a"]);
            // What is there does while the rest can't be had.
            shop.put("b", 200, &["b"]);
            shop.fail(true);
            later(&all);
            assert_eq!(there(&all.get("c", &shop).await.unwrap()), ["a"]);
            shop.fail(false);
            later(&all);
            assert_eq!(there(&all.get("c", &shop).await.unwrap()), ["a", "b"]);
        });
    }

    /// The core that reads a collection may be gone before the others are.
    #[test]
    fn a_reading_that_is_dropped_is_begun_again() {
        let (all, shop) = (Indexes::default(), Shop::of(&["a"]));
        kinetio::block_on(all.get("c", &shop)).unwrap();
        shop.put("b", 200, &["b"]);
        all.ended("c");
        shop.shut(true);
        kinetio::block_on(async {
            let asked = timeout(TICK * 20, all.get("c", &shop)).await;
            assert!(asked.is_err(), "nobody reads it");
            assert_eq!(all.lock().reading.len(), 1);
        });
        shop.shut(false);
        let index = kinetio::block_on(all.get("c", &shop)).unwrap();
        assert_eq!(there(&index), ["a", "b"]);
    }

    #[test]
    fn a_stuck_reading_ends() {
        kinetio::block_on(async {
            let shop = Shop::of(&["a"]);
            shop.shut(true);
            // Those who wait don't do so for good, though it goes on.
            let all = Indexes::within(1 << 30, TICK * 20, LONGEST);
            for _ in 0..2 {
                let e = all.get("c", &shop).await.unwrap_err();
                assert!(e.is(Code::UNAVAILABLE), "{e}");
            }
            assert_eq!(all.lock().reading.len(), 1);
            shop.shut(false);
            while all.get("c", &shop).await.is_err() {}
            assert_eq!(shop.read().len(), 1);

            let all = Indexes::within(1 << 30, PATIENCE, TICK * 20);
            shop.shut(true);
            let e = all.get("c", &shop).await.unwrap_err();
            assert!(e.is(Code::INTERNAL), "{e}");
            assert!(all.lock().reading.is_empty());
            shop.shut(false);
            while all.get("c", &shop).await.is_err() {}
            assert_eq!(there(&all.held("c").unwrap()), ["a"]);
        });
    }

    #[test]
    fn keeps_the_collections_searched_last() {
        kinetio::block_on(async {
            let names: Vec<String> = (0..=MOST).map(|i| i.to_string()).collect();
            let mut asked: Vec<&str> = names.iter().map(String::as_str).collect();
            // The first is searched again before the last.
            asked.insert(MOST, "0");
            let all = searched(&asked).await;
            let held = |all: &Indexes| -> Vec<String> {
                let kept = all.lock();
                kept.ready.iter().map(|r| r.collection.clone()).collect()
            };
            assert_eq!(held(&all), asked[2..]);

            // As many as there is room for, though at least one.
            let one = all.held("0").unwrap().work();
            let all = Indexes::within(one * 5 / 2, PATIENCE, LONGEST);
            for c in ["a", "b", "c"] {
                all.get(c, &Shop::of(&["a"])).await.unwrap();
            }
            assert_eq!(held(&all), ["b", "c"]);
            let large = Shop::of(&["a", "b", "c", "d", "e", "f"]);
            all.get("large", &large).await.unwrap();
            assert_eq!(held(&all), ["large"]);
            all.get("a", &Shop::of(&["a"])).await.unwrap();
            assert_eq!(held(&all), ["a"]);
        });
    }

    #[test]
    fn memory_is_given_back() {
        kinetio::block_on(async {
            let all = searched(&["a", "b", "c"]).await;
            let one = all.held("a").unwrap().work();
            assert!(one > 0);
            assert_eq!(all.let_go(false), one * 2);
            assert_eq!(all.let_go(false), 0);
            assert!(all.held("c").is_some());
            assert_eq!(all.let_go(true), one);
            assert_eq!(all.let_go(true), 0);
            // They are read again when they are searched.
            assert!(all.get("a", &Shop::of(&["a"])).await.is_ok());
        });
    }

    #[test]
    fn they_take_a_share_of_the_memory() {
        let budgets = [-1, 0, 1 << 30, 1_700_000_000, 1 << 40];
        let shares = budgets.map(share_of);
        assert_eq!(
            shares,
            [64 << 20, 64 << 20, 128 << 20, 212_500_000, 1 << 30]
        );
    }

    /// The next number of a splitmix64 sequence, below `n`.
    fn next(seed: &mut u64, n: usize) -> usize {
        *seed = seed.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let z = (*seed ^ (*seed >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        let z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        (z ^ (z >> 31)) as usize % n
    }

    /// All a search says, and all that is there.
    fn said(index: &Index) -> Vec<String> {
        let show = |s: &super::super::Scored| {
            let (p, d) = index.get(s.at).unwrap();
            format!("{} {} {} {:?}", p.id, p.text, d.name, s.score)
        };
        let mut out = Vec::new();
        for (question, q) in [
            ("Where are returned parcels sent?", [1.0, 0.0]),
            ("red shoes", [-0.3, 0.8]),
            ("Is it green?", [0.5, -0.5]),
            // More hold one of these than are ranked by their words.
            ("parcels or shoes or hats, red or green", [0.1, 0.9]),
        ] {
            out.extend(index.search(question, &q, 20).iter().map(show));
            out.extend(index.nearest(&q, 60).iter().map(show));
        }
        let units = index.documents().zip(index.unit_vectors());
        let mut units: Vec<String> = units.map(|(d, v)| format!("{} {v:?}", d.id)).collect();
        units.sort();
        out.extend(units);
        out
    }

    /// Whatever comes and goes, here or on another server, a search finds
    /// what it finds in an index read from scratch.
    #[test]
    fn it_finds_what_an_index_read_from_scratch_finds() {
        const WORDS: [&str; 7] = [
            "returns", "parcel", "red", "shoes", "green", "hats", "weekdays",
        ];
        kinetio::block_on(async {
            let (all, shop) = (Indexes::default(), Shop::default());
            let (seed, mut ids) = (&mut 7, Vec::<String>::new());
            for i in 0..600 {
                if next(seed, 3) > 0 || ids.is_empty() {
                    // Ids in no order, and many texts and embeddings alike.
                    let id = format!("{:04}-{i}", next(seed, 10_000));
                    let texts: Vec<String> = (0..1 + next(seed, 8))
                        .map(|_| format!("{} {}", WORDS[next(seed, 7)], WORDS[next(seed, 7)]))
                        .collect();
                    let texts: Vec<&str> = texts.iter().map(String::as_str).collect();
                    // Some clocks are behind.
                    let ended = i - [0, 0, 5, 40][next(seed, 4)];
                    shop.put(&id, ended, &texts);
                    ids.push(id);
                    if next(seed, 2) == 0 {
                        all.ended("c");
                    }
                } else {
                    let id = ids.swap_remove(next(seed, ids.len()));
                    shop.delete(&id);
                    if next(seed, 2) == 0 {
                        all.take_out("c", &id);
                    }
                }
                if i % 20 == 19 {
                    for r in &mut all.lock().ready {
                        (r.ask, r.compare) = (Instant::now(), Instant::now());
                    }
                    let index = all.get("c", &shop).await.unwrap();
                    let scratch = Indexes::default().get("c", &shop).await.unwrap();
                    assert_eq!(said(&index), said(&scratch), "after {i}");
                    assert_eq!(index.count(), scratch.count());
                } else if next(seed, 3) == 0 {
                    all.get("c", &shop).await.unwrap();
                }
            }
            let index = all.held("c").unwrap();
            assert!(index.documents().count() > 600, "more than are ranked");
            assert!(shop.read().len() > 50, "one after another");
        });
    }
}
