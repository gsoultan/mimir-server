// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! A PDF file: where its objects lie, and reading them. A file whose table
//! of places is broken is searched for its objects instead.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use super::crypt::Key;
use super::filter::unpack;
use super::object::{find, find_last, is_space, whole, Dict, Lexer, Obj, Stream, Token};

/// The most bytes that are looked at or unpacked while a file is read, so
/// none can keep the server busy for long.
const MOST: usize = 1 << 30;

/// The most bytes one stream may unpack into.
const MOST_OF_ONE: usize = 64 << 20;

/// The most objects a file may have.
const OBJECTS: u32 = 8 << 20;

/// How many objects are kept once read, and the most bytes one of them is
/// written in.
const KEPT: usize = 1 << 16;
const KEPT_BYTES: usize = 1 << 16;

/// How many objects may be read for one another's sake, such as a stream's
/// length for a stream.
const DEPTH: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Place {
    /// At a byte of the file.
    At(usize),
    /// In a stream of objects, by the stream's number and its place there.
    In(u32, usize),
}

/// Why a file can't be read.
#[derive(Debug, PartialEq, Eq)]
pub enum Broken {
    Password,
    Unreadable,
}

/// The objects packed in one stream: their numbers and where each starts.
type Packed = Rc<(Vec<u8>, Vec<(u32, usize)>)>;

pub struct File<'a> {
    b: &'a [u8],
    places: RefCell<HashMap<u32, Place>>,
    trailer: Dict,
    key: Option<Key>,
    /// The file was searched for its objects already.
    searched: Cell<bool>,
    kept: RefCell<HashMap<u32, Obj>>,
    packed: RefCell<HashMap<u32, Packed>>,
    /// The objects being read just now, so none is read for its own sake.
    reading: RefCell<Vec<u32>>,
    /// How many bytes may still be looked at or unpacked.
    left: Cell<usize>,
}

impl<'a> File<'a> {
    pub fn open(b: &'a [u8]) -> Result<File<'a>, Broken> {
        // Some have a few bytes before the start, which places don't count.
        let start = find(b.get(..b.len().min(1024)).unwrap_or(b), b"%PDF-");
        let b = b.get(start.unwrap_or(0)..).unwrap_or_default();
        let mut f = File {
            b,
            places: RefCell::default(),
            trailer: Dict::default(),
            key: None,
            searched: Cell::new(false),
            kept: RefCell::default(),
            packed: RefCell::default(),
            reading: RefCell::default(),
            left: Cell::new(MOST),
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
        let all: HashMap<Vec<u8>, Obj> = e
            .iter()
            .map(|(n, v)| (n.to_vec(), self.follow(v)))
            .collect();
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

    /// Counts n bytes of work; false when there was too much of it.
    fn spend(&self, n: usize) -> bool {
        self.left.set(self.left.get().saturating_sub(n));
        self.left.get() > 0
    }

    fn object(&self, id: u32) -> Obj {
        if let Some(v) = self.kept.borrow().get(&id) {
            return v.clone();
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
        let mut kept = self.kept.borrow_mut();
        if kept.len() < KEPT && len <= KEPT_BYTES {
            kept.insert(id, v.clone());
        }
        v
    }

    /// Object id, and how many bytes it is written in.
    fn read(&self, id: u32) -> Option<(Obj, usize)> {
        let place = self.places.borrow().get(&id).copied()?;
        match place {
            Place::At(at) => self.read_at(at, id).map(|(v, end)| (v, end - at)),
            Place::In(stream, i) => {
                let packed = self.packed(stream)?;
                let (bytes, starts) = &*packed;
                let by_place = starts.get(i).filter(|(n, _)| *n == id);
                let (_, at) = by_place.or_else(|| starts.iter().find(|(n, _)| *n == id))?;
                let mut l = Lexer::new(bytes, *at);
                let v = l.value().ok()?;
                let len = l.at.saturating_sub(*at);
                self.spend(len).then_some((v, len))
            }
        }
    }

    /// Object id at a place in the file, and where it ends.
    fn read_at(&self, at: usize, id: u32) -> Option<(Obj, usize)> {
        let mut l = Lexer::new(self.b, at);
        let read = l.object();
        let good = self.spend(l.at.saturating_sub(at));
        let (found, v) = read?;
        (good && found == id).then_some((v, l.at.max(at)))
    }

    /// The objects packed in stream id.
    fn packed(&self, id: u32) -> Option<Packed> {
        if let Some(p) = self.packed.borrow().get(&id) {
            return Some(p.clone());
        }
        // Only a stream in the file itself, so none can lie in another.
        let Some(Place::At(at)) = self.places.borrow().get(&id).copied() else {
            return None;
        };
        let (Obj::Stream(s), _) = self.read_at(at, id)? else {
            return None;
        };
        let bytes = self.bytes(&s, Some(id))?;
        let n = self.get(&s.dict, "N").size()?;
        let first = self.get(&s.dict, "First").size()?;
        let mut l = Lexer::new(&bytes, 0);
        let mut starts = Vec::new();
        for _ in 0..n {
            let (Token::Num(id), Token::Num(at)) = (l.token(), l.token()) else {
                break;
            };
            let (Some(id), Some(at)) = (whole(id), whole(at)) else {
                break;
            };
            starts.push((id, first.saturating_add(at as usize)));
        }
        let p = Rc::new((bytes, starts));
        self.packed.borrow_mut().insert(id, p.clone());
        Some(p)
    }

    /// What stream v holds, unpacked; nothing for a picture.
    pub fn stream(&self, v: &Obj) -> Option<Vec<u8>> {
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
        let rest = self.b.get(s.start..)?;
        let ends = |n: usize| {
            let mut l = Lexer::new(rest, n);
            n <= rest.len() && l.token() == Token::Word(b"endstream")
        };
        // The length may refer to this very stream in a broken file; then
        // its end is searched for, as when it is wrong.
        let said = match s.dict.get("Length") {
            Obj::Ref(n, _) if Some(*n) == id => None,
            n => self.follow(n).size(),
        };
        let raw = match said.filter(|&n| ends(n)) {
            Some(n) => rest.get(..n)?,
            None => {
                let end = find(rest, b"endstream").or_else(|| find(rest, b"endobj"));
                let raw = rest.get(..end.unwrap_or(rest.len()))?;
                let raw = raw.strip_suffix(b"\n").unwrap_or(raw);
                raw.strip_suffix(b"\r").unwrap_or(raw)
            }
        };
        if !self.spend(raw.len()) {
            return None;
        }
        let filters = self.get(&s.dict, "Filter");
        let parms = match self.get(&s.dict, "DecodeParms") {
            Obj::Null => self.get(&s.dict, "DP"),
            p => p,
        };
        let one = [filters.clone()];
        let filters: &[Obj] = match &filters {
            Obj::Array(all) => all,
            Obj::Name(_) => &one,
            _ => &[],
        };
        let table = *s.dict.get("Type").name() == *b"XRef";
        let mut out = match (&self.key, id) {
            (Some(key), Some(id)) if !table => key.open(id, raw)?,
            _ => raw.to_vec(),
        };
        for (i, name) in filters.iter().enumerate().take(8) {
            let name = self.follow(name);
            let p = match &parms {
                Obj::Array(all) => all.get(i).map_or(Obj::Null, |p| self.follow(p)),
                p if i == 0 => p.clone(),
                _ => Obj::Null,
            };
            out = unpack(name.name(), &out, p.dict().map(|d| &**d), MOST_OF_ONE)?;
            if !self.spend(out.len()) {
                return None;
            }
        }
        Some(out)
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
        if id < OBJECTS {
            self.places.borrow_mut().entry(id).or_insert(p);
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
                            let at = whole(at)? as usize;
                            self.place(first.checked_add(i)?, Place::At(at));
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
        let (_, v) = Lexer::new(self.b, at).object()?;
        let Obj::Stream(s) = v else { return None };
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
                let to = |v: u64| usize::try_from(v).unwrap_or(usize::MAX);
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
        let mut at = 0;
        while let Some(i) = self.b.get(at..).and_then(|rest| find(rest, b"obj")) {
            let word = at + i;
            at = word + 3;
            let Some(start) = self.numbers_before(word) else {
                continue;
            };
            let mut l = Lexer::new(self.b, start);
            let read = l.object();
            // Half of the work is left for reading them.
            self.spend(l.at.saturating_sub(start));
            if self.left.get() < MOST / 2 {
                break;
            }
            let Some((id, v)) = read else { continue };
            if id < OBJECTS {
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
        // A packed object is used where none stands in the file itself.
        for stream in packed {
            let Some(p) = self.packed(stream) else {
                continue;
            };
            for (i, (id, _)) in p.1.iter().enumerate() {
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
            if let Ok(Obj::Dict(d)) = Lexer::new(self.b, i + 7).value() {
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
