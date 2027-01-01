// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! A collection's passages in memory, ready to be searched by meaning and by
//! words.
//!
//! A passage is matched two ways: by meaning, comparing the question's
//! embedding with every passage's, and by words, through the words
//! PostgreSQL's full-text search found in it. Each gives a ranking; the two
//! are merged by reciprocal rank fusion.
//!
//! Documents come and go while people search, so an [`Index`] is made of
//! parts that nothing changes once they are made. What is new is another
//! part and what is gone is marked; now and then small parts are put
//! together and worn ones made anew ([`Index::tidied`]). A search finds in
//! them just what it would find had all been read at once. Which collections
//! stay in memory, and how they keep up with the database, is in [`kept`].
//!
//! What limits memory: a collection holds at most 50,000 passages, each at
//! most about 1,600 characters with its embedding in a byte per number.
//! While parts are put together, their embeddings and words are there twice
//! and their texts once.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock, Weak};

use chrono::{DateTime, Utc};
use mimir_docs::index::{Graph, Hit, Vectors};
use mimir_store as tables;

use super::words::{top, Scored};
use super::{lexemes, words};
use crate::files;

mod kept;

#[cfg(test)]
pub(crate) use kept::tests::searched;
pub use kept::Indexes;
pub(super) use kept::Source;

/// How many passages each way of matching puts forward before the two are
/// merged.
const CANDIDATES: usize = 40;
/// Damps the merge of the two rankings (reciprocal rank fusion): a passage
/// near the top of both beats one at the top of one.
const RRF_K: f64 = 60.0;
/// The fewest passages a part is searched through a graph for; below it,
/// comparing every passage takes no time.
const GRAPH_FROM: usize = 2000;
/// How many passages a search through the graph looks at on its widest
/// layer: more finds the nearest more surely.
const GRAPH_SEARCH: usize = 128;
/// How many of the passages that hold a word of the question are ranked by
/// their words.
const MATCHED: usize = 400;
/// The size a smaller part counts as, so that adding a document at a time
/// doesn't leave many tiny ones.
const SMALL: usize = 64;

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

/// A passage held in memory. Parts made of others share its texts with
/// them.
#[derive(Clone, Debug)]
pub struct Held {
    pub id: Arc<str>,
    /// Its document, by its place among those of its part.
    document: usize,
    pub number: i32,
    pub text: Arc<str>,
    pub start: f64,
    pub end: f64,
}

/// A document that was read.
#[derive(Clone, Debug)]
pub struct Named {
    pub id: Arc<str>,
    pub name: Arc<str>,
    /// When its reading ended. One that was read again has another time, and
    /// other passages.
    ended: Option<DateTime<Utc>>,
    /// How many of its passages are in its part.
    passages: usize,
}

impl Named {
    pub fn new(id: String, name: String, ended: Option<DateTime<Utc>>) -> Named {
        Named {
            id: id.into(),
            name: name.into(),
            ended,
            passages: 0,
        }
    }

    /// Which reading of which document this is.
    fn reading(&self) -> (&str, Option<DateTime<Utc>>) {
        (&self.id, self.ended)
    }
}

/// The passages whose embeddings are of one length. All are, unless some
/// were made by a model the collection no longer uses.
#[derive(Debug)]
struct Group {
    vectors: Vectors,
    /// The passage of each vector.
    of: Vec<usize>,
    /// Finds the nearest without comparing the question with all of them,
    /// once built (see [`Part::build_graphs`]).
    graph: OnceLock<Graph>,
}

/// Some of a collection's documents with their passages, which were read or
/// put together at once. Both are in the order of their ids.
#[derive(Debug, Default)]
pub struct Part {
    documents: Vec<Named>,
    passages: Vec<Held>,
    groups: Vec<Group>,
    /// The passages that hold each word, as the full-text search has them.
    words: HashMap<Box<str>, Vec<u32>>,
    /// When the reading of the last document ended.
    newest: Option<DateTime<Utc>>,
    /// About what it takes in memory.
    bytes: usize,
    /// Set once somebody builds its graphs.
    building: AtomicBool,
}

/// Whoever has it last lets go of it, which may be a core that has others
/// waiting.
impl Drop for Part {
    fn drop(&mut self) {
        let words = std::mem::take(&mut self.words);
        let rest = (
            std::mem::take(&mut self.documents),
            std::mem::take(&mut self.passages),
            std::mem::take(&mut self.groups),
        );
        if self.bytes > files::SMALL {
            files::let_go((words, rest));
        }
    }
}

impl Part {
    /// For the passages of these documents, which are then added.
    pub fn new(mut documents: Vec<Named>) -> Part {
        documents.sort_unstable_by(|a, b| a.id.cmp(&b.id));
        let mut out = Part::default();
        for d in &mut documents {
            d.passages = 0;
            out.newest = out.newest.max(d.ended);
            out.bytes += size_of::<Named>() + d.id.len() + d.name.len();
        }
        out.documents = documents;
        out
    }

    /// Adds passages, which come in the order of their ids. One with no
    /// embedding is never found, nor is one of another document.
    pub fn add(&mut self, rows: Vec<tables::Passage>) {
        for r in rows {
            self.add_one(r);
        }
    }

    fn add_one(&mut self, r: tables::Passage) {
        let Some(document) = place(&self.documents, &r.document_id) else {
            return;
        };
        let vector = r.vector.unwrap_or_default();
        let Some(numbers) = vector.get(4..) else {
            return;
        };
        let numbers: Vec<i8> = numbers.iter().map(|&b| i8::from_le_bytes([b])).collect();
        let at = self.passages.len();
        self.hold(Held {
            id: r.id.into(),
            document,
            number: r.number,
            text: r.text.into(),
            start: r.start_seconds,
            end: r.end_seconds,
        });
        self.put(at, &numbers);
        lexemes::stored(&r.search.0, |w| self.note(w, std::iter::once(at as u32)));
    }

    fn hold(&mut self, p: Held) {
        if let Some(d) = self.documents.get_mut(p.document) {
            d.passages += 1;
        }
        self.bytes += size_of::<Held>() + p.id.len() + p.text.len();
        self.passages.push(p);
    }

    /// Puts a passage's embedding with those of its length.
    fn put(&mut self, at: usize, numbers: &[i8]) {
        let there = self
            .groups
            .iter()
            .position(|g| g.vectors.width() == numbers.len());
        let place = there.unwrap_or_else(|| {
            self.groups.push(Group {
                vectors: Vectors::new(numbers.len()),
                of: Vec::new(),
                graph: OnceLock::new(),
            });
            self.groups.len() - 1
        });
        if let Some(g) = self.groups.get_mut(place) {
            if g.vectors.push(numbers) {
                g.of.push(at);
                self.bytes += numbers.len() + size_of::<usize>();
            }
        }
    }

    /// Notes that the passages at these places hold a word.
    fn note(&mut self, word: &str, at: impl Iterator<Item = u32>) {
        let mut at = at.peekable();
        if at.peek().is_none() {
            return;
        }
        let held = match self.words.get_mut(word) {
            Some(held) => held,
            None => {
                self.bytes += word.len() + size_of::<(Box<str>, Vec<u32>)>();
                self.words.entry(word.into()).or_default()
            }
        };
        let before = held.len();
        held.extend(at);
        self.bytes += (held.len() - before) * size_of::<u32>();
    }

    /// The documents of several pieces that are still there, as one part.
    fn of(pieces: &[Piece]) -> Part {
        let mut all: Vec<(usize, usize, &Held)> = Vec::new();
        for (i, piece) in pieces.iter().enumerate() {
            all.extend(piece.passages().map(|(at, p)| (i, at, p)));
        }
        // Those of each piece are in order already, which this makes use of.
        all.sort_by(|a, b| a.2.id.cmp(&b.2.id));
        let documents = pieces.iter().flat_map(Piece::documents);
        let mut made = Part::new(documents.cloned().collect());
        // Where each passage of each piece goes.
        let mut to: Vec<Vec<Option<u32>>> = pieces
            .iter()
            .map(|piece| vec![None; piece.part.passages.len()])
            .collect();
        for (piece, at, p) in all {
            let named = pieces
                .get(piece)
                .and_then(|piece| piece.part.documents.get(p.document));
            let Some(document) = named.and_then(|d| place(&made.documents, &d.id)) else {
                continue;
            };
            if let Some(goes) = to.get_mut(piece).and_then(|to| to.get_mut(at)) {
                *goes = Some(made.passages.len() as u32);
            }
            made.hold(Held {
                document,
                ..p.clone()
            });
        }
        let mut vectors: Vec<(u32, &[i8])> = Vec::with_capacity(made.passages.len());
        for (piece, to) in pieces.iter().zip(&to) {
            let goes = |at: u32| to.get(at as usize).copied().flatten();
            for g in &piece.part.groups {
                let each = g.of.iter().enumerate();
                vectors.extend(
                    each.filter_map(|(i, &at)| Some((goes(at as u32)?, g.vectors.get(i)?.0))),
                );
            }
            for (word, held) in &piece.part.words {
                made.note(word, held.iter().filter_map(|&at| goes(at)));
            }
        }
        vectors.sort_unstable_by_key(|(at, _)| *at);
        for (at, numbers) in vectors {
            made.put(at as usize, numbers);
        }
        for held in made.words.values_mut() {
            held.sort();
        }
        made
    }

    /// Whether it is large enough for comparing every passage to take a
    /// while.
    fn wants_graph(&self) -> bool {
        self.groups.iter().any(|g| g.of.len() >= GRAPH_FROM)
    }

    /// Builds the graphs of a large part, which takes seconds to minutes,
    /// unless nobody else has it any more.
    fn build_graphs(self: &Arc<Part>) {
        let stop = || Arc::strong_count(self) == 1;
        for g in self.groups.iter().filter(|g| g.of.len() >= GRAPH_FROM) {
            if let Some(graph) = Graph::build(&g.vectors, &stop) {
                let _ = g.graph.set(graph);
            }
        }
    }
}

/// The place of the document with this id among some in the order of their
/// ids.
fn place(documents: &[Named], id: &str) -> Option<usize> {
    documents.binary_search_by(|d| (*d.id).cmp(id)).ok()
}

/// A part of an index and which of its documents are gone since it was made.
#[derive(Clone, Debug)]
struct Piece {
    part: Arc<Part>,
    /// Whether each document is gone, in their order; empty while none is.
    gone: Arc<[bool]>,
    /// How many documents are gone, and how many passages with them.
    lost_documents: usize,
    lost_passages: usize,
}

impl Piece {
    fn new(part: Part) -> Piece {
        Piece {
            part: Arc::new(part),
            gone: Arc::default(),
            lost_documents: 0,
            lost_passages: 0,
        }
    }

    fn is_gone(&self, document: usize) -> bool {
        self.gone.get(document).copied().unwrap_or(false)
    }

    /// The passages that are there, each with its place in the part.
    fn passages(&self) -> impl Iterator<Item = (usize, &Held)> {
        let all = self.part.passages.iter().enumerate();
        all.filter(|(_, p)| !self.is_gone(p.document))
    }

    /// The documents that are there.
    fn documents(&self) -> impl Iterator<Item = &Named> {
        let all = self.part.documents.iter().enumerate();
        all.filter(|(at, _)| !self.is_gone(*at)).map(|(_, d)| d)
    }

    fn document(&self, id: &str) -> Option<usize> {
        place(&self.part.documents, id).filter(|&at| !self.is_gone(at))
    }

    /// How many documents are there.
    fn count(&self) -> usize {
        self.part.documents.len() - self.lost_documents
    }

    /// How many passages are there.
    fn left(&self) -> usize {
        self.part.passages.len() - self.lost_passages
    }

    /// Whether so much of it is gone that it is better made anew.
    fn is_worn(&self) -> bool {
        self.lost_passages * 4 > self.part.passages.len()
    }

    /// Without the documents with these ids.
    fn without(&self, ids: &[impl AsRef<str>]) -> Piece {
        let mut out = self.clone();
        let places: Vec<usize> = ids
            .iter()
            .filter_map(|id| self.document(id.as_ref()))
            .collect();
        if places.is_empty() {
            return out;
        }
        let mut gone = self.gone.to_vec();
        gone.resize(self.part.documents.len(), false);
        for at in places {
            let (Some(mark), Some(d)) = (gone.get_mut(at), self.part.documents.get(at)) else {
                continue;
            };
            // The same id may be told twice.
            if !std::mem::replace(mark, true) {
                out.lost_documents += 1;
                out.lost_passages += d.passages;
            }
        }
        out.gone = gone.into();
        out
    }

    /// The passages nearest `q` in meaning, best first.
    fn nearest(&self, q: &[f32], n: usize) -> Vec<Scored> {
        let groups = &self.part.groups;
        let Some(group) = groups.iter().find(|g| g.vectors.width() == q.len()) else {
            return Vec::new(); // all made by another model
        };
        let there = |found: Vec<Hit>| -> Vec<Scored> {
            let found = found.into_iter().filter_map(|h| {
                let at = *group.of.get(h.index)?;
                let p = self.part.passages.get(at)?;
                let score = f64::from(h.similarity);
                (!self.is_gone(p.document)).then_some(Scored { at, score })
            });
            found.take(n).collect()
        };
        if let Some(graph) = group.graph.get() {
            let found = there(graph.nearest(&group.vectors, q, n.max(GRAPH_SEARCH), GRAPH_SEARCH));
            // Too few when most of those near are gone.
            if found.len() == n {
                return found;
            }
        }
        let most = n.saturating_add(self.lost_passages);
        there(group.vectors.nearest(q, most))
    }

    /// The first passages that hold one of these words of the full-text
    /// search.
    fn holding(&self, words: &[String]) -> Vec<(usize, &Held)> {
        let mut holds = vec![false; self.part.passages.len()];
        for word in words {
            for &at in self.part.words.get(word.as_str()).into_iter().flatten() {
                if let Some(h) = holds.get_mut(at as usize) {
                    *h = true;
                }
            }
        }
        let holds = |at: usize| holds.get(at).copied().unwrap_or(false);
        let found = self.passages().filter(|(at, _)| holds(*at));
        found.take(MATCHED).collect()
    }

    /// Every passage's embedding made one long again.
    fn unit_vectors(&self) -> Vec<Vec<f32>> {
        let mut all = vec![Vec::new(); self.part.passages.len()];
        for g in &self.part.groups {
            for (i, &at) in g.of.iter().enumerate() {
                let (Some((v, norm)), Some(o)) = (g.vectors.get(i), all.get_mut(at)) else {
                    continue;
                };
                let by = if norm > 0.0 { norm } else { 1.0 };
                *o = v.iter().map(|&x| f32::from(x) / by).collect();
            }
        }
        let left = self.passages();
        left.filter_map(|(at, _)| all.get_mut(at).map(std::mem::take))
            .collect()
    }
}

/// How large parts of so many passages count as.
fn size(passages: usize) -> usize {
    passages.max(SMALL)
}

/// A collection's passages in memory, as they were at one time. Copies share
/// its parts.
#[derive(Clone, Debug, Default)]
pub struct Index {
    pieces: Vec<Piece>,
}

impl Index {
    pub fn is_empty(&self) -> bool {
        self.pieces.iter().all(|p| p.left() == 0)
    }

    /// About how many bytes a search goes through, and it takes in memory.
    pub fn work(&self) -> usize {
        self.pieces.iter().map(|p| p.part.bytes).sum()
    }

    /// Each piece, with the place of its first passage.
    fn placed(&self) -> impl Iterator<Item = (usize, &Piece)> {
        self.pieces.iter().scan(0, |next, piece| {
            let first = *next;
            *next += piece.part.passages.len();
            Some((first, piece))
        })
    }

    /// The passage at a place, with its document.
    pub fn get(&self, at: usize) -> Option<(&Held, &Named)> {
        let before = self.placed().take_while(|(first, _)| *first <= at);
        let (first, piece) = before.last()?;
        let p = piece.part.passages.get(at - first)?;
        Some((p, piece.part.documents.get(p.document)?))
    }

    /// The documents of all passages, in their order.
    pub fn documents(&self) -> impl Iterator<Item = &Named> {
        self.pieces.iter().flat_map(|piece| {
            let of = |(_, p): (usize, &Held)| piece.part.documents.get(p.document);
            piece.passages().filter_map(of)
        })
    }

    /// Whether a document is there.
    pub fn holds(&self, document: &str) -> bool {
        self.pieces.iter().any(|p| p.document(document).is_some())
    }

    /// The `n` best of what was found, best first, and of two as good the
    /// one whose id comes first.
    fn best(&self, found: Vec<Scored>, n: usize) -> Vec<Scored> {
        let id = |at| self.get(at).map(|(p, _)| &p.id);
        top(found, n, |a, b| id(a).cmp(&id(b)))
    }

    /// The passages nearest the question `q` in meaning, best first.
    pub fn nearest(&self, q: &[f32], n: usize) -> Vec<Scored> {
        let mut found = Vec::new();
        for (first, piece) in self.placed() {
            found.extend(piece.nearest(q, n).into_iter().map(|s| Scored {
                at: first + s.at,
                ..s
            }));
        }
        self.best(found, n)
    }

    /// The passages that hold a word of the question, best first.
    fn by_words(&self, question: &[String]) -> Vec<Scored> {
        let words: Vec<String> = question
            .iter()
            .filter_map(|w| lexemes::of_word(w))
            .collect();
        let mut found: Vec<(usize, &Held)> = Vec::new();
        for (first, piece) in self.placed() {
            let holding = piece.holding(&words).into_iter();
            found.extend(holding.map(|(at, p)| (first + at, p)));
        }
        found.sort_by(|a, b| a.1.id.cmp(&b.1.id));
        found.truncate(MATCHED);
        let texts: Vec<&str> = found.iter().map(|(_, p)| &*p.text).collect();
        let scores = words::rank(&texts, question);
        let all = found.iter().zip(scores);
        let all = all.map(|(&(at, _), score)| Scored { at, score }).collect();
        self.best(all, CANDIDATES)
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
        self.best(merged(&[by_meaning, by_words]), n)
    }

    /// Every passage's embedding made one long again, in the order of
    /// [`Index::documents`].
    pub fn unit_vectors(&self) -> Vec<Vec<f32>> {
        self.pieces.iter().flat_map(Piece::unit_vectors).collect()
    }

    /// How many documents are there.
    fn count(&self) -> usize {
        self.pieces.iter().map(Piece::count).sum()
    }

    /// When the reading of the last document ended.
    fn newest(&self) -> Option<DateTime<Utc>> {
        self.pieces.iter().filter_map(|p| p.part.newest).max()
    }

    /// With more documents.
    fn with(mut self, more: Part) -> Index {
        self.pieces.push(Piece::new(more));
        self
    }

    /// Without the documents with these ids.
    fn without(&self, ids: &[impl AsRef<str>]) -> Index {
        Index {
            pieces: self.pieces.iter().map(|p| p.without(ids)).collect(),
        }
    }

    /// Those of `some` that aren't there, or were read again since.
    fn lacking(&self, mut some: Vec<Named>) -> Vec<Named> {
        some.retain(|d| {
            let held = |p: &Piece| Some(p.part.documents.get(p.document(&d.id)?)?.ended);
            !self.pieces.iter().any(|p| held(p) == Some(d.ended))
        });
        some
    }

    /// Without what isn't among `all` the documents there are, and those of
    /// them that are lacking.
    fn compared(&self, all: Vec<Named>) -> (Index, Vec<Named>) {
        let gone: Vec<Arc<str>> = {
            let there: HashSet<_> = all.iter().map(Named::reading).collect();
            let mine = self.pieces.iter().flat_map(Piece::documents);
            let gone = mine.filter(|d| !there.contains(&d.reading()));
            gone.map(|d| d.id.clone()).collect()
        };
        (self.without(&gone), self.lacking(all))
    }

    /// Whether every part is more than twice as large as the next, so that
    /// there are a dozen at most, and none is empty or worn.
    fn is_tidy(&self) -> bool {
        let sizes = self.pieces.iter().map(|p| size(p.left()));
        let next = sizes.clone().skip(1);
        let few = sizes.zip(next).all(|(a, b)| a > 2 * b);
        few && self.pieces.iter().all(|p| p.count() > 0 && !p.is_worn())
    }

    /// The same with its parts in that order again. A passage is copied once
    /// each time the part it is in grows by half, so a few times in all, and
    /// a large part stays as it is until about as much was added.
    fn tidied(self) -> Index {
        let mut out: Vec<Piece> = Vec::new();
        for piece in self.pieces.into_iter().filter(|p| p.count() > 0) {
            let mut left = piece.left();
            let mut from = out.len();
            for before in out.iter().rev() {
                if size(before.left()) > 2 * size(left) {
                    break;
                }
                left += before.left();
                from -= 1;
            }
            let mut few = out.split_off(from);
            few.push(piece);
            if few.len() > 1 || few.iter().any(Piece::is_worn) {
                few = vec![Piece::new(Part::of(&few))];
            }
            out.append(&mut few);
        }
        Index { pieces: out }
    }

    /// The large parts whose graphs nobody builds yet, which whoever asks is
    /// then to do.
    fn without_graphs(&self) -> Vec<Weak<Part>> {
        let parts = self.pieces.iter().map(|p| &p.part);
        parts
            .filter(|p| p.wants_graph() && !p.building.swap(true, Ordering::Relaxed))
            .map(Arc::downgrade)
            .collect()
    }
}

/// The scores of what several rankings hold, by reciprocal rank fusion.
fn merged(rankings: &[Vec<Scored>]) -> Vec<Scored> {
    let mut scores: HashMap<usize, f64> = HashMap::new();
    for ranking in rankings {
        for (rank, hit) in ranking.iter().enumerate() {
            *scores.entry(hit.at).or_default() += 1.0 / (RRF_K + rank as f64 + 1.0);
        }
    }
    let all = scores.into_iter();
    all.map(|(at, score)| Scored { at, score }).collect()
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    /// A document whose reading ended so many seconds into 1970.
    pub(super) fn named(id: &str, ended: i64) -> Named {
        let ended = DateTime::from_timestamp(ended, 0);
        Named::new(id.to_owned(), format!("{id}.md"), ended)
    }

    pub(super) fn passage(id: &str, document: &str, text: &str, v: &[f32]) -> tables::Passage {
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
        let mut m = Part::new(vec![named("d", 0)]);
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
        Index::default().with(m)
    }

    fn ids(ix: &Index, found: &[Scored]) -> Vec<String> {
        let id = |s: &Scored| ix.get(s.at).map(|(p, _)| p.id.to_string());
        found.iter().filter_map(id).collect()
    }

    /// Embeddings that turn as `i` grows.
    fn turned(i: usize) -> [f32; 3] {
        let a = i as f32 / 2500.0 * 3.0;
        [a.cos(), a.sin(), 0.1]
    }

    /// A part of so many documents of a passage each.
    fn many(from: usize, to: usize) -> Part {
        let id = |i: usize| format!("{i:05}");
        let mut part = Part::new((from..to).map(|i| named(&id(i), 0)).collect());
        let rows = (from..to).map(|i| passage(&id(i), &id(i), "x", &turned(i)));
        part.add(rows.collect());
        part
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
        assert_eq!(ix.documents().count(), 4);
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
        let ix = Index::default().with(many(0, 2500));
        let compared = ids(&ix, &ix.nearest(&turned(1200), 5));
        assert_eq!(ix.without_graphs().len(), 1);
        assert_eq!(ix.without_graphs().len(), 0, "one builds it");
        let part = ix.pieces[0].part.clone();
        part.build_graphs();
        assert!(part.groups[0].graph.get().is_some());
        assert_eq!(ids(&ix, &ix.nearest(&turned(1200), 5)), compared);

        // Whatever is gone, those left are found: some of the nearest, or
        // so many that the graph doesn't come to one that is there.
        for gone in [1195..1203, 1000..1400] {
            let gone: Vec<String> = gone.map(|i| format!("{i:05}")).collect();
            let left = ix.without(&gone);
            let mut anew = Index::default().with(many(0, 2500)).without(&gone);
            let compared = ids(&anew, &anew.nearest(&turned(1200), 5));
            assert_eq!(compared.len(), 5);
            assert_eq!(ids(&left, &left.nearest(&turned(1200), 5)), compared);
            anew = Index {
                pieces: vec![Piece::new(Part::of(&left.pieces))],
            };
            assert_eq!(ids(&anew, &anew.nearest(&turned(1200), 5)), compared);
        }

        let alone = Arc::new(many(0, 2500));
        alone.build_graphs();
        assert!(alone.groups[0].graph.get().is_none(), "stopped when gone");
    }

    #[test]
    fn small_parts_are_put_together_and_large_ones_left() {
        let mut ix = Index::default().with(many(0, 1000));
        let first = ix.pieces[0].part.clone();
        for i in 1000..1400 {
            ix = ix.with(many(i, i + 1)).tidied();
            assert!(ix.is_tidy());
            assert!(ix.pieces.len() <= 4, "{}", ix.pieces.len());
        }
        assert!(Arc::ptr_eq(&ix.pieces[0].part, &first), "it was copied");
        // Once as much was added, it was put together with that.
        for i in 1400..2000 {
            ix = ix.with(many(i, i + 1)).tidied();
        }
        assert!(!Arc::ptr_eq(&ix.pieces[0].part, &first));
        assert_eq!(ix.count(), 2000);
        let inside: usize = ix.pieces.iter().map(|p| p.part.passages.len()).sum();
        assert_eq!(inside, 2000);

        // What is gone stays where it is until that is a quarter.
        let id = |i: usize| format!("{i:05}");
        let gone: Vec<String> = (0..10).map(id).collect();
        let less = ix.without(&gone);
        assert!(less.is_tidy());
        assert_eq!((less.count(), ix.count()), (1990, 2000));
        // The same ones again are no more.
        assert_eq!(less.without(&gone).count(), 1990);
        let gone: Vec<String> = (0..1000).map(id).collect();
        let less = ix.without(&gone);
        assert!(!less.is_tidy());
        let (work, less) = (less.work(), less.tidied());
        assert!(less.is_tidy());
        assert!(less.work() < work * 2 / 3, "{} of {work}", less.work());
        assert_eq!(less.count(), 1000);
        let gone: Vec<String> = (0..2000).map(id).collect();
        assert!(ix.without(&gone).is_empty());
        assert_eq!(ix.without(&gone).tidied().pieces.len(), 0);
    }

    #[test]
    fn what_is_new_and_what_is_gone_is_told_apart() {
        let ix = Index::default()
            .with(Part::new(vec![named("a", 1), named("b", 2)]))
            .with(Part::new(vec![named("c", 3)]));
        assert_eq!(ix.newest(), DateTime::from_timestamp(3, 0));
        // b was read again, c is gone and d is new.
        let all = vec![named("d", 1), named("b", 9), named("a", 1)];
        let (left, new) = ix.compared(all);
        assert!(left.holds("a") && !left.holds("b") && !left.holds("c"));
        let new: Vec<&str> = new.iter().map(|d| &*d.id).collect();
        assert_eq!(new, ["d", "b"]);
        assert_eq!((left.count(), ix.count()), (1, 3));
    }
}
