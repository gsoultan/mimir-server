// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Looking through the writing a language model is to learn from for what
//! would teach it something wrong, and putting that right: examples that are
//! there twice, a question with several answers, answers with nothing in them
//! or that stop halfway, and private details such as phone numbers, which the
//! model could tell anyone.

use std::collections::{HashMap, HashSet};

use mimir_data::cleanup::{Fix, ERR_BAD};
use mimir_data::keys::{Key, Keys};
use mimir_data::text::go_quote;
use mimir_data::texts::{hide, key, private, words, Private};

use crate::error::{bad_table, Error, Result};
use crate::json::quote;
use crate::writing::{each_line, is_lines, opened, Example, Message, ASSISTANT, USER};
use crate::writing::{MAX_TEXT_EXAMPLES, SYSTEM};

/// Something to look for, and the fix that puts it right.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    /// Questions with several different answers: one of them stays.
    Clashes,
    /// Examples that repeat an earlier one, which stays.
    Repeats,
    /// Answers with nothing in them, or that only say so.
    Blank,
    /// Answers that stop in the middle of a sentence.
    Cut,
    /// Private details that so many examples have that they are probably the
    /// company's own.
    Own,
    /// The other private details.
    Private,
}

impl Kind {
    /// In the order their fixes are made.
    pub const ALL: [Kind; 6] = [
        Kind::Clashes,
        Kind::Repeats,
        Kind::Blank,
        Kind::Cut,
        Kind::Own,
        Kind::Private,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Kind::Clashes => "clashes",
            Kind::Repeats => "repeats",
            Kind::Blank => "blank",
            Kind::Cut => "cut",
            Kind::Own => "own",
            Kind::Private => "private",
        }
    }

    pub fn named(name: &str) -> Option<Kind> {
        Kind::ALL.into_iter().find(|k| k.name() == name)
    }
}

/// An example, or in plain text a paragraph, and where it is.
struct Piece<'a> {
    /// Its line, or which paragraph it is, from 1.
    place: usize,
    written: &'a str,
    example: Example,
}

/// What a question is told by, and its answer.
struct Asked {
    question: Key,
    answer: Key,
}

/// A file of writing, read to be looked through.
pub struct Proof<'a> {
    /// Whether it is plain text, whose paragraphs are looked through, rather
    /// than examples.
    pub plain: bool,
    pieces: Vec<Piece<'a>>,
    /// What each has to tell it by, and what it asks where it asks anything.
    whole: Vec<Key>,
    asked: Vec<Option<Asked>>,
    /// Private details in so many of them that they are probably the
    /// company's own, as they are told apart and as they are written.
    own: Vec<(String, String)>,
}

/// How much there is of each thing.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Found {
    pub pieces: usize,
    pub chats: usize,
    pub prompts: usize,
    pub passages: usize,
    /// How many words there are in all, in the middle answer or passage and
    /// in the longest.
    pub words: usize,
    pub usual_words: usize,
    pub longest_words: usize,
    /// Examples that repeat an earlier one.
    pub repeats: usize,
    /// Questions with several answers, and the examples that go when one of
    /// them stays.
    pub clashes: usize,
    pub clashing: usize,
    pub blank: usize,
    pub cut: usize,
    /// Examples with a private detail, and which kinds there are.
    pub private: usize,
    pub kinds: Vec<Private>,
    /// Examples with a detail that is probably the company's own, and those
    /// details, the most common first.
    pub with_own: usize,
    pub own: Vec<String>,
}

/// An example as it is shown.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Shown {
    pub place: usize,
    /// The question, and how many messages came before it. Empty for a
    /// passage.
    pub question: String,
    pub before: usize,
    pub answer: String,
    /// How many examples are the same as it.
    pub times: usize,
    /// Whether it stays when what was looked for is put right.
    pub stays: bool,
    /// The private details in it, as they are written.
    pub details: Vec<String>,
}

/// The most of the company's own details that are told apart.
const MOST_OWN: usize = 20;
/// How long the middle answer has to be for "none" to be an odd one, in
/// letters, and the longest one of nothing but signs: a longer one is a drawing.
const USUAL: usize = 80;
const SIGNS: usize = 12;
/// The shortest answer that could have been cut off, in letters.
const LONG: usize = 100;
/// How few answers there can be to tell what is usual.
const FEW: usize = 20;
/// The fewest words of a paragraph that is odd to have twice. A heading or a
/// signature is there more often.
const PARAGRAPH: usize = 8;
/// How many letters of a text are shown.
const EXCERPT: usize = 1500;

impl<'a> Proof<'a> {
    pub fn read(file: &'a [u8]) -> Result<Proof<'a>> {
        let text = opened(file)?;
        let mut pieces = Vec::new();
        let plain = !is_lines(text);
        if plain {
            let paragraphs = text.split("\n\n").flat_map(|p| p.split("\n\r\n"));
            let filled = paragraphs.map(str::trim).filter(|p| !p.is_empty());
            pieces.extend(filled.enumerate().map(|(n, p)| Piece {
                place: n + 1,
                written: p,
                example: Example::Passage(p.to_owned()),
            }));
        } else {
            each_line(text, |place, written, example| {
                if pieces.len() == MAX_TEXT_EXAMPLES {
                    return bad_table(format!("at most {MAX_TEXT_EXAMPLES} examples"));
                }
                pieces.push(Piece {
                    place,
                    written,
                    example,
                });
                Ok(())
            })?;
        }
        if pieces.is_empty() {
            return bad_table("the file has no examples");
        }
        let mut keys = Keys::default();
        let whole = pieces.iter().map(|p| whole(&mut keys, &p.example));
        let whole = whole.collect();
        let asked = pieces.iter().map(|p| asked(&mut keys, &p.example));
        let asked = asked.collect();
        let own = own(&pieces);
        Ok(Proof {
            plain,
            pieces,
            whole,
            asked,
            own,
        })
    }

    /// The same file where it is one that fixes made of another: what is the
    /// company's own is told from that one, for some of the examples that had
    /// it may be left out.
    pub fn made_of(mut self, before: &[u8], fixes: &[Fix]) -> Result<Proof<'a>> {
        let private = fixes.iter().find(|f| f.kind == Kind::Private.name());
        self.own = match private {
            Some(f) => f.values.iter().map(|v| (told(v), v.clone())).collect(),
            None => Proof::read(before)?.own,
        };
        Ok(self)
    }

    /// How much there is of each thing.
    pub fn found(&self) -> Found {
        let count = |picked: Vec<bool>| picked.into_iter().filter(|&p| p).count();
        let mut f = Found {
            pieces: self.pieces.len(),
            repeats: count(self.picked(Kind::Repeats)),
            clashing: count(self.picked(Kind::Clashes)),
            blank: count(self.picked(Kind::Blank)),
            cut: count(self.picked(Kind::Cut)),
            ..Found::default()
        };
        let mut answered: HashMap<Key, HashSet<Key>> = HashMap::new();
        for a in self.asked.iter().flatten() {
            answered.entry(a.question).or_default().insert(a.answer);
        }
        f.clashes = answered.values().filter(|a| a.len() > 1).count();
        let mut lengths = Vec::with_capacity(self.pieces.len());
        let mut kinds = [false; Private::ALL.len()];
        let mut there_still = HashSet::new();
        for p in &self.pieces {
            match &p.example {
                Example::Chat(_) => f.chats += 1,
                Example::Completion { .. } => f.prompts += 1,
                Example::Passage(_) => f.passages += 1,
            }
            lengths.push(words(answer(&p.example)));
            f.words += texts(&p.example).map(words).sum::<usize>();
            let (mut with_own, mut with_others) = (false, false);
            for (written, what, own) in self.details(&p.example) {
                if own {
                    there_still.insert(told(written));
                }
                with_own |= own;
                with_others |= !own;
                for (k, there) in Private::ALL.iter().zip(&mut kinds) {
                    *there |= !own && *k == what;
                }
            }
            f.with_own += usize::from(with_own);
            f.private += usize::from(with_others);
        }
        f.kinds = Private::ALL
            .into_iter()
            .zip(kinds)
            .filter_map(|(k, there)| there.then_some(k))
            .collect();
        let own = self.own.iter().filter(|(t, _)| there_still.contains(t));
        f.own = own.map(|(_, written)| written.clone()).collect();
        lengths.sort_unstable();
        f.usual_words = lengths.get(lengths.len() / 2).copied().unwrap_or(0);
        f.longest_words = lengths.last().copied().unwrap_or(0);
        f
    }

    /// The private details in an example: each as it is written, what it is,
    /// and whether it is probably the company's own.
    fn details<'b>(
        &'b self,
        e: &'b Example,
    ) -> impl Iterator<Item = (&'b str, Private, bool)> + 'b {
        texts(e).flat_map(move |t| {
            private(t).into_iter().filter_map(move |(at, what)| {
                let written = t.get(at)?;
                let same = told(written);
                Some((written, what, self.own.iter().any(|(own, _)| *own == same)))
            })
        })
    }

    /// Which pieces have what is looked for and go, or are changed, when it is
    /// put right.
    fn picked(&self, kind: Kind) -> Vec<bool> {
        match kind {
            Kind::Repeats => {
                let mut seen = HashSet::new();
                let pieces = self.pieces.iter().zip(&self.whole);
                pieces
                    .map(|(p, k)| !seen.insert(*k) && self.counts(p))
                    .collect()
            }
            Kind::Clashes => self.clashing(),
            Kind::Blank => self.blank(),
            Kind::Cut => self.cut(),
            Kind::Own | Kind::Private => {
                let own = kind == Kind::Own;
                let has = |p: &Piece<'_>| self.details(&p.example).any(|(.., o)| o == own);
                self.pieces.iter().map(has).collect()
            }
        }
    }

    /// Whether it is odd to have a piece twice.
    fn counts(&self, p: &Piece<'_>) -> bool {
        !self.plain || words(p.written) >= PARAGRAPH
    }

    /// The examples whose question has another answer that stays: the one
    /// most of them give, or of those the last.
    fn clashing(&self) -> Vec<bool> {
        let mut answers: HashMap<Key, HashMap<Key, (usize, usize)>> = HashMap::new();
        for (i, a) in self.asked.iter().enumerate() {
            if let Some(a) = a {
                let of = answers.entry(a.question).or_default();
                let (times, last) = of.entry(a.answer).or_default();
                (*times, *last) = (*times + 1, i);
            }
        }
        let stays: HashMap<Key, Key> = answers
            .into_iter()
            .filter_map(|(q, of)| Some((q, of.into_iter().max_by_key(|(_, n)| *n)?.0)))
            .collect();
        let goes = |a: &Asked| stays.get(&a.question) != Some(&a.answer);
        self.asked
            .iter()
            .map(|a| a.as_ref().is_some_and(goes))
            .collect()
    }

    /// The answers with nothing but signs in them, and, where most are long,
    /// those that only say there is none. A short one is most often right: a
    /// name, or a yes. Where more than one in twenty is like that, it is how
    /// they answer.
    fn blank(&self) -> Vec<bool> {
        let none = vec![false; self.pieces.len()];
        if self.plain || self.pieces.len() < FEW {
            return none;
        }
        let answers = self.pieces.iter().map(|p| answer(&p.example).trim());
        let mut lengths: Vec<usize> = answers.clone().map(letters).collect();
        lengths.sort_unstable();
        let usual = lengths.get(lengths.len() / 2).copied().unwrap_or(0);
        let blank = |a: &str| {
            let signs = |c: char| c.is_ascii_punctuation() || c.is_whitespace() || c == '…';
            letters(a) <= SIGNS && a.chars().all(signs) || usual >= USUAL && says_none(a)
        };
        let picked: Vec<bool> = answers.map(blank).collect();
        let n = picked.iter().filter(|&&p| p).count();
        if n * 20 > picked.len() {
            return none;
        }
        picked
    }

    /// The long answers that stop in the middle of a sentence. Where more than
    /// one in five does, they are parts of something longer.
    fn cut(&self) -> Vec<bool> {
        let long = |p: &Piece<'_>| !self.plain && letters(answer(&p.example).trim()) >= LONG;
        let (mut all, mut ended) = (0, 0);
        let stops = |p: &Piece<'_>| {
            if !long(p) {
                return false;
            }
            all += 1;
            let stops = stops(answer(&p.example));
            ended += usize::from(!stops);
            stops
        };
        let picked: Vec<bool> = self.pieces.iter().map(stops).collect();
        if all < FEW || ended * 5 < all * 4 {
            return vec![false; self.pieces.len()];
        }
        picked
    }

    /// The file with fixes made, and those with what each changed: the pieces
    /// it left out, or hid something in.
    pub fn fixed(&self, fixes: &[Fix]) -> Result<(Vec<u8>, Vec<Fix>)> {
        let mut done = Vec::with_capacity(fixes.len());
        for f in fixes {
            let Some(kind) = Kind::named(&f.kind) else {
                let why = format!("mimir doesn't know the fix {}", go_quote(&f.kind));
                return Err(bad_fix(&why));
            };
            if done.iter().any(|(k, _)| *k == kind) {
                return Err(bad_fix("that fix is there already"));
            }
            let mut f = f.clone();
            f.changed = 0;
            let hides = matches!(kind, Kind::Own | Kind::Private);
            if !f.column.is_empty() || !(hides || f.values.is_empty()) {
                return Err(bad_fix("fixing writing takes no column and no values"));
            }
            if hides && f.values.is_empty() {
                f.values = self.own.iter().map(|(_, w)| w.clone()).collect();
            }
            done.push((kind, f));
        }
        done.sort_by_key(|(kind, _)| *kind);
        let mut stays = vec![true; self.pieces.len()];
        for (kind, f) in &mut done {
            if matches!(kind, Kind::Own | Kind::Private) {
                continue;
            }
            for (stays, goes) in stays.iter_mut().zip(self.picked(*kind)) {
                f.changed += i64::from(*stays && goes);
                *stays &= !goes;
            }
        }
        let told_of = |kind: Kind| {
            let fix = done.iter().find(|(k, _)| *k == kind);
            fix.map(|(_, f)| f.values.iter().map(|v| told(v)).collect::<HashSet<_>>())
        };
        let (own, but) = (told_of(Kind::Own), told_of(Kind::Private));
        let (mut hid_own, mut hid) = (0, 0);
        let mut out = String::new();
        for (p, _) in self.pieces.iter().zip(&stays).filter(|(_, stays)| **stays) {
            let (mut here_own, mut here) = (false, false);
            let goes = |written: &str| {
                let same = told(written);
                if own.as_ref().is_some_and(|own| own.contains(&same)) {
                    here_own = true;
                    true
                } else if but.as_ref().is_some_and(|but| !but.contains(&same)) {
                    here = true;
                    true
                } else {
                    false
                }
            };
            let changed = match own.is_some() || but.is_some() {
                true => hidden(&p.example, goes),
                false => None,
            };
            hid_own += i64::from(here_own);
            hid += i64::from(here);
            if self.plain && !out.is_empty() {
                out.push('\n');
            }
            match changed {
                Some(Example::Passage(text)) if self.plain => out.push_str(&text),
                Some(e) => write_line(&mut out, &e),
                None => out.push_str(p.written),
            }
            out.push('\n');
        }
        if out.is_empty() {
            return Err(bad_fix("that would leave nothing to learn from"));
        }
        for (kind, f) in &mut done {
            match kind {
                Kind::Own => f.changed = hid_own,
                Kind::Private => f.changed = hid,
                _ => {}
            }
        }
        Ok((out.into_bytes(), done.into_iter().map(|(_, f)| f).collect()))
    }

    /// Some of the examples with what is looked for, or of all, and how many
    /// there are. Those with different answers to one question come together,
    /// and one that is there more often comes once.
    pub fn shown(&self, kind: Option<Kind>, offset: usize, limit: usize) -> (Vec<Shown>, usize) {
        let mut order: Vec<usize> = (0..self.pieces.len()).collect();
        let mut times = HashMap::new();
        let mut goes = Vec::new();
        match kind {
            None => {}
            Some(kind @ (Kind::Repeats | Kind::Clashes)) => {
                goes = self.picked(kind);
                let mut first = HashMap::new();
                for (i, k) in self.whole.iter().enumerate() {
                    *times.entry(*k).or_insert(0) += 1;
                    first.entry(*k).or_insert(i);
                }
                let is_first = |i: &usize| {
                    let k = self.whole.get(*i);
                    k.and_then(|k| first.get(k)) == Some(i)
                };
                order.retain(is_first);
                if kind == Kind::Repeats {
                    let often = |i: &usize| {
                        let k = self.whole.get(*i);
                        k.and_then(|k| times.get(k)).is_some_and(|n| *n > 1)
                            && self.pieces.get(*i).is_some_and(|p| self.counts(p))
                    };
                    order.retain(often);
                } else {
                    order = self.together(&goes, &order);
                }
            }
            Some(kind) => {
                let picked = self.picked(kind);
                order.retain(|i| picked.get(*i) == Some(&true));
            }
        }
        let total = order.len();
        let page = order.into_iter().skip(offset).take(limit);
        let shown = page.filter_map(|i| {
            let (p, k) = (self.pieces.get(i)?, self.whole.get(i)?);
            Some(Shown {
                times: times.get(k).copied().unwrap_or(1),
                stays: match kind {
                    Some(Kind::Clashes) => goes.get(i) == Some(&false),
                    Some(Kind::Blank | Kind::Cut) => false,
                    _ => true,
                },
                ..self.show(p, kind)
            })
        });
        (shown.collect(), total)
    }

    /// The examples among these whose question has several answers, those of
    /// one question after each other.
    fn together(&self, goes: &[bool], among: &[usize]) -> Vec<usize> {
        let question = |i: usize| Some(self.asked.get(i)?.as_ref()?.question);
        let several: HashSet<Key> = (0..goes.len())
            .filter(|&i| goes.get(i) == Some(&true))
            .filter_map(question)
            .collect();
        let mut place = HashMap::new();
        let mut groups: Vec<Vec<usize>> = Vec::new();
        for &i in among {
            let Some(q) = question(i).filter(|q| several.contains(q)) else {
                continue;
            };
            let at = *place.entry(q).or_insert(groups.len());
            match groups.get_mut(at) {
                Some(group) => group.push(i),
                None => groups.push(vec![i]),
            }
        }
        groups.concat()
    }

    fn show(&self, p: &Piece<'_>, kind: Option<Kind>) -> Shown {
        let mut s = Shown {
            place: p.place,
            ..Shown::default()
        };
        let own = kind == Some(Kind::Own);
        if own || kind == Some(Kind::Private) {
            let of = self.details(&p.example).filter(|(.., o)| *o == own);
            for (written, ..) in of {
                if !s.details.iter().any(|d| d == written) {
                    s.details.push(written.to_owned());
                }
            }
        }
        let (question, answer) = match &p.example {
            Example::Chat(m) => {
                let at = last_answer(m);
                let asked = m.get(..at).unwrap_or_default();
                let q = asked.iter().rposition(|m| m.role == USER);
                let before = asked.get(..q.unwrap_or(0)).unwrap_or_default();
                s.before = before.iter().filter(|m| m.role != SYSTEM).count();
                let q = q.and_then(|q| asked.get(q));
                (q.map_or("", |q| &q.content), answer(&p.example))
            }
            Example::Completion { prompt, completion } => (prompt.as_str(), completion.as_str()),
            Example::Passage(text) => ("", text.as_str()),
        };
        let about = |text: &str| s.details.iter().find_map(|d| text.find(d.as_str()));
        s.question = excerpt(question, about(question).unwrap_or(0));
        s.answer = excerpt(
            answer,
            match kind {
                Some(Kind::Cut) => answer.len(),
                _ => about(answer).unwrap_or(0),
            },
        );
        s
    }
}

/// An error about a fix, as [`mimir_data::cleanup::check`] gives them.
fn bad_fix(why: &str) -> Error {
    Error::Table(format!("{ERR_BAD}: {why}"))
}

fn letters(s: &str) -> usize {
    s.chars().count()
}

/// Where the last answer of a chat is.
fn last_answer(m: &[Message]) -> usize {
    let is = |m: &Message| m.role == ASSISTANT && !m.content.trim().is_empty();
    m.iter().rposition(is).unwrap_or(0)
}

/// What a model learns to write last: a chat's last answer, a completion, or
/// all of a passage.
fn answer(e: &Example) -> &str {
    match e {
        Example::Chat(m) => m.get(last_answer(m)).map_or("", |m| &m.content),
        Example::Completion { completion, .. } => completion,
        Example::Passage(text) => text,
    }
}

/// Every text of an example.
fn texts(e: &Example) -> impl Iterator<Item = &str> {
    let (messages, others): (&[Message], [&str; 2]) = match e {
        Example::Chat(m) => (m, ["", ""]),
        Example::Completion { prompt, completion } => (&[], [prompt, completion]),
        Example::Passage(text) => (&[], [text, ""]),
    };
    let messages = messages.iter().map(|m| m.content.as_str());
    messages.chain(others.into_iter().filter(|t| !t.is_empty()))
}

/// What a text is told by; its own letters where it has nothing but marks.
fn told_by(text: &str) -> String {
    let k = key(text);
    match k.is_empty() {
        true => text.trim().to_owned(),
        false => k,
    }
}

/// What a chat's messages are told by, who wrote each before it.
fn said(m: &[Message]) -> Vec<String> {
    let of = |m: &Message| [m.role.clone(), told_by(&m.content)];
    m.iter().flat_map(of).collect()
}

fn whole(keys: &mut Keys, e: &Example) -> Key {
    let parts = match e {
        Example::Chat(m) => said(m),
        Example::Completion { prompt, completion } => vec![told_by(prompt), told_by(completion)],
        Example::Passage(text) => vec![told_by(text)],
    };
    keys.of(parts.iter().map(String::as_str))
}

/// What an example asks, with all that was said before, and its answer. None
/// for a passage, or when nothing is asked.
fn asked(keys: &mut Keys, e: &Example) -> Option<Asked> {
    let question = match e {
        Example::Chat(m) => {
            let before = m.get(..last_answer(m))?;
            let asks = |m: &Message| m.role == USER && !m.content.trim().is_empty();
            before.iter().any(asks).then(|| said(before))?
        }
        Example::Completion { prompt, .. } if !prompt.trim().is_empty() => vec![told_by(prompt)],
        _ => return None,
    };
    Some(Asked {
        question: keys.of(question.iter().map(String::as_str)),
        answer: keys.of(std::iter::once(told_by(answer(e)).as_str())),
    })
}

/// What a private detail is told by, however it is written: the letters and
/// digits of an email address, the digits of a number.
fn told(detail: &str) -> String {
    match detail.contains('@') {
        true => detail.to_lowercase(),
        false => detail.chars().filter(char::is_ascii_digit).collect(),
    }
}

/// The private details that the answers of at least five pieces have: a shop's
/// own number is in many of its answers, a customer's in few. Of one that those
/// who ask gave too it takes more of them, one in two thousand. Each as it is
/// told and as it is written first, the most common first.
fn own(pieces: &[Piece<'_>]) -> Vec<(String, String)> {
    #[derive(Default)]
    struct Said {
        answers: usize,
        last: Option<usize>,
        asked: bool,
        written: String,
    }
    let mut found: HashMap<String, Said> = HashMap::new();
    for (i, p) in pieces.iter().enumerate() {
        let a = answer(&p.example);
        for t in texts(&p.example) {
            for (at, _) in private(t) {
                let written = t.get(at).unwrap_or_default();
                let s = found.entry(told(written)).or_default();
                if !std::ptr::eq(a, t) {
                    s.asked = true;
                } else if s.last != Some(i) {
                    (s.answers, s.last) = (s.answers + 1, Some(i));
                }
                if s.written.is_empty() {
                    s.written = written.to_owned();
                }
            }
        }
    }
    let many = (pieces.len() / 2000).max(5);
    let is = |s: &Said| s.answers >= if s.asked { many } else { 5 };
    let mut own: Vec<(String, Said)> = found.into_iter().filter(|(_, s)| is(s)).collect();
    own.sort_by(|(a, s), (b, t)| t.answers.cmp(&s.answers).then_with(|| a.cmp(b)));
    own.truncate(MOST_OWN);
    own.into_iter().map(|(told, s)| (told, s.written)).collect()
}

/// Whether an answer only says that there is none.
fn says_none(a: &str) -> bool {
    const NONE: [&str; 14] = [
        "n/a",
        "na",
        "none",
        "null",
        "nil",
        "nan",
        "undefined",
        "todo",
        "tbd",
        "test",
        "empty",
        "no answer",
        "tidak ada",
        "kosong",
    ];
    NONE.contains(&key(a).as_str())
}

/// Words that hardly any sentence ends with, in English and Indonesian.
const GO_ON: [&str; 50] = [
    "a", "an", "the", "and", "or", "but", "nor", "of", "to", "in", "at", "by", "for", "from",
    "with", "into", "onto", "upon", "as", "than", "because", "although", "while", "whereas",
    "which", "whose", "if", "unless", "until", "my", "your", "our", "their", "its", "very", "dan",
    "atau", "tetapi", "yang", "di", "ke", "dari", "untuk", "dengan", "pada", "karena", "adalah",
    "sebagai", "sehingga", "oleh",
];

/// Whether a long answer stops in the middle of a sentence or of some code. One
/// without a full stop needn't: many people leave the last one out.
fn stops(a: &str) -> bool {
    let a = a.trim_end();
    if a.matches("```").count() % 2 == 1 {
        return true;
    }
    let line = a.lines().next_back().unwrap_or_default();
    let word = line.split_whitespace().next_back().unwrap_or_default();
    // "Kind regards," and "- The Who" are all there.
    words(line) > 4 && (a.ends_with([',', '(']) || GO_ON.contains(&word.to_lowercase().as_str()))
}

/// An example with some of its private details hidden, None when it has none
/// of those.
fn hidden(e: &Example, mut goes: impl FnMut(&str) -> bool) -> Option<Example> {
    let mut changed = false;
    let mut of = |text: &str| {
        let mut found = private(text);
        found.retain(|(at, _)| text.get(at.clone()).is_some_and(&mut goes));
        changed |= !found.is_empty();
        hide(text, &found)
    };
    let e = match e {
        Example::Chat(m) => {
            let hid = m.iter().map(|m| Message {
                role: m.role.clone(),
                content: of(&m.content),
            });
            Example::Chat(hid.collect())
        }
        Example::Completion { prompt, completion } => Example::Completion {
            prompt: of(prompt),
            completion: of(completion),
        },
        Example::Passage(text) => Example::Passage(of(text)),
    };
    changed.then_some(e)
}

/// Writes an example as its line of a file.
fn write_line(out: &mut String, e: &Example) {
    let mut fields = |fields: &[(&str, &str)]| {
        for (n, (name, text)) in fields.iter().enumerate() {
            out.push(if n == 0 { '{' } else { ',' });
            quote(out, name);
            out.push(':');
            quote(out, text);
        }
        out.push('}');
    };
    match e {
        Example::Completion { prompt, completion } => {
            fields(&[("prompt", prompt), ("completion", completion)]);
        }
        Example::Passage(text) => fields(&[("text", text)]),
        Example::Chat(m) => {
            let mut all = String::from("{\"messages\":[");
            for (n, m) in m.iter().enumerate() {
                if n > 0 {
                    all.push(',');
                }
                all.push_str("{\"role\":");
                quote(&mut all, &m.role);
                all.push_str(",\"content\":");
                quote(&mut all, &m.content);
                all.push('}');
            }
            out.push_str(&all);
            out.push_str("]}");
        }
    }
}

/// So many letters of a text around a place in it, with … where there is more.
fn excerpt(text: &str, around: usize) -> String {
    let all = letters(text);
    if all <= EXCERPT {
        return text.to_owned();
    }
    let at = letters(text.get(..around).unwrap_or_default());
    // Most of it comes after the place, unless it ends before.
    let from = at.saturating_sub(EXCERPT / 4).min(all - EXCERPT);
    let mut out = String::new();
    if from > 0 {
        out.push('…');
    }
    out.extend(text.chars().skip(from).take(EXCERPT));
    if from + EXCERPT < all {
        out.push('…');
    }
    out
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn asks(q: &str, a: &str) -> String {
        let mut out = String::new();
        let (prompt, completion) = (q.to_owned(), a.to_owned());
        write_line(&mut out, &Example::Completion { prompt, completion });
        out
    }

    fn fix(kind: &str) -> Fix {
        Fix {
            kind: kind.into(),
            ..Fix::default()
        }
    }

    /// The file with fixes made, as its lines, and what each changed.
    fn fixed(file: &str, kinds: &[&str]) -> (Vec<String>, Vec<i64>) {
        let fixes: Vec<Fix> = kinds.iter().map(|k| fix(k)).collect();
        let proof = Proof::read(file.as_bytes()).unwrap();
        let (b, done) = proof.fixed(&fixes).unwrap();
        let text = String::from_utf8(b).unwrap();
        // What comes of it can be read again.
        Proof::read(text.as_bytes()).unwrap();
        let lines = text.lines().map(str::to_owned).collect();
        (lines, done.iter().map(|f| f.changed).collect())
    }

    /// Twenty questions with long answers that end well.
    fn usual() -> Vec<String> {
        let long = "You can send it back within thirty days of buying it, in the box it came in, and we pay for it.";
        let one = |i| {
            asks(
                &format!("Question {i}?"),
                &format!("{long} That is rule {i}."),
            )
        };
        (0..40).map(one).collect()
    }

    #[test]
    fn the_same_example_stays_once() {
        let file = [
            asks("Are you open?", "Yes, all day."),
            asks("are you  OPEN", "yes, all day!"),
            asks("Are you open?", "No."),
            r#"{"text": "Yes, all day."}"#.to_owned(),
            r#" {"text": "Yes, all day."} "#.to_owned(),
        ];
        let text = file.join("\n\n");
        let proof = Proof::read(text.as_bytes()).unwrap();
        let f = proof.found();
        assert_eq!((f.pieces, f.prompts, f.passages), (5, 3, 2));
        assert_eq!((f.repeats, f.clashes, f.clashing), (2, 1, 1));
        let (shown, total) = proof.shown(Some(Kind::Repeats), 0, 9);
        assert_eq!(total, 2);
        let of: Vec<_> = shown.iter().map(|s| (s.place, s.times, s.stays)).collect();
        assert_eq!(of, [(1, 2, true), (7, 2, true)]);
        let [a, _, c, d, _] = &file;
        let (lines, changed) = fixed(&text, &["repeats"]);
        assert_eq!(
            (lines, changed),
            (vec![a.clone(), c.clone(), d.clone()], vec![2])
        );
    }

    #[test]
    fn a_question_keeps_the_answer_most_give_or_else_the_last() {
        let chat = |before: &str, a: &str| {
            format!(
                r#"{{"messages":[{before}{{"role":"user","content":"And now?"}},{{"role":"assistant","content":"{a}"}}]}}"#
            )
        };
        let earlier = r#"{"role":"user","content":"Hi"},{"role":"assistant","content":"Hello"},"#;
        let file = [
            asks("Price?", "Ten"),
            asks("Price?", "Ten."),
            asks("Price?", "Twelve"),
            chat("", "Left"),
            chat("", "Right"),
            // Another question, for more was said before it.
            chat(earlier, "Up"),
            asks("", "One"),
            asks("", "Two"),
        ];
        let text = file.join("\n");
        let proof = Proof::read(text.as_bytes()).unwrap();
        let f = proof.found();
        assert_eq!((f.clashes, f.clashing, f.repeats), (2, 2, 1));
        let (shown, total) = proof.shown(Some(Kind::Clashes), 0, 9);
        let of: Vec<_> = shown
            .iter()
            .map(|s| (s.answer.as_str(), s.times, s.stays))
            .collect();
        assert_eq!(
            of,
            [
                ("Ten", 2, true),
                ("Twelve", 1, false),
                ("Left", 1, false),
                ("Right", 1, true)
            ]
        );
        assert_eq!(total, 4);
        let (page, _) = proof.shown(Some(Kind::Clashes), 2, 1);
        assert_eq!(page.len(), 1);
        let (all, _) = proof.shown(None, 5, 1);
        assert_eq!(all[0].before, 2);
        assert_eq!((all[0].question.as_str(), all[0].place), ("And now?", 6));
        let (lines, changed) = fixed(&text, &["repeats", "clashes"]);
        assert_eq!(
            changed,
            [2, 1],
            "answers are picked first, then counted once"
        );
        let [a, .., d, e, f, g, h] = &file;
        assert_ne!(lines[1], *d);
        assert_eq!(lines, [a, e, f, g, h].map(Clone::clone));
    }

    #[test]
    fn answers_with_nothing_in_them_go() {
        let mut file = usual();
        file.push(asks("And this?", "N/A"));
        file.push(asks("And that?", " - "));
        file.push(asks("Is it?", "Yes."));
        let (lines, changed) = fixed(&file.join("\n"), &["blank"]);
        assert_eq!((lines.len(), changed), (41, vec![2]));
        // Where many are like that, it is how they answer.
        file.extend((0..9).map(|i| asks(&format!("Who is {i}?"), "None.")));
        assert_eq!(
            Proof::read(file.join("\n").as_bytes())
                .unwrap()
                .found()
                .blank,
            0
        );
        // Labels are short, and a smile is an answer.
        let mut file: Vec<String> = (0..40)
            .map(|i| asks(&format!("Text {i}"), "good"))
            .collect();
        file.push(asks("Bye", "👋"));
        file.push(asks("Text", "-"));
        let text = file.join("\n");
        let proof = Proof::read(text.as_bytes()).unwrap();
        let (shown, _) = proof.shown(Some(Kind::Blank), 0, 9);
        let answers: Vec<&str> = shown.iter().map(|s| s.answer.as_str()).collect();
        assert_eq!(answers, ["-"]);
    }

    #[test]
    fn answers_that_stop_halfway_go() {
        let mut file = usual();
        let start =
            "First open the settings of the app, then look for the part about your account and";
        let cut = [
            asks("How?", &format!("{start} scroll down and press the")),
            asks(
                "Code?",
                &format!("{start} run it:\n```\nlet x = 1;\nlet y = "),
            ),
        ];
        let whole = [
            asks("Who?", &format!("{start} there it is.\n\nKind regards,")),
            asks("Which?", &format!("{start} pick one:\n- the first of the two that you can see there\n- the second of the two that you can see")),
            asks("Where?", &format!("{start} go to https://example.com/settings/account")),
            asks("What?", &format!("{start} run it:\n```\nlet x = 1;\n```")),
        ];
        file.extend(cut.iter().chain(&whole).cloned());
        let text = file.join("\n");
        let proof = Proof::read(text.as_bytes()).unwrap();
        let (shown, total) = proof.shown(Some(Kind::Cut), 0, 9);
        let places: Vec<usize> = shown.iter().map(|s| s.place).collect();
        assert_eq!((places, total), (vec![41, 42], 2));
        // Where many do, they are parts of something longer.
        let file: Vec<String> = (0..40)
            .map(|i| asks(&format!("{i}"), &format!("{start} {i} and")))
            .collect();
        assert_eq!(
            Proof::read(file.join("\n").as_bytes()).unwrap().found().cut,
            0
        );
    }

    #[test]
    fn private_details_are_hidden_but_for_the_companys_own() {
        let mut file = usual();
        for i in 0..6 {
            file.push(asks(
                &format!("Call {i}?"),
                "On (021) 555-1234, or write to Help@shop.co.",
            ));
        }
        file.push(asks(
            "I'm at 0812-3456-7890",
            "Thanks! We are at 021 555 1234.",
        ));
        file.push(r#"{"messages":[{"role":"user","content":"I'm \"Ana\"\n\tana@mail.com"},{"role":"assistant","content":"Hi"}],"id":7}"#.into());
        let text = file.join("\n");
        let proof = Proof::read(text.as_bytes()).unwrap();
        let f = proof.found();
        assert_eq!((f.private, f.with_own), (2, 7));
        assert_eq!(f.kinds, [Private::Email, Private::Phone]);
        assert_eq!(f.own, ["(021) 555-1234", "Help@shop.co"]);
        let (shown, _) = proof.shown(Some(Kind::Private), 0, 9);
        let details: Vec<_> = shown.iter().flat_map(|s| s.details.clone()).collect();
        assert_eq!(details, ["0812-3456-7890", "ana@mail.com"]);

        let (b, done) = proof.fixed(&[fix("private")]).unwrap();
        let b = String::from_utf8(b).unwrap();
        let lines: Vec<&str> = b.lines().collect();
        assert_eq!(lines[45], file[45]);
        assert_eq!(
            lines[46],
            asks("I'm at [phone]", "Thanks! We are at 021 555 1234.")
        );
        assert_eq!(
            lines[47],
            r#"{"messages":[{"role":"user","content":"I'm \"Ana\"\n\t[email]"},{"role":"assistant","content":"Hi"}]}"#
        );
        assert_eq!((done[0].changed, &done[0].values), (2, &f.own));
        // Those stay the company's own when a file has them less often.
        let (few, _) = Proof::read(file[46].as_bytes())
            .unwrap()
            .fixed(&done)
            .unwrap();
        assert_eq!(few, format!("{}\n", lines[46]).into_bytes());

        let (b, done) = proof.fixed(&[fix("private"), fix("own")]).unwrap();
        let left = Proof::read(&b).unwrap().found();
        assert_eq!((left.private, left.with_own), (0, 0));

        // They stay its own where fixes left out some that had them.
        let fewer = file[40..44].join("\n");
        let f = Proof::read(fewer.as_bytes()).unwrap().found();
        assert_eq!((f.private, f.with_own), (4, 0));
        for fixes in [&[][..], &done] {
            let p = Proof::read(fewer.as_bytes()).unwrap();
            let f = p.made_of(text.as_bytes(), fixes).unwrap().found();
            assert_eq!((f.private, f.with_own, f.own.len()), (0, 4, 2));
        }
        let of: Vec<_> = done.iter().map(|f| (f.kind.as_str(), f.changed)).collect();
        assert_eq!(of, [("own", 7), ("private", 2)]);
    }

    #[test]
    fn plain_text_is_looked_through_by_paragraph() {
        let p = "We only answer letters on working days, and never on a Sunday.";
        let text = format!("\u{feff}# Hours\r\n\r\n{p}\r\nReally.\n\n# Hours\n\n{p}\nReally.\n\nAna: 0812-3456-7890\n");
        let proof = Proof::read(text.as_bytes()).unwrap();
        assert!(proof.plain);
        let f = proof.found();
        assert_eq!(
            (f.pieces, f.repeats, f.private, f.blank, f.cut),
            (5, 1, 1, 0, 0)
        );
        let (b, _) = proof.fixed(&[fix("repeats"), fix("private")]).unwrap();
        let want = format!("# Hours\n\n{p}\r\nReally.\n\n# Hours\n\nAna: [phone]\n");
        assert_eq!(String::from_utf8(b).unwrap(), want);
    }

    #[test]
    fn what_cannot_be_fixed_is_said() {
        let text = asks("a", "-");
        let proof = Proof::read(text.as_bytes()).unwrap();
        let why = |f: &[Fix]| proof.fixed(f).unwrap_err().to_string();
        assert!(why(&[fix("drop")]).contains("mimir doesn't know the fix \"drop\""));
        assert!(why(&[fix("cut"), fix("cut")]).contains("there already"));
        let mut f = fix("cut");
        f.column = "a".into();
        assert!(why(&[f]).contains("takes no column"));
        let (same, done) = proof.fixed(&[fix("cut")]).unwrap();
        assert_eq!(
            (same, done[0].changed),
            (format!("{text}\n").into_bytes(), 0)
        );
    }

    #[test]
    fn a_long_text_is_shown_around_what_was_found() {
        let text = format!("{} 0812-3456-7890 {}", "é ".repeat(3000), "b ".repeat(3000));
        let file = asks("Who?", &text);
        let proof = Proof::read(file.as_bytes()).unwrap();
        let (shown, _) = proof.shown(Some(Kind::Private), 0, 1);
        let a = &shown[0].answer;
        assert!(a.starts_with('…') && a.ends_with('…') && a.contains("0812-3456-7890"));
        assert_eq!(letters(a), EXCERPT + 2);
        let (shown, _) = proof.shown(None, 0, 1);
        assert!(shown[0].answer.starts_with("é é"));
    }
}
