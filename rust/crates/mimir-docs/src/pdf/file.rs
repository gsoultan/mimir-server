// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! A PDF file: where its objects lie, and reading them. A file whose table
//! of places is broken is searched for its objects instead.
//!
//! All that is looked at counts as work, also what comes to nothing, so a
//! file made to have the same bytes read again and again ends as soon as any
//! other. What is kept of it takes some 200 MB at most.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use super::crypt::Key;
use super::filter::unpack;
use super::object::{find, find_last, is_space, whole, Dict, Lexer, Obj, Stream, Token};
use crate::work::Work;

/// The most bytes that are looked at or unpacked while a file is read, so
/// none can keep the server busy for long.
pub const MOST: usize = 1 << 30;

/// The most bytes one stream may unpack into, and what draws one page may
/// take.
pub const MOST_OF_ONE: usize = 64 << 20;

/// The highest number an object may have, and how many of them are found:
/// as many as a map of 36 MB holds.
const OBJECTS: u32 = 8 << 20;
const PLACES: usize = 1_800_000;

/// How many bytes the objects read so far may take, and those still packed.
const KEPT: usize = 64 << 20;
const PACKED: usize = 32 << 20;

/// The most bytes a kept object is written in, and how many times as many it
/// takes at most once read.
const KEPT_BYTES: usize = 1 << 16;
const SPREAD: usize = 56;

/// The most objects one stream may hold.
const PACKED_IN_ONE: usize = 1 << 20;

/// How many objects may be read for one another's sake, such as a stream's
/// length for a stream.
const DEPTH: usize = 32;

/// What finding an object or a stream counts as, beside its own bytes, so
/// that a great many small ones count too.
const FIND: usize = 32;

/// How far beyond the length a stream says it has its end may stand.
const NEAR: usize = 1024;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Place {
    /// At a byte of the file.
    At(u32),
    /// In a stream of objects, by the stream's number and its place there.
    In(u32, u32),
}

/// Why a file can't be read.
#[derive(Debug, PartialEq, Eq)]
pub enum Broken {
    Password,
    Unreadable,
}

/// The objects packed in one stream: their numbers and where each starts.
type Packed = Rc<(Vec<u8>, Vec<(u32, u32)>)>;

/// What was read and may be asked for again, by number. All of it is
/// forgotten when it takes too much: what is asked for after that is read
/// again, and counts again.
struct Kept<T> {
    all: HashMap<u32, T>,
    /// How many bytes it takes, and may take.
    size: usize,
    most: usize,
}

impl<T: Clone> Kept<T> {
    fn new(most: usize) -> Kept<T> {
        Kept {
            all: HashMap::new(),
            size: 0,
            most,
        }
    }

    fn get(&self, id: u32) -> Option<T> {
        self.all.get(&id).cloned()
    }

    /// Keeps v, which takes `size` bytes beside its place here.
    fn keep(&mut self, id: u32, v: T, size: usize) {
        let size = size.saturating_add(4 * size_of::<(u32, T)>());
        if self.size.saturating_add(size) > self.most {
            self.clear();
        }
        self.size = self.size.saturating_add(size);
        self.all.insert(id, v);
    }

    fn clear(&mut self) {
        self.all = HashMap::new();
        self.size = 0;
    }
}

pub struct File<'a> {
    b: &'a [u8],
    pub work: &'a Work<'a>,
    places: RefCell<HashMap<u32, Place>>,
    trailer: Dict,
    key: Option<Key>,
    /// The file was searched for its objects already.
    searched: Cell<bool>,
    kept: RefCell<Kept<Obj>>,
    /// None for a stream that can't be read.
    packed: RefCell<Kept<Option<Packed>>>,
    /// The objects being read just now, so none is read for its own sake.
    reading: RefCell<Vec<u32>>,
}

impl<'a> File<'a> {
    pub fn open(b: &'a [u8], work: &'a Work<'a>) -> Result<File<'a>, Broken> {
        // Some have a few bytes before the start, which places don't count.
        let start = find(b.get(..b.len().min(1024)).unwrap_or(b), b"%PDF-");
        let b = b.get(start.unwrap_or(0)..).unwrap_or_default();
        let mut f = File {
            b,
            work,
            places: RefCell::default(),
            trailer: Dict::default(),
            key: None,
            searched: Cell::new(false),
            kept: RefCell::new(Kept::new(KEPT)),
            packed: RefCell::new(Kept::new(PACKED)),
            reading: RefCell::default(),
        };
        f.read_tables();
        let good = |f: &File<'_>| f.follow(f.trailer.get("Root")).dict().is_some();
        if !good(&f) {
            f.search();
            f.trailer = f.found_trailer();
        }
        f.unlock()?;
        if !good(&f) {
            return Err(Broken::Unreadable);
        }
        Ok(f)
    }

    /// Finds the key of a file that opens without a password but is
    /// encrypted all the same.
    fn unlock(&mut self) -> Result<(), Broken> {
        let e = self.follow(self.trailer.get("Encrypt"));
        let Some(e) = e.dict() else { return Ok(()) };
        let mut all = HashMap::new();
        for (n, v) in e.iter() {
            all.entry(n.to_vec()).or_insert_with(|| self.follow(v));
        }
        let id = self.follow(self.trailer.get("ID"));
        let id = id.array().first().map(|v| self.follow(v));
        let id = id.as_ref().map_or(&b""[..], Obj::bytes);
        let key = Key::without_password(&all, id, |v| self.follow(v)).ok_or(Broken::Password)?;
        // What was read so far was read without the key.
        self.kept.borrow_mut().clear();
        self.packed.borrow_mut().clear();
        self.key = Some(key);
        Ok(())
    }

    /// The document's root.
    pub fn root(&self) -> Obj {
        self.follow(self.trailer.get("Root"))
    }

    /// The value v stands for: itself, or what it refers to.
    pub fn follow(&self, v: &Obj) -> Obj {
        let mut v = v.clone();
        for _ in 0..32 {
            let Obj::Ref(id, _) = v else { return v };
            v = self.object(id);
        }
        Obj::Null
    }

    /// The value of name in d, followed.
    pub fn get(&self, d: &Dict, name: &str) -> Obj {
        self.follow(d.get(name))
    }

    fn object(&self, id: u32) -> Obj {
        if let Some(v) = self.kept.borrow().get(id) {
            return v;
        }
        if self.work.left() == 0 {
            return Obj::Null;
        }
        {
            let mut reading = self.reading.borrow_mut();
            if reading.len() >= DEPTH || reading.contains(&id) {
                return Obj::Null;
            }
            reading.push(id);
        }
        let v = self.read(id).or_else(|| {
            // Its place is wrong: every object is searched for.
            if self.searched.get() || !self.places.borrow().contains_key(&id) {
                return None;
            }
            self.search();
            self.read(id)
        });
        self.reading.borrow_mut().pop();
        let (v, len) = v.unwrap_or((Obj::Null, 0));
        if len <= KEPT_BYTES {
            let mut kept = self.kept.borrow_mut();
            kept.keep(id, v.clone(), len * SPREAD);
        }
        v
    }

    /// Object id, and how many bytes it is written in.
    fn read(&self, id: u32) -> Option<(Obj, usize)> {
        let place = self.places.borrow().get(&id).copied()?;
        match place {
            Place::At(at) => self.read_at(at, id),
            Place::In(stream, i) => {
                let packed = self.packed(stream)?;
                let (bytes, starts) = &*packed;
                let by_place = starts.get(i as usize).filter(|(n, _)| *n == id);
                let (_, at) = by_place.or_else(|| {
                    self.work.spend(starts.len());
                    starts.iter().find(|(n, _)| *n == id)
                })?;
                let at = *at as usize;
                let mut l = Lexer::new(bytes, at);
                let v = l.value();
                let len = self.passed(&l, at)?;
                Some((v.ok()?, len))
            }
        }
    }

    /// Object id at a place in the file, and how many bytes it is written
    /// in.
    fn read_at(&self, at: u32, id: u32) -> Option<(Obj, usize)> {
        let at = at as usize;
        let mut l = Lexer::new(self.b, at);
        let read = l.object();
        let len = self.passed(&l, at)?;
        let (found, v) = read?;
        (found == id).then_some((v, len))
    }

    /// Counts what l passed since a place, and says how much it was; None
    /// when that was too much.
    fn passed(&self, l: &Lexer<'_>, from: usize) -> Option<usize> {
        let len = l.at.saturating_sub(from);
        self.work.spend(FIND + len).then_some(len)
    }

    /// The objects packed in stream id.
    fn packed(&self, id: u32) -> Option<Packed> {
        if let Some(p) = self.packed.borrow().get(id) {
            return p;
        }
        let p = self.unpacked(id);
        let size = p.as_ref().map_or(0, |p| p.0.len() + 8 * p.1.len());
        self.packed.borrow_mut().keep(id, p.clone(), size);
        p
    }

    fn unpacked(&self, id: u32) -> Option<Packed> {
        // Only a stream in the file itself, so none can lie in another.
        let Some(Place::At(at)) = self.places.borrow().get(&id).copied() else {
            return None;
        };
        let (Obj::Stream(s), _) = self.read_at(at, id)? else {
            return None;
        };
        let bytes = self.bytes(&s, Some(id))?;
        let n = self.get(&s.dict, "N").size()?.min(PACKED_IN_ONE);
        let first = u32::try_from(self.get(&s.dict, "First").size()?).ok()?;
        let mut l = Lexer::new(&bytes, 0);
        let mut starts = Vec::new();
        for _ in 0..n {
            let (Token::Num(id), Token::Num(at)) = (l.token(), l.token()) else {
                break;
            };
            let (Some(id), Some(at)) = (whole(id), whole(at)) else {
                break;
            };
            starts.push((id, first.saturating_add(at)));
        }
        Some(Rc::new((bytes, starts)))
    }

    /// What stream v holds, unpacked; nothing for a picture.
    pub fn stream(&self, v: &Obj) -> Option<Vec<u8>> {
        if !self.work.spend(FIND) {
            return None;
        }
        let id = match v {
            Obj::Ref(id, _) => Some(*id),
            _ => None,
        };
        match self.follow(v) {
            Obj::Stream(s) => self.bytes(&s, id),
            _ => None,
        }
    }

    fn bytes(&self, s: &Stream, id: Option<u32>) -> Option<Vec<u8>> {
        let raw = self.raw(s, id)?;
        if !self.work.spend(raw.len()) {
            return None;
        }
        let filters = self.filters(&s.dict);
        let table = *s.dict.get("Type").name() == *b"XRef";
        let mut out = match (&self.key, id) {
            (Some(key), Some(id)) if !table => key.open(id, raw)?,
            _ => raw.to_vec(),
        };
        for (name, parms) in filters {
            out = unpack(name.name(), &out, parms.dict().map(|d| &**d), MOST_OF_ONE)?;
            if !self.work.spend(out.len()) {
                return None;
            }
        }
        Some(out)
    }

    /// The bytes of a stream as they stand in the file.
    fn raw(&self, s: &Stream, id: Option<u32>) -> Option<&'a [u8]> {
        let rest = self.b.get(s.start..)?;
        // Looked for a few bytes on at most, for a length may be wrong and
        // the word that isn't there as long as the file.
        let ends = |n: usize| {
            let near = rest.get(n..rest.len().min(n.saturating_add(NEAR)));
            near.is_some_and(|b| Lexer::new(b, 0).token() == Token::Word(b"endstream"))
        };
        // The length may refer to this very stream in a broken file; then
        // its end is searched for, as when it is wrong.
        let said = match s.dict.get("Length") {
            Obj::Ref(n, _) if Some(*n) == id => None,
            n => self.follow(n).size(),
        };
        if let Some(n) = said.filter(|&n| ends(n)) {
            return rest.get(..n);
        }
        let raw = rest.get(..self.end_of(rest)?)?;
        let raw = raw.strip_suffix(b"\n").unwrap_or(raw);
        Some(raw.strip_suffix(b"\r").unwrap_or(raw))
    }

    /// Where a stream ends by the word after it, at the end of the file when
    /// there is none; None when looking for it was too much work.
    fn end_of(&self, rest: &[u8]) -> Option<usize> {
        for word in [&b"endstream"[..], b"endobj"] {
            let found = find(rest, word);
            if !self.work.spend(found.unwrap_or(rest.len())) {
                return None;
            }
            if found.is_some() {
                return found;
            }
        }
        Some(rest.len())
    }

    /// What a stream was packed with, each with its settings. Read before
    /// any is undone: they may lie in another packed stream, and what that
    /// was packed with in one more, all of them unpacked at once.
    fn filters(&self, d: &Dict) -> Vec<(Obj, Obj)> {
        let names = match self.get(d, "Filter") {
            Obj::Array(all) => all,
            name @ Obj::Name(_) => [name].into(),
            _ => return Vec::new(),
        };
        let parms = match self.get(d, "DecodeParms") {
            Obj::Null => self.get(d, "DP"),
            p => p,
        };
        let parms_of = |i: usize| match &parms {
            Obj::Array(all) => all.get(i).map_or(Obj::Null, |p| self.follow(p)),
            p if i == 0 => p.clone(),
            _ => Obj::Null,
        };
        let all = names.iter().enumerate().take(8);
        all.map(|(i, name)| (self.follow(name), parms_of(i)))
            .collect()
    }

    /// Reads the tables of places, the newest first.
    fn read_tables(&mut self) {
        let tail = self.b.len().saturating_sub(2048);
        let end = self.b.get(tail..).unwrap_or_default();
        let Some(i) = find_last(end, b"startxref") else {
            return;
        };
        let Token::Num(at) = Lexer::new(end, i + 9).token() else {
            return;
        };
        let mut next = whole(at).map(|n| n as usize);
        let mut been = Vec::new();
        while let Some(at) = next.take() {
            if been.contains(&at) || been.len() > 1024 {
                return;
            }
            been.push(at);
            let mut l = Lexer::new(self.b, at);
            let trailer = match l.token() {
                Token::Word(b"xref") => self.read_table(&mut l),
                Token::Num(_) => self.read_table_stream(at),
                _ => None,
            };
            if self.passed(&l, at).is_none() {
                return;
            }
            let Some(t) = trailer else { return };
            // A table for older readers names the stream with the rest.
            if let Some(more) = t.get("XRefStm").size() {
                if !been.contains(&more) {
                    been.push(more);
                    self.read_table_stream(more);
                }
            }
            next = t.get("Prev").size();
            if self.trailer.get("Root") == &Obj::Null {
                self.trailer = t;
            }
        }
    }

    fn place(&self, id: u32, p: Place) {
        let mut places = self.places.borrow_mut();
        if id < OBJECTS && places.len() < PLACES {
            places.entry(id).or_insert(p);
        }
    }

    fn read_table(&self, l: &mut Lexer<'_>) -> Option<Dict> {
        loop {
            match l.token() {
                Token::Num(first) => {
                    let first = whole(first)?;
                    let Token::Num(n) = l.token() else {
                        return None;
                    };
                    for i in 0..whole(n)? {
                        let (Token::Num(at), Token::Num(_), Token::Word(used)) =
                            (l.token(), l.token(), l.token())
                        else {
                            return None;
                        };
                        if used == b"n" && at > 0.0 {
                            self.place(first.checked_add(i)?, Place::At(whole(at)?));
                        }
                    }
                }
                Token::Word(b"trailer") => {
                    let v = l.value().ok()?;
                    return Some((**v.dict()?).clone());
                }
                _ => return None,
            }
        }
    }

    fn read_table_stream(&self, at: usize) -> Option<Dict> {
        let mut l = Lexer::new(self.b, at);
        let read = l.object();
        self.passed(&l, at)?;
        let (_, Obj::Stream(s)) = read? else {
            return None;
        };
        let widths: Vec<usize> = self
            .get(&s.dict, "W")
            .array()
            .iter()
            .filter_map(Obj::size)
            .collect();
        let &[a, b, c] = widths.as_slice() else {
            return None;
        };
        let line = a.checked_add(b)?.checked_add(c)?;
        if line == 0 || a > 8 || b > 8 || c > 8 {
            return None;
        }
        let bytes = self.bytes(&s, None)?;
        let index = self.get(&s.dict, "Index");
        let whole_file = [Obj::Num(0.0), Obj::Num(f64::from(OBJECTS))];
        let index = match index.array() {
            [] => &whole_file,
            all => all,
        };
        let mut lines = bytes.chunks_exact(line);
        for [first, n] in index.as_chunks::<2>().0 {
            let (first, n) = (first.size()?, n.size()?);
            for (i, l) in lines.by_ref().take(n).enumerate() {
                let Ok(id) = u32::try_from(first.saturating_add(i)) else {
                    break;
                };
                let field = |from: usize, len: usize| {
                    let b = l.get(from..from + len).unwrap_or_default();
                    b.iter().fold(0u64, |v, &c| v << 8 | u64::from(c))
                };
                let to = |v: u64| u32::try_from(v).unwrap_or(u32::MAX);
                let kind = if a == 0 { 1 } else { field(0, a) };
                match kind {
                    1 => self.place(id, Place::At(to(field(a, b)))),
                    2 => {
                        if let Ok(stream) = u32::try_from(field(a, b)) {
                            self.place(id, Place::In(stream, to(field(a + b, c))));
                        }
                    }
                    _ => {}
                }
            }
        }
        Some((*s.dict).clone())
    }

    /// Finds every object by looking for `12 0 obj`; a later one stands in
    /// for an earlier one of the same number.
    fn search(&self) {
        self.searched.set(true);
        self.kept.borrow_mut().clear();
        self.packed.borrow_mut().clear();
        let mut found: HashMap<u32, Place> = HashMap::new();
        let mut packed = Vec::new();
        // Half of the work is left for reading them.
        let half = self.work.left() / 2;
        let mut at = 0;
        while let Some(i) = self.b.get(at..).and_then(|rest| find(rest, b"obj")) {
            let word = at + i;
            at = word + 3;
            let Some(start) = self.numbers_before(word) else {
                continue;
            };
            let mut l = Lexer::new(self.b, start);
            let read = l.object();
            self.passed(&l, start);
            if self.work.left() <= half {
                break;
            }
            let Some((id, v)) = read else { continue };
            let room = found.len() < PLACES || found.contains_key(&id);
            if let (true, Ok(start)) = (id < OBJECTS && room, u32::try_from(start)) {
                found.insert(id, Place::At(start));
            }
            if let Obj::Stream(s) = v {
                if s.dict.get("Type").name() == b"ObjStm" {
                    packed.push(id);
                }
                at = at.max(s.start);
            }
        }
        *self.places.borrow_mut() = found;
        // A packed object is used where none stands in the file itself. A
        // stream may have been found any number of times, and is gone through
        // once.
        let mut been = HashSet::new();
        for stream in packed.into_iter().filter(|id| been.insert(*id)) {
            let Some(p) = self.packed(stream) else {
                continue;
            };
            if !self.work.spend(p.1.len()) {
                break;
            }
            for ((id, _), i) in p.1.iter().zip(0..) {
                self.place(*id, Place::In(stream, i));
            }
        }
    }

    /// Where the two numbers before the word at a place start.
    fn numbers_before(&self, word: usize) -> Option<usize> {
        let mut at = word;
        let back = |at: &mut usize, is: fn(u8) -> bool| {
            let from = *at;
            while at
                .checked_sub(1)
                .and_then(|i| self.b.get(i))
                .is_some_and(|&c| is(c))
            {
                *at -= 1;
                if from - *at > 20 {
                    return 0;
                }
            }
            from - *at
        };
        let digit = |c: u8| c.is_ascii_digit();
        back(&mut at, is_space);
        (back(&mut at, digit) > 0 && back(&mut at, is_space) > 0 && back(&mut at, digit) > 0)
            .then_some(at)
    }

    /// A trailer for a file searched for its objects: one written in it, or
    /// else its root.
    fn found_trailer(&self) -> Dict {
        let mut end = self.b.len();
        while let Some(i) = self.b.get(..end).and_then(|b| find_last(b, b"trailer")) {
            let mut l = Lexer::new(self.b, i + 7);
            let v = l.value();
            if self.passed(&l, i).is_none() {
                break;
            }
            if let Ok(Obj::Dict(d)) = v {
                if self.follow(d.get("Root")).dict().is_some() {
                    return (*d).clone();
                }
            }
            end = i;
        }
        let mut ids: Vec<u32> = self.places.borrow().keys().copied().collect();
        ids.sort_unstable_by(|a, b| b.cmp(a));
        let mut root = None;
        for id in ids {
            let v = self.object(id);
            let Some(d) = v.dict() else { continue };
            match d.get("Type").name() {
                // A table's stream is a trailer too.
                b"XRef" if self.follow(d.get("Root")).dict().is_some() => return (**d).clone(),
                b"Catalog" if root.is_none() => root = Some(id),
                _ => {}
            }
        }
        root.map(|id| Dict::of("Root", Obj::Ref(id, 0)))
            .unwrap_or_default()
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::super::pages_within;
    use super::*;

    /// How much work it is to read b.
    fn cost(b: &str) -> usize {
        let work = Work::new(MOST, &|| false);
        let _ = pages_within(b.as_bytes(), 1000, &work);
        MOST - work.left()
    }

    /// Writes the i-th piece of a file.
    type Piece = fn(usize) -> String;

    #[test]
    fn what_is_looked_at_again_counts_again() {
        let pieces: [(&str, Piece); 3] = [
            ("what follows a dictionary", |_| "1 0 obj<<>>(".to_owned()),
            ("a trailer", |_| "trailer(".to_owned()),
            ("the end of a stream", |i| {
                format!("{i} 0 obj<</Type/ObjStm>>stream\nendobj\n")
            }),
        ];
        for (what, piece) in pieces {
            let file: String = (0..300).map(piece).collect();
            // For each piece it is looked up to the end of the file, so all
            // of them together look at it as often as half of them are.
            let (cost, least) = (cost(&file), 300 / 2 * file.len());
            assert!(cost >= least, "{what}: {cost}, not {least}");
        }
        // A table counts as much as it is long, also when it leads nowhere.
        let lines = "0000000009 00000 n \n".repeat(1000);
        let file = format!("xref\n0 1000\n{lines}startxref\n0\n");
        assert!(cost(&file) >= lines.len());
    }

    #[test]
    fn what_comes_to_nothing_counts_too() {
        // Three hundred packed objects at one place, a gap before a word.
        let starts: String = (100..400).map(|id| format!("{id} 0 ")).collect();
        let gap = " ".repeat(10_000);
        let file = format!(
            "1 0 obj<</Type/Catalog>>endobj
            2 0 obj<</Type/ObjStm/N 300/First {}>>stream\n{starts}{gap}x\nendstream endobj
            3 0 obj<<>>stream\nendstream endobj",
            starts.len()
        );
        let work = Work::new(MOST, &|| false);
        let f = File::open(file.as_bytes(), &work).unwrap();
        // It was looked for a trailer in each of them.
        assert_eq!(f.follow(&Obj::Ref(100, 0)), Obj::Null);
        assert!(MOST - work.left() >= 300 * gap.len());
        let cost_of = |each: &dyn Fn(u32)| {
            let had = work.left();
            (400..700).for_each(each);
            had - work.left()
        };
        // Others are looked for among them all.
        let looked_for = cost_of(&|id| {
            f.place(id, Place::In(2, 0));
            assert_eq!(f.follow(&Obj::Ref(id, 0)), Obj::Null);
        });
        assert!(looked_for >= 300 * 300);
        // An empty stream costs something each time it is asked for.
        let asked_for = cost_of(&|_| {
            assert_eq!(f.stream(&Obj::Ref(3, 0)).as_deref(), Some(&b""[..]));
        });
        assert!(asked_for >= 300 * FIND);
    }

    #[test]
    fn a_stream_of_objects_is_gone_through_once() {
        // Three hundred objects in one, which stands in for as many others.
        let starts: String = (100..400).map(|id| format!("{id} 0 ")).collect();
        let file = |others: usize, n: usize| {
            let others = "2 0 obj<</Type/ObjStm>>stream\n".repeat(others);
            format!(
                "1 0 obj<</Type/Catalog>>endobj\n{others}2 0 obj<</Type/ObjStm/N {n:3}/First {}>>stream\n{starts}\nendstream endobj\ntrailer<</Root 1 0 R>>",
                starts.len()
            )
        };
        // Each object in it counts.
        let one = cost(&file(0, 300));
        assert_eq!(one - cost(&file(0, 1)), 299);
        // The others only count as found.
        let all = cost(&file(300, 300));
        assert!(all - one < 300 * 300, "{all}, not {one}");
    }

    #[test]
    fn a_length_that_is_wrong_is_found_out_nearby() {
        let stream = |length: usize, after: &str| {
            let file = format!(
                "1 0 obj<</Type/Catalog>>endobj 2 0 obj<</Length {length}>>stream\nabc{after}"
            );
            let work = Work::new(MOST, &|| false);
            let f = File::open(file.as_bytes(), &work).unwrap();
            f.stream(&Obj::Ref(2, 0)).unwrap()
        };
        assert_eq!(stream(3, "\n%so\n endstream endobj"), b"abc");
        assert_eq!(stream(2, "\r\nendstream endobj"), b"abc");
        assert_eq!(stream(usize::MAX, "\nendobj"), b"abc");
        assert_eq!(stream(9, ""), b"abc");
        let far = " ".repeat(NEAR);
        let want = format!("abc{far}");
        assert_eq!(stream(3, &format!("{far}\nendstream")), want.as_bytes());
    }

    #[test]
    fn a_stream_that_can_not_be_read_is_tried_once() {
        // It doesn't say how many objects it packs.
        let bytes = "x".repeat(10_000);
        let file = format!(
            "1 0 obj<</Type/Catalog>>endobj
            2 0 obj<</Type/ObjStm>>stream\n{bytes}\nendstream endobj"
        );
        let work = Work::new(MOST, &|| false);
        let f = File::open(file.as_bytes(), &work).unwrap();
        for id in 10..310 {
            f.place(id, Place::In(2, 0));
            assert_eq!(f.follow(&Obj::Ref(id, 0)), Obj::Null);
        }
        assert!(MOST - work.left() < 5 * file.len());
    }

    #[test]
    fn what_is_kept_is_forgotten_when_it_is_too_much() {
        let mut kept = Kept::new(10_000);
        for id in 0..100 {
            kept.keep(id, id, 1000);
            assert_eq!(kept.get(id), Some(id));
            assert!(kept.size <= 10_000 && kept.all.len() < 10);
        }
        assert_eq!(kept.get(0), None);
    }

    #[test]
    fn a_file_has_so_many_objects_at_most() {
        // A table that says each lies at its ninth byte, a byte for each.
        let n = PLACES + 1000;
        let mut file = format!(
            "%PDF-1.5\n1 0 obj<</Type/XRef/W[0 1 0]/Size {n}/Root 1 0 R/Length {n}>>stream\n"
        )
        .into_bytes();
        file.resize(file.len() + n, 9);
        file.extend(b"\nendstream endobj\nstartxref\n9\n");
        let work = Work::new(MOST, &|| false);
        let f = File::open(&file, &work).unwrap();
        assert!(!f.searched.get());
        assert_eq!(f.places.borrow().len(), PLACES);
    }
}
