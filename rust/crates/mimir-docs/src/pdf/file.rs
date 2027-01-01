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
//! other. All that is large counts in what the file holds as well ([`Held`]),
//! for an object may name thousands of others that are each as large as one
//! may be. Little of an object is needed while those it names are read, and
//! what isn't is dropped before.

use std::cell::{Cell, RefCell};
use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};
use std::ops::Deref;
use std::rc::Rc;

use super::crypt::Key;
use super::filter::unpack;
use super::object::{find, find_last, is_space, whole};
use super::object::{Dict, Lexer, List, Obj, Stream, Token};
use crate::held::{Bytes, Held, Share, Spare};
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

/// How many bytes the objects read so far may take, and those still packed,
/// when nothing else needs the room.
const KEPT: usize = 64 << 20;
const PACKED: usize = 32 << 20;

/// The most bytes a kept object is written in, and how many times as many it
/// takes at most once read.
const KEPT_BYTES: usize = 1 << 16;
const SPREAD: usize = 56;

/// The most objects one stream may hold.
const PACKED_IN_ONE: usize = 1 << 20;

/// How many ways of packing one after the other are undone for a stream, and
/// the settings of one that are looked at. Each of them is a number.
const FILTERS: usize = 8;
const SETTINGS: [&str; 5] = [
    "Predictor",
    "Colors",
    "BitsPerComponent",
    "Columns",
    "EarlyChange",
];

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

/// The objects packed in one stream: its bytes, and the number of each and
/// where it starts in them.
struct Objects {
    bytes: Bytes,
    starts: Vec<(u32, u32)>,
}

type Packed = Rc<Objects>;

/// Where the objects lie, by number.
#[derive(Default)]
struct Places {
    all: HashMap<u32, Place>,
    share: Share,
}

impl Places {
    fn of(held: &Rc<Held>) -> Places {
        Places {
            all: HashMap::new(),
            share: Share::of(held),
        }
    }

    /// Notes where object id lies, unless there are as many as may be. What
    /// was known of it stays, unless this is to stand in for it.
    fn put(&mut self, id: u32, p: Place, instead: bool) {
        if id >= OBJECTS {
            return;
        }
        let (had, full) = (self.all.capacity(), self.all.len() >= PLACES);
        match self.all.entry(id) {
            Entry::Occupied(mut known) if instead => {
                known.insert(p);
            }
            Entry::Vacant(free) if !full => {
                free.insert(p);
            }
            _ => {}
        }
        let room = self.all.capacity();
        if room != had {
            // Up to seven of eight places are used, and each has one byte.
            let one = size_of::<(u32, Place)>() + 1;
            self.share.resize(room / 7 * 8 * one);
        }
    }
}

impl Deref for Places {
    type Target = HashMap<u32, Place>;

    fn deref(&self) -> &HashMap<u32, Place> {
        &self.all
    }
}

/// What was read and may be asked for again, by number. All of it is
/// forgotten when it takes too much, or when the room is needed: what is
/// asked for after that is read again, and counts again.
struct Kept<T> {
    all: HashMap<u32, T>,
    /// How many bytes it takes, and may take.
    size: usize,
    most: usize,
    /// What the places of the values take; each counts by itself.
    share: Share,
}

impl<T: Clone> Kept<T> {
    fn new(most: usize) -> Kept<T> {
        Kept {
            all: HashMap::new(),
            size: 0,
            most,
            share: Share::default(),
        }
    }

    /// The same for what is read of a file, giving way to what is needed of
    /// it.
    fn of(held: &Rc<Held>, most: usize) -> Rc<RefCell<Kept<T>>>
    where
        T: 'static,
    {
        let mut kept = Kept::new(most);
        kept.share = Share::of(held);
        let kept = Rc::new(RefCell::new(kept));
        held.gives_way(&kept);
        kept
    }

    fn get(&self, id: u32) -> Option<T> {
        self.all.get(&id).cloned()
    }

    /// What a value's place here takes at most.
    const PLACE: usize = 4 * size_of::<(u32, T)>();

    /// Keeps v, which takes `size` bytes beside its place here.
    fn keep(&mut self, id: u32, v: T, size: usize) {
        let size = size.saturating_add(Self::PLACE);
        if self.size.saturating_add(size) > self.most {
            self.clear();
        }
        self.size = self.size.saturating_add(size);
        self.share.grow(Self::PLACE);
        self.all.insert(id, v);
    }

    fn clear(&mut self) {
        self.all = HashMap::new();
        self.size = 0;
        self.share.clear();
    }
}

impl<T: Clone> Spare for RefCell<Kept<T>> {
    fn let_go(&self) {
        // Not while one more is being kept.
        if let Ok(mut kept) = self.try_borrow_mut() {
            kept.clear();
        }
    }
}

pub struct File<'a> {
    b: &'a [u8],
    pub work: &'a Work<'a>,
    places: RefCell<Places>,
    trailer: Rc<Dict>,
    key: Option<Key>,
    /// It isn't known yet whether the file is encrypted, and how, so what is
    /// packed may not be read as it should.
    locked: Cell<bool>,
    /// The file was searched for its objects already.
    searched: Cell<bool>,
    /// The streams of objects found then, and the last table's stream that
    /// says how the file is encrypted.
    streams: RefCell<Vec<u32>>,
    sealed: RefCell<Option<Rc<Dict>>>,
    kept: Rc<RefCell<Kept<Obj>>>,
    /// None for a stream that can't be read.
    packed: Rc<RefCell<Kept<Option<Packed>>>>,
    /// The objects being read just now, so none is read for its own sake.
    reading: RefCell<Vec<u32>>,
}

impl<'a> File<'a> {
    pub fn open(b: &'a [u8], work: &'a Work<'a>) -> Result<File<'a>, Broken> {
        // Some have a few bytes before the start, which places don't count.
        let start = find(b.get(..b.len().min(1024)).unwrap_or(b), b"%PDF-");
        let b = b.get(start.unwrap_or(0)..).unwrap_or_default();
        let held = work.held();
        let mut f = File {
            b,
            work,
            places: RefCell::new(Places::of(held)),
            trailer: Rc::default(),
            key: None,
            locked: Cell::new(false),
            searched: Cell::new(false),
            streams: RefCell::default(),
            sealed: RefCell::default(),
            kept: Kept::of(held, KEPT),
            packed: Kept::of(held, PACKED),
            reading: RefCell::default(),
        };
        f.read_tables();
        // The key comes before all else, for the root itself may be packed in
        // a stream that is encrypted.
        f.unlock()?;
        let sealed = *f.trailer.get("Encrypt") != Obj::Null && f.key.is_none();
        if sealed || f.root().dict().is_none() {
            f.look_through()?;
        }
        if f.root().dict().is_none() || held.is_full() {
            return Err(Broken::Unreadable);
        }
        Ok(f)
    }

    /// Finds the key of a file that opens without a password but is
    /// encrypted all the same.
    fn unlock(&mut self) -> Result<(), Broken> {
        self.locked.set(true);
        let key = self.find_key();
        self.locked.set(false);
        if let Some(key) = key? {
            // What was read so far was read without it.
            self.forget();
            self.key = Some(key);
        }
        if self.searched.get() {
            self.find_packed();
        }
        Ok(())
    }

    /// The key, or None where nothing says that the file is encrypted.
    fn find_key(&self) -> Result<Option<Key>, Broken> {
        let e = self.get(&self.trailer, "Encrypt");
        let Some(e) = e.dict() else { return Ok(None) };
        let id = self.get(&self.trailer, "ID").array().first().cloned();
        let id = id.map_or(Obj::Null, |v| self.follow(&v));
        let key = Key::without_password(|name| self.get(e, name), id.bytes(), |v| self.follow(v));
        key.map(Some).ok_or(Broken::Password)
    }

    /// Finds the objects, the key and the root of a file whose table is
    /// broken.
    fn look_through(&mut self) -> Result<(), Broken> {
        // What is packed can be gone through once there is a key, if there
        // is to be one.
        self.locked.set(true);
        if !self.searched.get() {
            self.search();
        }
        let says_how = |d: &Dict| *d.get("Encrypt") != Obj::Null;
        let sealed = self.trailers(says_how).or_else(|| self.sealed.take());
        self.trailer = sealed.unwrap_or_default();
        self.unlock()?;
        self.trailer = self.found_trailer();
        Ok(())
    }

    /// Forgets what was read so far.
    fn forget(&self) {
        self.kept.borrow_mut().clear();
        self.packed.borrow_mut().clear();
    }

    /// Reads b, of this file, from a place on.
    fn lexer<'b>(&'b self, b: &'b [u8], at: usize) -> Lexer<'b> {
        Lexer::of(b, at, self.work.held())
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

    /// What the resources of a page have by a name among those of a kind,
    /// such as its fonts. It isn't followed yet, so that the others of its
    /// kind are dropped before it is.
    pub fn resource(&self, resources: &Obj, kind: &str, name: &[u8]) -> Option<Obj> {
        let all = self.get(resources.dict()?, kind);
        all.dict()?.named(name).cloned()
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
            // Its place is wrong: every object is searched for. One that is
            // packed may only be read once there is a key.
            let wrong = match self.places.borrow().get(&id) {
                None => false,
                Some(Place::At(_)) => true,
                Some(Place::In(..)) => !self.locked.get(),
            };
            if self.searched.get() || !wrong {
                return None;
            }
            self.search();
            self.read(id)
        });
        self.reading.borrow_mut().pop();
        let (v, len) = v.unwrap_or((Obj::Null, 0));
        if len <= KEPT_BYTES {
            self.keep(&self.kept, id, &v, len * SPREAD);
        }
        v
    }

    /// Keeps v among others, in case it is asked for again.
    fn keep<T: Clone>(&self, among: &RefCell<Kept<T>>, id: u32, v: &T, size: usize) {
        // They can give way for its place now, and not while it is added.
        self.work.held().room(Kept::<T>::PLACE);
        among.borrow_mut().keep(id, v.clone(), size);
    }

    /// Object id, and how many bytes it is written in.
    fn read(&self, id: u32) -> Option<(Obj, usize)> {
        let place = self.places.borrow().get(&id).copied()?;
        match place {
            Place::At(at) => self.read_at(at, id),
            Place::In(stream, i) => {
                let packed = self.packed(stream)?;
                let Objects { bytes, starts } = &*packed;
                let by_place = starts.get(i as usize).filter(|(n, _)| *n == id);
                let (_, at) = by_place.or_else(|| {
                    self.work.spend(starts.len());
                    starts.iter().find(|(n, _)| *n == id)
                })?;
                let at = *at as usize;
                let mut l = self.lexer(bytes, at);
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
        let mut l = self.lexer(self.b, at);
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
        let size = |p: &Packed| p.bytes.len() + size_of_val(&*p.starts);
        let size = p.as_ref().map_or(0, size);
        self.keep(&self.packed, id, &p, size);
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
        // Asked for before it is unpacked: they may lie in another packed
        // stream, what says how many that has in one more, and all of them
        // would be there at once.
        let n = self.get(&s.dict, "N").size()?.min(PACKED_IN_ONE);
        let first = u32::try_from(self.get(&s.dict, "First").size()?).ok()?;
        let mut bytes = self.bytes(&s, Some(id), MOST_OF_ONE)?;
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
        starts.shrink_to_fit();
        let counted = bytes.grow(size_of_val(&*starts));
        counted.then(|| Rc::new(Objects { bytes, starts }))
    }

    /// What stream v holds, unpacked; nothing for a picture.
    pub fn stream(&self, v: &Obj) -> Option<Bytes> {
        self.stream_within(v, MOST_OF_ONE)
    }

    /// The same, but no more than its first `most` bytes.
    pub fn stream_within(&self, v: &Obj, most: usize) -> Option<Bytes> {
        if !self.work.spend(FIND) {
            return None;
        }
        let id = match v {
            Obj::Ref(id, _) => Some(*id),
            _ => None,
        };
        match self.follow(v) {
            Obj::Stream(s) => self.bytes(&s, id, most),
            _ => None,
        }
    }

    fn bytes(&self, s: &Stream, id: Option<u32>, most: usize) -> Option<Bytes> {
        let raw = self.raw(s, id)?;
        if !self.work.spend(raw.len()) {
            return None;
        }
        let filters = self.filters(&s.dict);
        let table = *s.dict.get("Type").name() == *b"XRef";
        let held = self.work.held();
        let mut out = match (&self.key, id) {
            (Some(key), Some(id)) if !table => {
                Some(Bytes::sized(held, raw.len(), || key.open(id, raw))?)
            }
            _ => None,
        };
        let last = filters.len().saturating_sub(1);
        for (i, (name, settings)) in filters.iter().enumerate() {
            let from = out.as_deref().unwrap_or(raw);
            let most = if i == last { most } else { MOST_OF_ONE };
            let unpacked = |room| unpack(name, from, settings.as_ref(), room);
            let made = Bytes::made(held, most, unpacked)?;
            if !self.work.spend(made.len()) {
                return None;
            }
            out = Some(made);
        }
        // Bytes that were never packed are as they stand in the file.
        let raw = raw.get(..most).unwrap_or(raw);
        out.or_else(|| Bytes::sized(held, raw.len(), || Some(raw.to_vec())))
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

    /// What a stream was packed with: the name of each way, and the numbers
    /// of its settings. Read before any is undone: they may lie in another
    /// packed stream, and what that was packed with in one more, all of them
    /// unpacked at once. For the same reason nothing else is held of what
    /// the file says there.
    fn filters(&self, d: &Dict) -> Vec<(Rc<[u8]>, Option<Dict>)> {
        // As many of a list as are used, which is done with then.
        let first = |all: Rc<List>| -> Vec<Obj> { all.iter().take(FILTERS).cloned().collect() };
        let names = match self.get(d, "Filter") {
            Obj::Array(all) => first(all),
            name @ Obj::Name(_) => vec![name],
            _ => return Vec::new(),
        };
        let name = |v: Obj| self.follow(&v).name().into();
        let names: Vec<Rc<[u8]>> = names.into_iter().map(name).collect();
        let settings = match self.get(d, "DecodeParms") {
            Obj::Null => self.get(d, "DP"),
            all => all,
        };
        let settings = match settings {
            Obj::Array(all) => first(all),
            one => vec![one],
        };
        let settings = settings.into_iter().map(|v| self.settings(v));
        let settings = settings.chain(std::iter::repeat(None));
        names.into_iter().zip(settings).collect()
    }

    /// The numbers of a filter's settings.
    fn settings(&self, v: Obj) -> Option<Dict> {
        let all = self.follow(&v);
        let few = all
            .dict()
            .map(|all| SETTINGS.map(|name| (name, all.get(name).clone())));
        drop((v, all));
        let number = |v: Obj| self.follow(&v).num().map_or(Obj::Null, Obj::Num);
        Some(Dict::of(few?.map(|(name, v)| (name, number(v)))))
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
            let mut l = Lexer::of(self.b, at, self.work.held());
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
        self.places.borrow_mut().put(id, p, false);
    }

    fn read_table(&self, l: &mut Lexer<'_>) -> Option<Rc<Dict>> {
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
                    return l.value().ok()?.dict().cloned();
                }
                _ => return None,
            }
        }
    }

    fn read_table_stream(&self, at: usize) -> Option<Rc<Dict>> {
        let mut l = self.lexer(self.b, at);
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
            .take(4)
            .collect();
        let &[a, b, c] = widths.as_slice() else {
            return None;
        };
        let line = a.checked_add(b)?.checked_add(c)?;
        if line == 0 || a > 8 || b > 8 || c > 8 {
            return None;
        }
        let index = self.get(&s.dict, "Index");
        let bytes = self.bytes(&s, None, MOST_OF_ONE)?;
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
        Some(s.dict.clone())
    }

    /// Finds every object by looking for `12 0 obj`; a later one stands in
    /// for an earlier one of the same number.
    fn search(&self) {
        self.searched.set(true);
        self.forget();
        // The places known so far go before those found take their room.
        *self.places.borrow_mut() = Places::default();
        let mut found = Places::of(self.work.held());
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
            let mut l = self.lexer(self.b, start);
            let read = l.object();
            self.passed(&l, start);
            if self.work.left() <= half {
                break;
            }
            let Some((id, v)) = read else { continue };
            if let Ok(start) = u32::try_from(start) {
                found.put(id, Place::At(start), true);
            }
            if let Obj::Stream(s) = v {
                match s.dict.get("Type").name() {
                    b"ObjStm" => packed.push(id),
                    b"XRef" if *s.dict.get("Encrypt") != Obj::Null => {
                        self.sealed.replace(Some(s.dict.clone()));
                    }
                    _ => {}
                }
                at = at.max(s.start);
            }
        }
        *self.places.borrow_mut() = found;
        self.streams.replace(packed);
        if !self.locked.get() {
            self.find_packed();
        }
    }

    /// Finds the objects packed in the streams that were found. Such a one is
    /// used where none stands in the file itself.
    fn find_packed(&self) {
        // A stream may have been found any number of times, and is gone
        // through once.
        let mut been = HashSet::new();
        for &stream in self.streams.borrow().iter() {
            if !been.insert(stream) {
                continue;
            }
            let Some(p) = self.packed(stream) else {
                continue;
            };
            if !self.work.spend(p.starts.len()) {
                break;
            }
            for ((id, _), i) in p.starts.iter().zip(0..) {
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

    /// The last trailer written in the file that is as `wanted`.
    fn trailers(&self, wanted: impl Fn(&Dict) -> bool) -> Option<Rc<Dict>> {
        let mut end = self.b.len();
        while let Some(i) = self.b.get(..end).and_then(|b| find_last(b, b"trailer")) {
            let mut l = self.lexer(self.b, i + 7);
            let v = l.value();
            self.passed(&l, i)?;
            if let Ok(Obj::Dict(d)) = v {
                if wanted(&d) {
                    return Some(d);
                }
            }
            end = i;
        }
        None
    }

    /// A trailer for a file searched for its objects: one written in it, or
    /// else its root.
    fn found_trailer(&self) -> Rc<Dict> {
        let rooted = |d: &Dict| self.get(d, "Root").dict().is_some();
        if let Some(d) = self.trailers(rooted) {
            return d;
        }
        let mut ids: Vec<u32> = self.places.borrow().keys().copied().collect();
        ids.sort_unstable_by(|a, b| b.cmp(a));
        let mut root = None;
        for id in ids {
            let v = self.object(id);
            let Some(d) = v.dict() else { continue };
            match d.get("Type").name() {
                // A table's stream is a trailer too.
                b"XRef" if rooted(d) => return d.clone(),
                b"Catalog" if root.is_none() => root = Some(id),
                _ => {}
            }
        }
        let root = root.map(|id| Rc::new(Dict::of([("Root", Obj::Ref(id, 0))])));
        root.unwrap_or_default()
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::super::pages_within;
    use super::*;
    use crate::held::MOST_HELD;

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
                format!("{i} 0 obj<</Type/ObjStm/N 1/First 0>>stream\nendobj\n")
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
            f.stream(&Obj::Ref(2, 0)).unwrap().to_vec()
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
        // Their places count, and there is room for what they say.
        let (now, _) = work.held().now_and_peak();
        assert!((30 << 20..40 << 20).contains(&now), "{now}");
        drop(f);
        assert_eq!(work.held().now_and_peak().0, 0);
    }

    /// A list of so many empty names, more than is kept once it was read. In
    /// memory it takes 56 times as much as here.
    const NAMES: usize = 200_000;
    const LIST: usize = NAMES * 56;

    fn names() -> String {
        format!("[{}]", "/".repeat(NAMES))
    }

    /// What reading b comes to, and how many such lists are there at once.
    fn read(b: &[u8]) -> (Result<Vec<String>, Broken>, usize) {
        let work = Work::new(MOST, &|| false);
        let pages = pages_within(b, 1000, &work);
        let (now, peak) = work.held().now_and_peak();
        assert_eq!(now, 0);
        (pages, peak / LIST)
    }

    #[test]
    fn only_what_the_key_is_made_of_is_read() {
        let named: String = (0..12).map(|i| format!("/N{i} 3 0 R")).collect();
        let file = |filter: &str| {
            format!(
                "1 0 obj<</Type/Catalog/Pages 2 0 R>>endobj 2 0 obj<</Kids[]>>endobj
                3 0 obj{}endobj trailer<</Root 1 0 R/Encrypt<<{named}{filter}>>>>",
                names()
            )
        };
        // Neither is encrypted in a way that is known.
        for filter in ["", "/Filter/Standard/V 3 0 R/R 3 0 R/O 3 0 R/U 3 0 R"] {
            let (pages, lists) = read(file(filter).as_bytes());
            assert_eq!(pages, Err(Broken::Password));
            assert!(lists <= 2, "{lists} at once");
        }
    }

    #[test]
    fn nothing_is_held_of_what_a_stream_was_packed_with() {
        let all = "3 0 R ".repeat(8);
        let page = |how: &str| {
            format!(
                "1 0 obj<</Type/Catalog/Pages 2 0 R>>endobj
                2 0 obj<</Contents 4 0 R>>endobj 3 0 obj{}endobj
                4 0 obj<<{how}>>stream\n28782954 6A>\nendstream endobj",
                names()
            )
        };
        let (pages, lists) = read(page(&format!("/Filter[{all}]/DecodeParms[{all}]")).as_bytes());
        assert_eq!(pages, Ok(vec![String::new()]));
        assert!(lists <= 2, "{lists} at once");
        // What isn't used of the settings does no harm.
        let settings = "/DP[<</Predictor 3 0 R/Columns 3 0 R/X 3 0 R>>]";
        let how = format!("/Filter/AHx{settings}");
        let (pages, lists) = read(page(&how).as_bytes());
        assert_eq!(pages, Ok(vec!["x".to_owned()]));
        assert!(lists <= 2, "{lists} at once");
    }

    #[test]
    fn what_a_stream_of_objects_names_is_read_before_it_is_unpacked() {
        // How many objects each has is said in the next, and the rest of it is
        // spaces, 128 of them in two bytes.
        const EACH: usize = 8 << 20;
        let gap = [129, b' '].repeat(EACH / 128);
        let mut file = b"1 0 obj<</Type/Catalog>>endobj\n".to_vec();
        for i in 10..20 {
            let many = format!("{} 0 R", i + 91);
            let many = if i == 19 { "1" } else { &many };
            let how = format!("{i} 0 obj<</Type/ObjStm/Filter/RL/First 6/N {many}>>stream\n");
            let starts = format!("\x07{} 0 1 ", i + 90);
            let all = [
                how.as_bytes(),
                starts.as_bytes(),
                &gap,
                b"\nendstream endobj\n",
            ];
            file.extend(all.concat());
        }
        let work = Work::new(MOST, &|| false);
        let f = File::open(&file, &work).unwrap();
        (10..20).for_each(|i| f.place(i + 90, Place::In(i, 0)));
        f.forget();
        let before = work.left();
        assert_eq!(f.follow(&Obj::Ref(100, 0)), Obj::Num(1.0));
        // Every one of them was unpacked, and few were there at once.
        assert!(before - work.left() >= 10 * EACH);
        let (_, peak) = work.held().now_and_peak();
        assert!(peak <= PACKED + 2 * EACH, "{} at once", peak / EACH);
    }

    #[test]
    fn a_node_among_its_own_kids_is_gone_into_once() {
        let list = names();
        let file = |kids: &str| {
            format!(
                "1 0 obj<</Type/Catalog/Pages 3 0 R>>endobj
                3 0 obj<</Kids[{kids}]/X{list}>>endobj 4 0 obj<</Kids[3 0 R 5 0 R]/X{list}>>endobj
                5 0 obj<</Contents 6 0 R/X{list}>>endobj 6 0 obj<<>>stream\n(x)Tj\nendstream endobj"
            )
        };
        let x = |n: usize| Ok(vec!["x".to_owned(); n]);
        for (kids, shown) in [
            ("3 0 R", 0),
            ("5 0 R 3 0 R 5 0 R", 2),
            ("4 0 R 5 0 R 4 0 R", 3),
        ] {
            let (pages, lists) = read(file(kids).as_bytes());
            assert_eq!(pages, x(shown), "{kids}");
            assert!(lists <= 2, "{lists} at once");
        }
    }

    #[test]
    fn of_drawings_in_one_another_only_what_is_used_is_held() {
        // A drawing that shows an x and, below it, itself, while the file has
        // a lot more to say of each.
        let list = names();
        let file = format!(
            "1 0 obj<</Type/Catalog/Pages 2 0 R>>endobj
            2 0 obj<</Contents 4 0 R/Resources<</XObject 5 0 R>>>>endobj
            4 0 obj<<>>stream\n/X {list} Do\nendstream endobj
            5 0 obj<</X 6 0 R/Y{list}>>endobj
            6 0 obj<</Subtype/Form/Y{list}>>stream
(x)Tj 1 0 0 1 0 -1 cm /X {list} Do\nendstream endobj"
        );
        let (pages, lists) = read(file.as_bytes());
        assert_eq!(pages, Ok(vec![["x"; 8].join("\n")]));
        assert!(lists <= 2, "{lists} at once");
    }

    #[test]
    fn a_file_that_needs_too_much_at_once_is_not_readable() {
        // Each node has the next one among its kids, and a long list of
        // others that are none.
        let nodes = |n: usize| {
            let mut file = "1 0 obj<</Type/Catalog/Pages 10 0 R>>endobj\n".to_owned();
            for i in 10..10 + n {
                let others = "/".repeat(NAMES);
                file += &format!("{i} 0 obj<</Kids[{} 0 R {others}]>>endobj\n", i + 1);
            }
            file + &format!(
                "{} 0 obj<</Contents 5 0 R>>endobj
                5 0 obj<<>>stream\n(x)Tj\nendstream endobj",
                10 + n
            )
        };
        let most = MOST_HELD / LIST;
        assert_eq!(read(nodes(5).as_bytes()), (Ok(vec!["x".to_owned()]), 5));
        let (pages, lists) = read(nodes(most + 5).as_bytes());
        assert_eq!((pages, lists), (Err(Broken::Unreadable), most));
    }

    #[test]
    fn what_is_kept_gives_way_to_what_is_read() {
        let list = "/".repeat(1000);
        let lists: String = (10..20)
            .map(|i| format!("{i} 0 obj[{list}]endobj\n"))
            .collect();
        let file = format!("1 0 obj<</Type/Catalog>>endobj\n{lists}");
        let work = Work::new(MOST, &|| false);
        let f = File::open(file.as_bytes(), &work).unwrap();
        f.forget();
        let long = |i: u32| f.follow(&Obj::Ref(i, 0)).array().len();
        assert!((10..19).all(|i| long(i) == 1000));
        let kept = || f.kept.borrow().all.len();
        assert_eq!(kept(), 9);
        // The last one needs more than is left beside them.
        let mut rest = Share::of(work.held());
        assert!(rest.grow(MOST_HELD - work.held().now_and_peak().0 - 1000));
        assert_eq!((long(19), kept()), (1000, 1));
        assert!((10..19).all(|i| long(i) == 1000) && !work.held().is_full());
        // Nor is anything given up for want of the place of one more.
        let left = |n: usize| {
            f.forget();
            assert_eq!(long(10), 1000);
            let mut rest = Share::of(work.held());
            assert!(rest.grow(MOST_HELD - work.held().now_and_peak().0 - n));
            f.follow(&Obj::Ref(1000, 0));
            (kept(), work.held().is_full())
        };
        assert_eq!(left(Kept::<Obj>::PLACE), (2, false));
        assert_eq!(left(Kept::<Obj>::PLACE - 1), (1, false));
    }

    /// A page of an encrypted file whose root is packed. Its table is a stream
    /// with these widths, `table` for each object unless it is the right one,
    /// and said to start at a place unless that is the right one. Without
    /// widths it only has a trailer.
    fn sealed(widths: Option<&str>, table: Option<&str>, start: Option<usize>) -> Vec<u8> {
        let id = b"0123456789abcdef";
        let (how, key) = super::super::crypt::tests::sealed(id);
        let stream = |n: u32, more: &str, b: &str| {
            let b = key.open(n, b.as_bytes()).unwrap();
            let start = format!("{n} 0 obj<<{more}/Length {}>>stream\n", b.len());
            [start.as_bytes(), &b, b"\nendstream endobj\n"].concat()
        };
        let packed = "1 0 2 40 3 80 ".to_owned()
            + &format!("{:40}", "<</Type/Catalog/Pages 2 0 R>>")
            + &format!("{:40}", "<</Type/Pages/Kids[3 0 R]>>")
            + "<</Type/Page/Contents 4 0 R>>";
        let mut file = b"%PDF-1.5\n".to_vec();
        // The first is no object, and the next three are packed in the sixth.
        let mut lines = String::from("00000000 02000600 02000601 02000602 ");
        for object in [
            stream(4, "", "BT (Opening hours)Tj ET"),
            format!("5 0 obj{how}endobj\n").into_bytes(),
            stream(6, "/Type/ObjStm/N 3/First 14", &packed),
        ] {
            lines += &format!("01{:04x}00 ", file.len());
            file.extend(object);
        }
        let at = file.len();
        lines += &format!("01{at:04x}00>");
        if let Some(table) = table {
            lines = table.repeat(8) + ">";
        }
        let id: String = id.iter().map(|c| format!("{c:02x}")).collect();
        let says = format!("/Size 8/Root 1 0 R/Encrypt 5 0 R/ID[<{id}><{id}>]");
        let end = match widths {
            Some(widths) => format!(
                "7 0 obj<</Type/XRef/W[{widths}]/Filter/AHx/Length {}{says}>>stream
{lines}\nendstream endobj\nstartxref\n{}\n%%EOF",
                lines.len(),
                start.unwrap_or(at)
            ),
            None => format!("trailer<<{says}>>\n%%EOF"),
        };
        file.extend(end.into_bytes());
        file
    }

    #[test]
    fn an_encrypted_file_may_pack_its_root() {
        let right = Some("1 2 1");
        for (what, file) in [
            ("whole", sealed(right, None, None)),
            ("empty", sealed(right, Some("00000000"), None)),
            ("wrong", sealed(right, Some("01000300"), None)),
            ("broken", sealed(Some("1 2"), None, None)),
            ("not where it should be", sealed(right, None, Some(3))),
            ("a trailer alone", sealed(None, None, None)),
        ] {
            let work = Work::new(MOST, &|| false);
            let searched = File::open(&file, &work).unwrap().searched.get();
            assert_eq!(searched, what != "whole", "its table is {what}");
            let (pages, _) = read(&file);
            let want = Ok(vec!["Opening hours".to_owned()]);
            assert_eq!(pages, want, "its table is {what}");
        }
    }

    #[test]
    fn what_says_how_a_file_is_encrypted_is_searched_for() {
        let (how, key) = super::super::crypt::tests::sealed(b"0123");
        let text = key.open(4, b"(Opening hours)Tj").unwrap();
        let mut file = b"%PDF-1.5\n".to_vec();
        let mut lines = "0000000000 65535 f \n".to_owned();
        for object in [
            &b"1 0 obj<</Type/Catalog/Pages 2 0 R>>endobj\n"[..],
            b"2 0 obj<</Kids[3 0 R]>>endobj\n",
            b"3 0 obj<</Contents 4 0 R>>endobj\n",
            &[b"4 0 obj<<>>stream\n", &*text, b"\nendstream endobj\n"].concat(),
        ] {
            lines += &format!("{:010} 00000 n \n", file.len());
            file.extend(object);
        }
        // The table doesn't know of the fifth.
        file.extend(format!("5 0 obj{how}endobj\n").into_bytes());
        let at = file.len();
        let id = "<30313233>";
        let says = format!("/Root 1 0 R/Encrypt 5 0 R/ID[{id}{id}]");
        let end = format!("xref\n0 5\n{lines}trailer<<{says}>>\nstartxref\n{at}\n%%EOF");
        file.extend(end.into_bytes());
        assert_eq!(read(&file).0, Ok(vec!["Opening hours".to_owned()]));
    }
}
