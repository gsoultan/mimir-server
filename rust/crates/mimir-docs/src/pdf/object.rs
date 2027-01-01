// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What a PDF is written in: numbers, names, strings, lists and
//! dictionaries, read from bytes that may be broken in any way.
//!
//! A value takes many times the memory it is written in. Lists and
//! dictionaries, which can be large and outlive one another in any order,
//! each hold their share of what the file may take ([`Share`]), for
//! themselves and for the names and strings right in them.

use std::ops::Deref;
use std::rc::Rc;

use crate::held::{Held, Share};

/// How deep lists and dictionaries may lie in one another.
const DEPTH: usize = 64;

/// How many values a dictionary may hold; more are left out.
const WIDTH: usize = 4096;

/// How many bytes of a name are kept. The format allows 127, and all that is
/// kept of a name is looked at each time it is used.
const NAME: usize = 1 << 10;

/// How many bytes of a string are kept. The format allows 32,767 where a
/// page shows a text.
const STRING: usize = 1 << 20;

/// How many values may stand before a word, those in others among them;
/// more are left out. One takes up to 150 bytes, though it may be written in
/// two.
const VALUES: usize = 1 << 20;

/// What a list or a dictionary takes by itself, and what each value in one
/// takes beside its own bytes.
const EMPTY: usize = 80;
const SLOT: usize = size_of::<Obj>();
const PAIR: usize = size_of::<(Rc<[u8]>, Obj)>();

/// What n bytes of a name or a string take.
fn text(n: usize) -> usize {
    (n + 24).next_multiple_of(16).max(32)
}

/// One value of a PDF. Cheap to clone: what is long is shared.
#[derive(Clone, Debug, PartialEq)]
pub enum Obj {
    Null,
    Bool(bool),
    Num(f64),
    Str(Rc<[u8]>),
    Name(Rc<[u8]>),
    Array(Rc<List>),
    Dict(Rc<Dict>),
    Stream(Rc<Stream>),
    /// Object number and generation of a value kept elsewhere.
    Ref(u32, u16),
}

/// Values in a row.
#[derive(Debug, Default)]
pub struct List {
    all: Vec<Obj>,
    share: Share,
}

/// Values by name, in the order written.
#[derive(Clone, Debug, Default)]
pub struct Dict {
    all: Vec<(Rc<[u8]>, Obj)>,
    share: Share,
}

/// The values before a word, of which only so many are kept.
pub struct Args {
    list: List,
    most: usize,
}

/// A dictionary followed by bytes, which start at a place in the file.
#[derive(Clone, Debug, PartialEq)]
pub struct Stream {
    pub dict: Rc<Dict>,
    pub start: usize,
}

impl List {
    /// Adds v, if there is room for it.
    fn push(&mut self, v: Obj) {
        if self.share.grow(SLOT + v.text()) {
            self.all.push(v);
        }
    }
}

impl Deref for List {
    type Target = [Obj];

    fn deref(&self) -> &[Obj] {
        &self.all
    }
}

impl PartialEq for List {
    fn eq(&self, other: &List) -> bool {
        self.all == other.all
    }
}

impl Dict {
    /// A dictionary of a few values.
    pub fn of<const N: usize>(all: [(&str, Obj); N]) -> Dict {
        let all = all.into_iter().map(|(name, v)| (name.as_bytes().into(), v));
        Dict {
            all: all.collect(),
            share: Share::default(),
        }
    }

    /// The value of name, the first when there are several, Null when there
    /// is none.
    pub fn get(&self, name: &str) -> &Obj {
        self.named(name.as_bytes()).unwrap_or(&Obj::Null)
    }

    /// The first value of a name, if it has one.
    pub fn named(&self, name: &[u8]) -> Option<&Obj> {
        let found = self.all.iter().find(|(n, _)| **n == *name);
        found.map(|(_, v)| v)
    }

    /// Adds v by its name, if there is room for both.
    fn push(&mut self, name: Rc<[u8]>, v: Obj) {
        if self.share.grow(PAIR + text(name.len()) + v.text()) {
            self.all.push((name, v));
        }
    }
}

impl PartialEq for Dict {
    fn eq(&self, other: &Dict) -> bool {
        self.all == other.all
    }
}

impl Args {
    /// Up to `most` values, which count in `held` while they are here.
    pub fn new(most: usize, held: &Rc<Held>) -> Args {
        let list = List {
            all: Vec::new(),
            share: Share::of(held),
        };
        Args { list, most }
    }

    /// Adds v, unless there are as many as may be.
    pub fn push(&mut self, v: Obj) {
        if self.list.len() < self.most {
            self.list.push(v);
        }
    }

    pub fn clear(&mut self) {
        self.list.all.clear();
        self.list.share.clear();
    }
}

impl Deref for Args {
    type Target = [Obj];

    fn deref(&self) -> &[Obj] {
        &self.list
    }
}

impl Obj {
    pub fn num(&self) -> Option<f64> {
        match self {
            Obj::Num(n) => Some(*n),
            _ => None,
        }
    }

    /// A whole number that isn't negative.
    pub fn size(&self) -> Option<usize> {
        let n = self.num()?;
        ((0.0..9e15).contains(&n) && n.fract() == 0.0).then_some(n as usize)
    }

    pub fn name(&self) -> &[u8] {
        match self {
            Obj::Name(n) => n,
            _ => b"",
        }
    }

    pub fn bytes(&self) -> &[u8] {
        match self {
            Obj::Str(s) => s,
            _ => b"",
        }
    }

    pub fn array(&self) -> &[Obj] {
        match self {
            Obj::Array(a) => a,
            _ => &[],
        }
    }

    /// What the bytes of a name or a string take, which count with what it
    /// lies in. All else that is large counts by itself.
    fn text(&self) -> usize {
        match self {
            Obj::Str(b) | Obj::Name(b) => text(b.len()),
            _ => 0,
        }
    }

    /// The dictionary, also that of a stream.
    pub fn dict(&self) -> Option<&Rc<Dict>> {
        match self {
            Obj::Dict(d) => Some(d),
            Obj::Stream(s) => Some(&s.dict),
            _ => None,
        }
    }
}

/// A piece of what a PDF is written in.
#[derive(Clone, Debug, PartialEq)]
pub enum Token<'a> {
    Num(f64),
    Str(Rc<[u8]>),
    Name(Rc<[u8]>),
    /// `[`, `]`, `<<`, `>>`, `{` or `}`.
    Mark(&'a [u8]),
    /// An operator or a word such as obj.
    Word(&'a [u8]),
    End,
}

/// Reads tokens and values from bytes.
pub struct Lexer<'a> {
    b: &'a [u8],
    pub at: usize,
    /// How many more values are kept before the next word.
    room: usize,
    /// Where the values read count, if anywhere.
    held: Option<&'a Rc<Held>>,
}

pub fn is_space(c: u8) -> bool {
    matches!(c, 0 | 9 | 10 | 12 | 13 | 32)
}

fn is_delimiter(c: u8) -> bool {
    matches!(
        c,
        b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}' | b'/' | b'%'
    )
}

fn hex(c: u8) -> Option<u8> {
    char::from(c)
        .to_digit(16)
        .and_then(|d| u8::try_from(d).ok())
}

/// Bytes as they are read, up to so many.
struct Kept {
    b: Vec<u8>,
    most: usize,
}

impl Kept {
    fn new(most: usize) -> Kept {
        Kept {
            b: Vec::new(),
            most,
        }
    }

    fn push(&mut self, c: u8) {
        if self.b.len() < self.most {
            self.b.push(c);
        }
    }
}

impl<'a> Lexer<'a> {
    /// Reads b from a place on. What it reads counts nowhere.
    pub fn new(b: &'a [u8], at: usize) -> Lexer<'a> {
        Lexer {
            b,
            at,
            room: VALUES,
            held: None,
        }
    }

    /// The same for the bytes of a file, whose values count in `held` for as
    /// long as they are there.
    pub fn of(b: &'a [u8], at: usize, held: &'a Rc<Held>) -> Lexer<'a> {
        Lexer {
            held: Some(held),
            ..Lexer::new(b, at)
        }
    }

    /// The share of a list or a dictionary that is still empty.
    fn share(&self) -> Share {
        let mut share = self.held.map_or_else(Share::default, Share::of);
        share.grow(EMPTY);
        share
    }

    pub fn peek(&self) -> Option<u8> {
        self.b.get(self.at).copied()
    }

    fn next(&mut self) -> Option<u8> {
        let c = self.peek()?;
        self.at += 1;
        Some(c)
    }

    fn skip_space(&mut self) {
        while let Some(c) = self.peek() {
            if c == b'%' {
                while self.peek().is_some_and(|c| c != b'\n' && c != b'\r') {
                    self.at += 1;
                }
            } else if is_space(c) {
                self.at += 1;
            } else {
                return;
            }
        }
    }

    pub fn token(&mut self) -> Token<'a> {
        self.skip_space();
        let start = self.at;
        let mark = |l: &mut Lexer<'a>, n: usize| {
            l.at = start + n;
            Token::Mark(l.b.get(start..start + n).unwrap_or_default())
        };
        let Some(c) = self.next() else {
            return Token::End;
        };
        match c {
            b'(' => Token::Str(self.string()),
            b'/' => Token::Name(self.name()),
            b'<' if self.peek() == Some(b'<') => mark(self, 2),
            b'<' => Token::Str(self.hex_string()),
            b'>' if self.peek() == Some(b'>') => mark(self, 2),
            b'[' | b']' | b'{' | b'}' => mark(self, 1),
            // A stray end; nothing, as other readers take it.
            b')' | b'>' => self.token_after_stray(),
            _ => {
                while self
                    .peek()
                    .is_some_and(|c| !is_space(c) && !is_delimiter(c))
                {
                    self.at += 1;
                }
                let word = self.b.get(start..self.at).unwrap_or_default();
                number(word).map_or(Token::Word(word), Token::Num)
            }
        }
    }

    fn token_after_stray(&mut self) -> Token<'a> {
        while matches!(self.peek(), Some(b')' | b'>')) {
            self.at += 1;
        }
        self.skip_space();
        match self.peek() {
            // Strays apart by spaces are taken one at a time.
            None | Some(b')' | b'>') => Token::Word(b""),
            Some(_) => self.token(),
        }
    }

    fn string(&mut self) -> Rc<[u8]> {
        let mut out = Kept::new(STRING);
        let mut open = 1;
        while let Some(c) = self.next() {
            match c {
                b'(' => open += 1,
                b')' => {
                    open -= 1;
                    if open == 0 {
                        break;
                    }
                }
                b'\\' => {
                    let Some(c) = self.next() else { break };
                    match c {
                        b'n' => out.push(b'\n'),
                        b'r' => out.push(b'\r'),
                        b't' => out.push(b'\t'),
                        b'b' => out.push(8),
                        b'f' => out.push(12),
                        b'\r' => {
                            if self.peek() == Some(b'\n') {
                                self.at += 1;
                            }
                        }
                        b'\n' => {}
                        b'0'..=b'7' => {
                            let mut v = u32::from(c - b'0');
                            for _ in 0..2 {
                                let Some(d @ b'0'..=b'7') = self.peek() else {
                                    break;
                                };
                                v = v * 8 + u32::from(d - b'0');
                                self.at += 1;
                            }
                            out.push((v & 0xff) as u8);
                        }
                        c => out.push(c),
                    }
                    continue;
                }
                _ => {}
            }
            out.push(c);
        }
        out.b.into()
    }

    fn hex_string(&mut self) -> Rc<[u8]> {
        let mut out = Kept::new(STRING);
        let mut half = None;
        while let Some(c) = self.next() {
            if c == b'>' {
                break;
            }
            let Some(d) = hex(c) else { continue };
            match half.take() {
                Some(h) => out.push(h << 4 | d),
                None => half = Some(d),
            }
        }
        if let Some(h) = half {
            out.push(h << 4);
        }
        out.b.into()
    }

    fn name(&mut self) -> Rc<[u8]> {
        let mut out = Kept::new(NAME);
        while let Some(c) = self.peek() {
            if is_space(c) || is_delimiter(c) {
                break;
            }
            self.at += 1;
            let code = |i: usize| self.b.get(self.at + i).copied().and_then(hex);
            let c = match (c, code(0), code(1)) {
                (b'#', Some(h), Some(l)) => {
                    self.at += 2;
                    h << 4 | l
                }
                _ => c,
            };
            out.push(c);
        }
        out.b.into()
    }

    /// Reads one value; a word that is none, such as an operator, is given
    /// back as Err.
    pub fn value(&mut self) -> Result<Obj, Token<'a>> {
        let read = self.value_in(DEPTH);
        if read.is_err() {
            // The values before a word are done with once it was seen.
            self.room = VALUES;
        }
        read
    }

    /// Whether one more value is kept.
    fn takes_one(&mut self) -> bool {
        let takes = self.room > 0;
        self.room = self.room.saturating_sub(1);
        takes
    }

    fn value_in(&mut self, depth: usize) -> Result<Obj, Token<'a>> {
        Ok(match self.token() {
            Token::Num(n) => self.reference(n).unwrap_or(Obj::Num(n)),
            Token::Str(s) => Obj::Str(s),
            Token::Name(n) => Obj::Name(n),
            Token::Word(b"true") => Obj::Bool(true),
            Token::Word(b"false") => Obj::Bool(false),
            Token::Word(b"null") => Obj::Null,
            Token::Mark(b"[") if depth > 0 => {
                let mut all = List {
                    all: Vec::new(),
                    share: self.share(),
                };
                loop {
                    match self.value_in(depth - 1) {
                        Ok(v) if self.takes_one() => all.push(v),
                        Err(Token::Mark(b"]") | Token::End) => break,
                        // The list wasn't closed.
                        Err(Token::Mark(b">>")) => {
                            self.at -= 2;
                            break;
                        }
                        Err(Token::Word(b"endobj" | b"stream")) => break,
                        _ => {}
                    }
                }
                all.all.shrink_to_fit();
                Obj::Array(Rc::new(all))
            }
            Token::Mark(b"<<") if depth > 0 => Obj::Dict(Rc::new(self.dict(depth - 1))),
            t => return Err(t),
        })
    }

    fn dict(&mut self, depth: usize) -> Dict {
        let mut dict = Dict {
            all: Vec::new(),
            share: self.share(),
        };
        loop {
            let other = match self.token() {
                Token::Name(name) => match self.value_in(depth) {
                    Ok(v) => {
                        if dict.all.len() < WIDTH && self.takes_one() {
                            dict.push(name, v);
                        }
                        continue;
                    }
                    Err(other) => other,
                },
                other => other,
            };
            match other {
                Token::Mark(b">>") | Token::End => break,
                // It wasn't closed. The word is read again by what this lies
                // in, but not what stands before it, which may be as long as
                // the file.
                Token::Word(word @ (b"endobj" | b"stream")) => {
                    self.at -= word.len();
                    break;
                }
                _ => {}
            }
        }
        dict.all.shrink_to_fit();
        dict
    }

    /// The rest of `12 0 R`, after its first number. Nothing is passed when
    /// it isn't one.
    fn reference(&mut self, n: f64) -> Option<Obj> {
        let id = whole(n)?;
        if !self.peek().is_some_and(is_space) {
            return None;
        }
        let from = self.at;
        let gen = self.generation();
        if gen.is_none() {
            self.at = from;
        }
        Some(Obj::Ref(id, gen?))
    }

    /// The `0 R` of a reference.
    fn generation(&mut self) -> Option<u16> {
        self.skip_space();
        if !self.peek()?.is_ascii_digit() {
            return None;
        }
        let Token::Num(g) = self.token() else {
            return None;
        };
        let gen = u16::try_from(whole(g)?).ok()?;
        self.skip_space();
        let ends = self.peek() == Some(b'R') && self.token() == Token::Word(b"R");
        ends.then_some(gen)
    }

    /// Reads `12 0 obj` and what follows it: the object's number and value.
    /// It ends past all it looked at, the word after a dictionary too, so
    /// that whoever counts what was read misses none of it.
    pub fn object(&mut self) -> Option<(u32, Obj)> {
        let Token::Num(id) = self.token() else {
            return None;
        };
        let Token::Num(_) = self.token() else {
            return None;
        };
        // Some leave no space between obj and what follows.
        self.skip_space();
        if !self.b.get(self.at..)?.starts_with(b"obj") {
            return None;
        }
        self.at += 3;
        let id = whole(id)?;
        let v = self.value().unwrap_or(Obj::Null);
        let Obj::Dict(dict) = &v else {
            return Some((id, v));
        };
        if self.token() != Token::Word(b"stream") {
            return Some((id, v));
        }
        match (self.peek(), self.b.get(self.at + 1)) {
            (Some(b'\r'), Some(b'\n')) => self.at += 2,
            (Some(b'\r' | b'\n'), _) => self.at += 1,
            _ => {}
        }
        let stream = Stream {
            dict: dict.clone(),
            start: self.at,
        };
        Some((id, Obj::Stream(Rc::new(stream))))
    }

    /// Skips a picture's bytes, which stand in the text of a page after the
    /// word ID and end at EI.
    pub fn skip_picture(&mut self) {
        self.at += 1;
        while let Some(rest) = self.b.get(self.at..) {
            let Some(i) = find(rest, b"EI") else {
                self.at = self.b.len();
                return;
            };
            let end = self.at + i;
            self.at = end + 2;
            let before = end.checked_sub(1).and_then(|i| self.b.get(i));
            let after = self.b.get(self.at);
            if before.is_none_or(|&c| is_space(c)) && after.is_none_or(|&c| is_space(c)) {
                return;
            }
        }
    }
}

pub fn whole(n: f64) -> Option<u32> {
    (n >= 0.0 && n <= f64::from(u32::MAX) && n.fract() == 0.0).then_some(n as u32)
}

/// A number, as PDFs write it: also `+3`, `.5`, `4.` and, from broken
/// programs, `--3` or `1.2-3`.
fn number(w: &[u8]) -> Option<f64> {
    let signs = w.iter().take_while(|c| matches!(c, b'+' | b'-')).count();
    let digits = w.get(signs..)?;
    if !matches!(digits.first(), Some(b'0'..=b'9' | b'.')) {
        return None;
    }
    let (mut v, mut scale, mut any) = (0.0, 0.0, false);
    for &c in digits {
        match c {
            b'0'..=b'9' if scale == 0.0 => v = v * 10.0 + f64::from(c - b'0'),
            b'0'..=b'9' => {
                v += f64::from(c - b'0') * scale;
                scale /= 10.0;
            }
            b'.' if scale == 0.0 => {
                scale = 0.1;
                continue;
            }
            b'-' if any => break,
            _ => return None,
        }
        any = true;
    }
    if !any || !v.is_finite() {
        return None;
    }
    Some(if w.first() == Some(&b'-') { -v } else { v })
}

/// Where the first of what is in b.
pub fn find(b: &[u8], what: &[u8]) -> Option<usize> {
    b.windows(what.len()).position(|w| w == what)
}

/// Where the last of what is in b.
pub fn find_last(b: &[u8], what: &[u8]) -> Option<usize> {
    b.windows(what.len()).rposition(|w| w == what)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;

    fn read(s: &str) -> Obj {
        Lexer::new(s.as_bytes(), 0).value().unwrap()
    }

    #[test]
    fn values_are_read_as_written() {
        let v = read("<< /A [1 -2.5 .5 4. +3 --3] /B (a\\(b\\)\\101\\n(c)) /C <48 656> /D 12 0 R /E#20F true /G null /H /I>>");
        let d = v.dict().unwrap();
        let nums: Vec<f64> = d.get("A").array().iter().filter_map(Obj::num).collect();
        assert_eq!(nums, [1.0, -2.5, 0.5, 4.0, 3.0, -3.0]);
        assert_eq!(d.get("B").bytes(), b"a(b)A\n(c)");
        assert_eq!(d.get("C").bytes(), b"He`");
        assert_eq!(*d.get("D"), Obj::Ref(12, 0));
        assert_eq!(*d.get("E F"), Obj::Bool(true));
        assert_eq!(d.get("H").name(), b"I");
        assert_eq!(*d.get("none"), Obj::Null);
    }

    #[test]
    fn broken_values_end_somewhere() {
        for s in [
            "<< /A /B /C",
            "[1 2",
            "<< /A >> >>",
            "(open",
            "<41",
            "<< /A ) /B 2 >>",
            "]",
            ">>",
            "",
            "<< 1 2 /A 3 >>",
            "<</A/B>>",
            "[[[[",
        ] {
            let mut l = Lexer::new(s.as_bytes(), 0);
            for _ in 0..50 {
                if l.value() == Err(Token::End) {
                    break;
                }
            }
            assert!(l.at >= s.len(), "{s}: stopped at {}", l.at);
        }
        let deep = "[".repeat(100_000);
        let mut l = Lexer::new(deep.as_bytes(), 0);
        assert!(l.value().is_ok());
        // A stray end is passed over, so the text before it is still shown.
        assert_eq!(read("[(a)) 2]").array().len(), 2);
    }

    #[test]
    fn an_object_has_a_number_and_maybe_a_stream() {
        let b = b"7 0 obj\n<< /Length 5 >>\nstream\r\nhello\nendstream endobj";
        let (id, v) = Lexer::new(b, 0).object().unwrap();
        let Obj::Stream(s) = v else { panic!("{v:?}") };
        assert_eq!(
            (id, b.get(s.start..s.start + 5).unwrap()),
            (7, &b"hello"[..])
        );
        assert_eq!(Lexer::new(b"3 0 obj[1]endobj", 0).object().unwrap().0, 3);
        assert!(Lexer::new(b"3 obj", 0).object().is_none());
        // What was looked at for the word stream is passed too.
        let mut l = Lexer::new(b"3 0 obj<<>>(a text that never ends", 0);
        assert_eq!(l.object().unwrap().0, 3);
        assert_eq!(l.peek(), None);
    }

    #[test]
    fn so_much_of_a_name_is_kept() {
        let text = format!("/{}#42{} 7", "a".repeat(NAME - 1), "c".repeat(5000));
        let mut l = Lexer::new(text.as_bytes(), 0);
        let v = l.value().unwrap();
        assert_eq!(v.name().len(), NAME);
        assert!(v.name().ends_with(b"aB"));
        assert_eq!(l.value(), Ok(Obj::Num(7.0)));
    }

    #[test]
    fn so_much_of_a_string_is_kept() {
        let long = "ab".repeat(STRING);
        for text in [format!("({long})7"), format!("<{long}>7")] {
            let mut l = Lexer::new(text.as_bytes(), 0);
            assert_eq!(l.value().unwrap().bytes().len(), STRING);
            assert_eq!(l.value(), Ok(Obj::Num(7.0)));
        }
    }

    #[test]
    fn values_count_for_as_long_as_they_are_there() {
        let held = Rc::<Held>::default();
        let now = || held.now_and_peak().0;
        let long = "a".repeat(1000);
        let text = format!("<</A[/{long} 1 2]/B<</C({long})>>/D/{long}>>");
        let mut l = Lexer::of(text.as_bytes(), 0, &held);
        let v = l.value().unwrap();
        // Their own bytes, and somewhat more for what they lie in.
        let all = now();
        assert!((3000..4000).contains(&all), "{all}");
        // Each list and dictionary counts by itself, whatever it came from.
        let d = v.dict().unwrap().clone();
        let (a, b) = (d.get("A").clone(), d.get("B").clone());
        drop((v, d));
        let two = now();
        assert!((2000..all - 1000).contains(&two), "{two}");
        drop(a);
        assert!((1000..two - 1000).contains(&now()));
        drop(b);
        assert_eq!(now(), 0);
        // Those before a word count until it was seen.
        let mut args = Args::new(2, &held);
        for name in ["a", "b", "c"] {
            args.push(Obj::Name(name.as_bytes().into()));
        }
        assert_eq!((args.len(), now()), (2, 2 * (SLOT + 32)));
        args.clear();
        assert_eq!((args.len(), now()), (0, 0));
    }

    #[test]
    fn values_there_is_no_room_for_are_left_out() {
        let held = Rc::<Held>::default();
        let mut rest = Share::of(&held);
        assert!(rest.grow(crate::held::MOST_HELD - EMPTY - 10 * SLOT));
        let text = format!("[{}]", "1 ".repeat(100));
        let v = Lexer::of(text.as_bytes(), 0, &held).value().unwrap();
        assert_eq!(v.array().len(), 10);
        assert!(held.is_full());
    }

    #[test]
    fn what_stands_before_an_ending_word_is_looked_at_once() {
        for word in ["endobj", "stream"] {
            for open in ["<</A 1", "<</A", "<</A<</B<</C"] {
                let before = format!("{open} % a gap\n ");
                let text = format!("{before}{word} 7");
                let mut l = Lexer::new(text.as_bytes(), 0);
                assert!(l.value().unwrap().dict().is_some());
                assert_eq!(l.at, before.len(), "{text}");
                assert_eq!(l.token(), Token::Word(word.as_bytes()));
            }
        }
    }

    #[test]
    fn the_first_of_several_by_one_name_is_meant() {
        let v = read("<< /A 1 /B 2 /A 3 >>");
        assert_eq!(*v.dict().unwrap().get("A"), Obj::Num(1.0));
    }

    /// How many values v holds, those in others among them.
    fn values(v: &Obj) -> usize {
        match v {
            Obj::Array(all) => all.iter().map(|v| 1 + values(v)).sum(),
            Obj::Dict(d) => d.all.iter().map(|(_, v)| 1 + values(v)).sum(),
            _ => 0,
        }
    }

    #[test]
    fn few_bytes_make_no_more_than_so_many_values() {
        let list = format!("[{}]", "/".repeat(998));
        let dict = "<<".to_owned() + &"/A/B".repeat(499) + ">>";
        for some in [list, dict] {
            let n = values(&read(&some)) + 1;
            let text = format!("[{}] Tj {some}", some.repeat(VALUES / n + 100));
            let mut l = Lexer::new(text.as_bytes(), 0);
            let all = values(&l.value().unwrap());
            assert!((VALUES - n..=VALUES).contains(&all), "{all}");
            assert_eq!(l.value(), Err(Token::Word(b"Tj")));
            // There is room again after a word.
            assert_eq!(values(&l.value().unwrap()) + 1, n);
            assert_eq!(l.value(), Err(Token::End));
        }
    }
}
