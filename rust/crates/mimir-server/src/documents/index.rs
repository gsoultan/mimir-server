// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! A collection's passages in memory, ready to be searched by meaning and by
//! words, and the few collections all cores of the server keep so.
//!
//! A passage is matched two ways: by meaning, comparing the question's
//! embedding with every passage's, and by words, through the words
//! PostgreSQL's full-text search found in it. Each gives a ranking; the two
//! are merged by reciprocal rank fusion.
//!
//! What limits memory: a collection holds at most 50,000 passages, each at
//! most about 1,600 characters with its embedding in a byte per number.
//! The [`Indexes`] keep the [`MOST`] collections searched last, and fewer
//! when they come to more than [`MOST_BYTES`]; the one searched last always
//! stays.

use std::collections::HashMap;
use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Duration;

use kakarot::Error;
use kinetio::sync::oneshot;
use mimir_docs::index::{Graph, Hit, Vectors};
use mimir_store as tables;

use super::words::{top, Scored};
use super::{lexemes, words};
use crate::auth::internal;
use crate::files;

/// How many passages each way of matching puts forward before the two are
/// merged.
const CANDIDATES: usize = 40;
/// Damps the merge of the two rankings (reciprocal rank fusion): a passage
/// near the top of both beats one at the top of one.
const RRF_K: f64 = 60.0;
/// The fewest passages a collection is searched through a graph for; below
/// it, comparing every passage takes no time.
const GRAPH_FROM: usize = 2000;
/// How many passages a search through the graph looks at on its widest
/// layer: more finds the nearest more surely.
const GRAPH_SEARCH: usize = 128;
/// How many of the passages that hold a word of the question are ranked by
/// their words.
const MATCHED: usize = 400;

/// How many collections stay in memory.
const MOST: usize = 4;
/// How many bytes they may come to together.
const MOST_BYTES: usize = 1 << 30;
/// How long whoever asks for a collection waits for it to be read.
const PATIENCE: Duration = Duration::from_secs(120);

/// An embedding in a byte per number: a float32 scale, then each number over
/// the scale as a signed byte. Embeddings are compared by angle, which this
/// keeps to within a percent or so, at a quarter of the memory.
pub fn pack(v: &[f32]) -> Vec<u8> {
    let most = v.iter().fold(0f64, |m, &x| m.max(f64::from(x).abs()));
    let scale = (most / 127.0) as f32;
    let mut out = Vec::with_capacity(4 + v.len());
    out.extend(scale.to_le_bytes());
    if scale == 0.0 {
        out.resize(4 + v.len(), 0);
        return out;
    }
    let small = |x: &f32| f64::from(x / scale).round() as i8;
    out.extend(v.iter().map(|x| small(x).to_le_bytes()[0]));
    out
}

/// A passage held in memory.
#[derive(Debug)]
pub struct Held {
    pub id: Box<str>,
    /// Its document, by its place in [`Index::documents`].
    document: usize,
    pub number: i32,
    pub text: Box<str>,
    pub start: f64,
    pub end: f64,
}

/// A document's id and name.
#[derive(Clone, Debug)]
pub struct Named {
    pub id: Box<str>,
    pub name: Box<str>,
}

/// The passages whose embeddings are of one length. All are, unless some
/// were made by a model the collection no longer uses.
#[derive(Debug)]
struct Group {
    vectors: Vectors,
    /// The passage of each vector.
    of: Vec<usize>,
    /// Finds the nearest without comparing the question with all of them,
    /// once built (see [`Index::build_graphs`]).
    graph: OnceLock<Graph>,
}

impl Group {
    fn nearest(&self, q: &[f32], n: usize) -> Vec<Hit> {
        match self.graph.get() {
            Some(g) => g.nearest(&self.vectors, q, n, GRAPH_SEARCH),
            None => self.vectors.nearest(q, n),
        }
    }
}

/// A collection's passages in memory, in the order of their ids.
#[derive(Debug, Default)]
pub struct Index {
    passages: Vec<Held>,
    documents: Vec<Named>,
    groups: Vec<Group>,
    /// The passages that hold each word, as the full-text search has them.
    words: HashMap<Box<str>, Vec<u32>>,
    bytes: usize,
    /// Set once nobody will search it again, so its graph isn't finished.
    gone: AtomicBool,
}

/// Whoever has it last lets go of it, which may be a core that has others
/// waiting.
impl Drop for Index {
    fn drop(&mut self) {
        let words = std::mem::take(&mut self.words);
        let rest = (
            std::mem::take(&mut self.passages),
            std::mem::take(&mut self.groups),
        );
        if self.bytes > files::SMALL {
            files::let_go((words, rest));
        }
    }
}

impl Index {
    pub fn is_empty(&self) -> bool {
        self.passages.is_empty()
    }

    /// About how many bytes a search goes through.
    pub fn work(&self) -> usize {
        self.bytes
    }

    /// The passage at a place, with its document.
    pub fn get(&self, at: usize) -> Option<(&Held, &Named)> {
        let p = self.passages.get(at)?;
        Some((p, self.documents.get(p.document)?))
    }

    /// The documents of all passages, in their order.
    pub fn documents(&self) -> impl Iterator<Item = &Named> {
        self.passages
            .iter()
            .filter_map(|p| self.documents.get(p.document))
    }

    /// The passages nearest the question `q` in meaning, best first.
    pub fn nearest(&self, q: &[f32], n: usize) -> Vec<Scored> {
        let Some(group) = self.groups.iter().find(|g| g.vectors.width() == q.len()) else {
            return Vec::new(); // all made by another model
        };
        let found = group.nearest(q, n).into_iter().filter_map(|h| {
            let score = f64::from(h.similarity);
            group.of.get(h.index).map(|&at| Scored { at, score })
        });
        top(found.collect(), n)
    }

    /// The passages that hold a word of the question, best first.
    fn by_words(&self, question: &[String]) -> Vec<Scored> {
        let mut holds = vec![false; self.passages.len()];
        for word in question.iter().filter_map(|w| lexemes::of_word(w)) {
            for &at in self.words.get(word.as_str()).into_iter().flatten() {
                if let Some(h) = holds.get_mut(at as usize) {
                    *h = true;
                }
            }
        }
        let found = self.passages.iter().zip(&holds).enumerate();
        let (at, texts): (Vec<usize>, Vec<&str>) = found
            .filter(|(_, (_, holds))| **holds)
            .map(|(at, (p, _))| (at, &*p.text))
            .take(MATCHED)
            .unzip();
        let scores = words::rank(&texts, question);
        let all = at.into_iter().zip(scores);
        let all = all.map(|(at, score)| Scored { at, score }).collect();
        top(all, CANDIDATES)
    }

    /// The `n` passages that best answer `question`, whose embedding is
    /// `q`, best first: those near it in meaning and those that hold its
    /// words, merged.
    pub fn search(&self, question: &str, q: &[f32], n: usize) -> Vec<Scored> {
        let by_meaning = self.nearest(q, CANDIDATES);
        let words = words::search_words(question);
        let by_words = if words.is_empty() {
            Vec::new()
        } else {
            self.by_words(&words)
        };
        merge(&[by_meaning, by_words], n)
    }

    /// Every passage's embedding made one long again, in their order.
    pub fn unit_vectors(&self) -> Vec<Vec<f32>> {
        let mut out = vec![Vec::new(); self.passages.len()];
        for g in &self.groups {
            for (i, &at) in g.of.iter().enumerate() {
                let (Some((v, norm)), Some(o)) = (g.vectors.get(i), out.get_mut(at)) else {
                    continue;
                };
                let by = if norm > 0.0 { norm } else { 1.0 };
                *o = v.iter().map(|&x| f32::from(x) / by).collect();
            }
        }
        out
    }

    /// Whether it is large enough for comparing every passage to take a
    /// while.
    fn wants_graph(&self) -> bool {
        self.groups.iter().any(|g| g.of.len() >= GRAPH_FROM)
    }

    /// Builds the graphs of a large collection, which takes seconds to
    /// minutes, unless it goes first.
    fn build_graphs(&self) {
        let stop = || self.gone.load(Ordering::Relaxed);
        for g in self.groups.iter().filter(|g| g.of.len() >= GRAPH_FROM) {
            if let Some(graph) = Graph::build(&g.vectors, &stop) {
                let _ = g.graph.set(graph);
            }
        }
    }
}

/// Merges rankings by reciprocal rank fusion and keeps the `n` best.
fn merge(rankings: &[Vec<Scored>], n: usize) -> Vec<Scored> {
    let mut scores: HashMap<usize, f64> = HashMap::new();
    for ranking in rankings {
        for (rank, hit) in ranking.iter().enumerate() {
            *scores.entry(hit.at).or_default() += 1.0 / (RRF_K + rank as f64 + 1.0);
        }
    }
    let all = scores.into_iter().map(|(at, score)| Scored { at, score });
    top(all.collect(), n)
}

/// Makes an [`Index`] of passages that come some at a time, in the order of
/// their ids.
#[derive(Default)]
pub struct Maker {
    made: Index,
    /// Where each document is among the index's.
    places: HashMap<Box<str>, usize>,
}

impl Maker {
    /// For passages of these documents, given by id and name.
    pub fn new(documents: Vec<(String, String)>) -> Maker {
        let mut out = Maker::default();
        for (id, name) in documents {
            let (id, name) = (id.into_boxed_str(), name.into_boxed_str());
            out.places.insert(id.clone(), out.made.documents.len());
            out.made.documents.push(Named { id, name });
        }
        out
    }

    /// Adds passages. One with no embedding is never found, nor is one of a
    /// document added since the documents were read.
    pub fn add(&mut self, rows: Vec<tables::Passage>) {
        for r in rows {
            self.add_one(r);
        }
    }

    fn add_one(&mut self, r: tables::Passage) {
        let Some(&document) = self.places.get(r.document_id.as_str()) else {
            return;
        };
        let vector = r.vector.unwrap_or_default();
        let Some(numbers) = vector.get(4..) else {
            return;
        };
        let numbers: Vec<i8> = numbers.iter().map(|&b| i8::from_le_bytes([b])).collect();
        let made = &mut self.made;
        let at = made.passages.len();
        made.bytes += size_of::<Held>() + r.text.len() + numbers.len();
        put(&mut made.groups, at, &numbers);
        lexemes::stored(&r.search.0, |w| {
            made.bytes += size_of::<u32>();
            match made.words.get_mut(w) {
                Some(held) => held.push(at as u32),
                None => {
                    made.bytes += w.len() + size_of::<(Box<str>, Vec<u32>)>();
                    made.words.insert(w.into(), vec![at as u32]);
                }
            }
        });
        made.passages.push(Held {
            id: r.id.into(),
            document,
            number: r.number,
            text: r.text.into(),
            start: r.start_seconds,
            end: r.end_seconds,
        });
    }

    pub fn finish(self) -> Index {
        self.made
    }
}

/// Puts a passage's embedding with those of its length.
fn put(groups: &mut Vec<Group>, at: usize, numbers: &[i8]) {
    let there = groups
        .iter()
        .position(|g| g.vectors.width() == numbers.len());
    let place = there.unwrap_or_else(|| {
        groups.push(Group {
            vectors: Vectors::new(numbers.len()),
            of: Vec::new(),
            graph: OnceLock::new(),
        });
        groups.len() - 1
    });
    if let Some(g) = groups.get_mut(place) {
        if g.vectors.push(numbers) {
            g.of.push(at);
        }
    }
}

/// The collections searched last, shared by all cores. A collection whose
/// passages change is forgotten, and read again when it is next searched;
/// those who need the same one at once wait for one reading.
#[derive(Clone, Default)]
pub struct Indexes(Arc<Mutex<Kept>>);

#[derive(Default)]
struct Kept {
    /// By collection, the one searched last at the end.
    ready: Vec<(String, Arc<Index>)>,
    reading: HashMap<String, Reading>,
    /// How many readings were begun.
    count: u64,
}

/// A collection being read.
struct Reading {
    number: u64,
    waiting: Vec<oneshot::Sender<()>>,
}

impl Kept {
    fn drop_first(&mut self) {
        let (_, index) = self.ready.remove(0);
        index.gone.store(true, Ordering::Relaxed);
    }

    fn bytes(&self) -> usize {
        self.ready.iter().map(|(_, ix)| ix.bytes).sum()
    }

    fn forget(&mut self, collection: &str) {
        if let Some(at) = self.ready.iter().position(|(c, _)| c == collection) {
            let (_, index) = self.ready.remove(at);
            index.gone.store(true, Ordering::Relaxed);
        }
    }
}

/// What asking for a collection comes to.
enum Asked<'a> {
    Ready(Arc<Index>),
    /// Somebody else reads it; it ends when they are done.
    Wait(oneshot::Receiver<()>),
    /// Whoever asked is to read it.
    Read(Turn<'a>),
}

/// The turn to read a collection. Dropped, it lets those who wait go on,
/// however the reading ended.
struct Turn<'a> {
    all: &'a Indexes,
    collection: &'a str,
    number: u64,
}

impl Turn<'_> {
    /// Keeps what was read, unless the collection changed meanwhile. True
    /// when it is kept.
    fn keep(&self, index: &Arc<Index>) -> bool {
        let mut kept = self.all.lock();
        let now = kept.reading.get(self.collection).map(|r| r.number);
        if now != Some(self.number) {
            return false;
        }
        kept.forget(self.collection);
        kept.ready.push((self.collection.to_owned(), index.clone()));
        while kept.ready.len() > MOST || kept.ready.len() > 1 && kept.bytes() > MOST_BYTES {
            kept.drop_first();
        }
        true
    }
}

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        let mut kept = self.all.lock();
        let now = kept.reading.get(self.collection).map(|r| r.number);
        if now == Some(self.number) {
            // Dropped, the senders wake whoever waits on them.
            kept.reading.remove(self.collection);
        }
    }
}

impl Indexes {
    fn lock(&self) -> MutexGuard<'_, Kept> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn ask<'a>(&'a self, collection: &'a str) -> Asked<'a> {
        let mut kept = self.lock();
        if let Some(at) = kept.ready.iter().position(|(c, _)| c == collection) {
            let found = kept.ready.remove(at);
            let index = found.1.clone();
            kept.ready.push(found);
            return Asked::Ready(index);
        }
        if let Some(r) = kept.reading.get_mut(collection) {
            let (tx, rx) = oneshot::channel();
            r.waiting.push(tx);
            return Asked::Wait(rx);
        }
        kept.count += 1;
        let number = kept.count;
        let waiting = Vec::new();
        kept.reading
            .insert(collection.to_owned(), Reading { number, waiting });
        Asked::Read(Turn {
            all: self,
            collection,
            number,
        })
    }

    /// The collection's passages, which `read` reads when they aren't in
    /// memory.
    pub async fn get<R>(
        &self,
        collection: &str,
        read: impl FnOnce() -> R,
    ) -> Result<Arc<Index>, Error>
    where
        R: Future<Output = Result<Index, Error>>,
    {
        let got = kinetio::time::timeout(PATIENCE, async {
            let turn = loop {
                match self.ask(collection) {
                    Asked::Ready(index) => return Ok(index),
                    Asked::Wait(ended) => {
                        let _ = ended.await;
                    }
                    Asked::Read(turn) => break turn,
                }
            };
            let index = Arc::new(read().await?);
            if turn.keep(&index) && index.wants_graph() {
                build(index.clone());
            }
            Ok(index)
        });
        let late = || internal("read a collection's passages", "it takes too long");
        got.await.unwrap_or_else(|_| Err(late()))
    }

    /// Forgets a collection whose passages changed. One being read now
    /// serves whoever reads it and nobody after.
    pub fn forget(&self, collection: &str) {
        let mut kept = self.lock();
        kept.forget(collection);
        kept.reading.remove(collection);
    }
}

/// Builds the collection's graph on a thread of its own; until it is there
/// every passage is compared.
fn build(index: Arc<Index>) {
    drop(kinetio::spawn(async move {
        let building = async { files::aside(move || index.build_graphs()).await };
        crate::background::run("building a search index", building).await;
    }));
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;

    use super::*;

    fn passage(id: &str, document: &str, text: &str, v: &[f32]) -> tables::Passage {
        let words = words::search_words(text);
        let stored = words.iter().filter_map(|w| lexemes::of_word(w));
        let search: Vec<String> = stored.map(|w| format!("'{w}':1")).collect();
        tables::Passage {
            id: id.to_owned(),
            create_time: chrono::DateTime::UNIX_EPOCH,
            document_id: document.to_owned(),
            collection_id: "c".to_owned(),
            number: 1,
            text: text.to_owned(),
            vector: Some(pack(v)),
            search: stormbreaker::TsVector(search.join(" ")),
            start_seconds: 0.0,
            end_seconds: 0.0,
        }
    }

    fn shop() -> Index {
        let mut m = Maker::new(vec![("d".into(), "Guide.md".into())]);
        m.add(vec![
            passage("a", "d", "Returns are taken for 30 days.", &[1.0, 0.0]),
            passage("b", "d", "We ship on weekdays.", &[0.0, 1.0]),
            passage("c", "d", "A returned parcel is refunded.", &[0.7, 0.7]),
            passage("d", "d", "Made by another model.", &[1.0, 0.0, 0.0]),
            passage("e", "gone", "Of a document not known.", &[1.0, 0.0]),
        ]);
        let mut empty = passage("f", "d", "No embedding.", &[]);
        empty.vector = None;
        m.add(vec![empty]);
        m.finish()
    }

    fn ids(ix: &Index, found: &[Scored]) -> Vec<String> {
        let id = |s: &Scored| ix.get(s.at).map(|(p, _)| p.id.to_string());
        found.iter().filter_map(id).collect()
    }

    #[test]
    fn packs() {
        // quantize([0.5, -1, 0.25, 0.004]) and quantize of zeros.
        let v = pack(&[0.5, -1.0, 0.25, 0.004]);
        assert_eq!(v[..4], ((1.0f64 / 127.0) as f32).to_le_bytes());
        assert_eq!(&v[4..], [64, (-127i8).to_le_bytes()[0], 32, 1]);
        assert_eq!(pack(&[0.0, 0.0]), [0; 6]);
        assert_eq!(pack(&[]), [0; 4]);
    }

    #[test]
    fn finds_by_meaning_and_by_words() {
        let ix = shop();
        assert_eq!(ix.passages.len(), 4);
        assert_eq!(ids(&ix, &ix.nearest(&[1.0, 0.0], 9)), ["a", "c", "b"]);
        // "return" is in a (returns) and c (returned); b is only near.
        let found = ix.search("How do I return it?", &[0.0, 1.0], 9);
        assert_eq!(ids(&ix, &found), ["a", "c", "b"]);
        let want = 1.0 / 63.0 + 1.0 / 61.0;
        assert!((found[0].score - want).abs() < 1e-12, "{found:?}");
        assert_eq!(ix.search("weekdays", &[1.0, 0.0], 1).len(), 1);
        assert!(ix.search("the", &[1.0], 5).is_empty());
        assert!(Index::default().search("x", &[], 5).is_empty());
        let units = ix.unit_vectors();
        assert_eq!(units[0], [1.0, 0.0]);
        assert_eq!(units[3], [1.0, 0.0, 0.0]);
    }

    #[test]
    fn a_large_collection_is_found_through_its_graph() {
        let mut m = Maker::new(vec![("d".into(), "Guide.md".into())]);
        let at = |i: usize| {
            let a = i as f32 / 2500.0 * 3.0;
            [a.cos(), a.sin(), 0.1]
        };
        let rows = (0..2500).map(|i| passage(&format!("{i:05}"), "d", "x", &at(i)));
        m.add(rows.collect());
        let ix = m.finish();
        let compared = ids(&ix, &ix.nearest(&at(1200), 5));
        assert!(ix.wants_graph());
        ix.build_graphs();
        assert!(ix.groups[0].graph.get().is_some());
        assert_eq!(ids(&ix, &ix.nearest(&at(1200), 5)), compared);

        ix.gone.store(true, Ordering::Relaxed);
        let mut again = Maker::new(vec![("d".into(), "Guide.md".into())]);
        again.add(
            (0..2500)
                .map(|i| passage(&format!("{i}"), "d", "x", &at(i)))
                .collect(),
        );
        let ix = again.finish();
        ix.gone.store(true, Ordering::Relaxed);
        ix.build_graphs();
        assert!(ix.groups[0].graph.get().is_none(), "stopped when gone");
    }

    #[test]
    fn those_who_ask_at_once_share_one_reading() {
        kinetio::block_on(async {
            let all = Indexes::default();
            let read = Rc::new(Cell::new(0));
            let ask = |all: Indexes, read: Rc<Cell<u32>>| async move {
                let slow = || async {
                    read.set(read.get() + 1);
                    kinetio::time::sleep(Duration::from_millis(30)).await;
                    Ok(shop())
                };
                all.get("c", slow).await.unwrap()
            };
            let both: Vec<_> = (0..5)
                .map(|_| kinetio::spawn(ask(all.clone(), read.clone())))
                .collect();
            for one in both {
                assert_eq!(one.await.unwrap().passages.len(), 4);
            }
            assert_eq!(read.get(), 1);
            all.forget("c");
            ask(all.clone(), read.clone()).await;
            assert_eq!(read.get(), 2);
        });
    }

    #[test]
    fn a_change_while_reading_is_not_missed() {
        kinetio::block_on(async {
            let all = Indexes::default();
            let changing = all.clone();
            let old = all.get("c", || async move {
                changing.forget("c");
                Ok(Index::default())
            });
            assert!(old.await.unwrap().is_empty());
            let new = all.get("c", || async { Ok(shop()) }).await.unwrap();
            assert!(!new.is_empty(), "the old one was not kept");
        });
    }

    #[test]
    fn a_failed_or_dropped_reading_lets_the_next_go_on() {
        kinetio::block_on(async {
            let all = Indexes::default();
            let failed = all.get("c", || async { Err(internal("read", "no")) });
            assert!(failed.await.is_err());
            let never = all.get("c", std::future::pending);
            let short = Duration::from_millis(10);
            assert!(kinetio::time::timeout(short, never).await.is_err());
            assert!(all.get("c", || async { Ok(shop()) }).await.is_ok());
        });
    }

    #[test]
    fn keeps_the_collections_searched_last() {
        kinetio::block_on(async {
            let all = Indexes::default();
            for c in ["a", "b", "c", "d"] {
                all.get(c, || async { Ok(shop()) }).await.unwrap();
            }
            let no = || std::future::ready(Err(internal("read", "it was gone")));
            assert!(all.get("a", no).await.is_ok());
            all.get("e", || async { Ok(shop()) }).await.unwrap();
            assert!(all.get("b", no).await.is_err());
            assert!(all.get("a", no).await.is_ok());

            let mut big = shop();
            big.bytes = MOST_BYTES;
            all.get("f", || async { Ok(big) }).await.unwrap();
            assert!(all.get("a", no).await.is_err());
            assert!(all.get("f", no).await.is_ok());
        });
    }
}
