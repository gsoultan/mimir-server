// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Pull details: pieces pulled out of a text, like an order number, an email
//! address or an amount in a message.
//!
//! Each detail has a column that holds it as the text writes it, or
//! nothing when the text doesn't. It learns the ways each is written, A-9
//! for INV-20391, and which words around a stretch of that shape mark it,
//! like Order # or Total:. The model is all in its file's shape, and
//! answers through [`Details::pull`] rather than as a [`Module`].

mod learning;
mod shapes;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write;
use std::sync::Arc;

use mimir_data::gorand::{Pcg, Rand};
use mimir_data::schema::{count_words, go_lower, word_char, Column, TEXT};
use mimir_data::text::go_quote;
use serde::{Deserialize, Serialize, Serializer};

use self::learning::{chances, learn, Clues, Text};
use self::shapes::{exact, loose, Pattern};
use super::cells::table_error;
use super::recommend::{cell, no_column};
use crate::error::{Error, Result};
use crate::learner::{go_on, ByCells, Cells, How, Keeps, Learned, Learner, Makes, Watch};
use crate::module::{questions, Module};
use crate::tensors::Tensors;

/// The most details beside the first.
const MOST_ALSO: usize = 8;
/// The fewest rows whose text holds each detail.
const FEWEST_EACH: usize = 20;
/// The most shapes a detail is looked for in.
const MOST_SHAPES: usize = 12;
/// How many characters of a text are read.
const READ: usize = 4000;

/// All a model that pulls details out of text knows: the column of text it
/// reads, and for each detail what it looks like and the words around it.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Details {
    /// The column of text.
    pub text: String,
    fields: Vec<Field>,
}

/// What one detail looks like.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Field {
    name: String,
    /// The ways its values are written, the commonest first: w for each
    /// word, a space for each run of spaces and any other character as
    /// itself, so INV-20391 is w-w. The exact way is one of its clues.
    shapes: Vec<String>,
    /// What is around a stretch of text, like the word before it or its
    /// shape, each with how much it says the stretch is the detail.
    #[serde(serialize_with = "in_order")]
    clues: HashMap<String, f64>,
    /// How much nothing in the text is.
    none: f64,
    #[serde(skip)]
    patterns: Vec<Pattern>,
}

/// Writes clues by name, so that a model is kept the same way every time.
fn in_order<S: Serializer>(
    clues: &HashMap<String, f64>,
    s: S,
) -> std::result::Result<S::Ok, S::Error> {
    s.collect_map(clues.iter().collect::<BTreeMap<_, _>>())
}

/// One detail pulled out of a text.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Detail {
    pub label: String,
    /// The detail as the text writes it; empty when the text doesn't hold
    /// it.
    pub text: String,
    /// Where it is, counted in characters from the text's start; the end
    /// is one past the last.
    pub start: usize,
    pub end: usize,
    /// How sure the model is of this answer, a stretch or none: 0 to 1.
    pub chance: f64,
}

impl Details {
    /// Reads the model a `.mim` file holds.
    pub fn read(file: &[u8]) -> Result<Details> {
        let t = Tensors::read(file)?;
        Details::parse(t.shape().unwrap_or_default())
    }

    /// Reads a model as its file's shape keeps it.
    fn parse(shape: &str) -> Result<Details> {
        let mut d: Details = serde_json::from_str(shape)
            .map_err(|e| Error::Weights(format!("a details model's shape: {e}")))?;
        if d.text.is_empty() || d.fields.is_empty() {
            return Err(Error::Weights(
                "a details model's shape names no text or no detail".into(),
            ));
        }
        d.fields.iter_mut().for_each(Field::ready);
        Ok(d)
    }

    /// What the details are called, in order.
    pub fn labels(&self) -> impl Iterator<Item = &str> {
        self.fields.iter().map(|f| f.name.as_str())
    }

    /// Finds each detail in text.
    pub fn pull(&self, text: &str) -> Vec<Detail> {
        let page = Page::of(text);
        let mut clue = String::new();
        self.fields
            .iter()
            .map(|f| f.pull(&page, &mut clue))
            .collect()
    }
}

/// Nothing, as long as there are details: [`Details::pull`] answers.
struct Puller {
    width: usize,
    details: usize,
}

impl Module for Puller {
    fn width(&self) -> usize {
        self.width
    }

    fn answers(&self) -> usize {
        self.details
    }

    fn run(&self, rows: &[f32], out: &mut [f32]) -> Result<()> {
        questions(self.width, rows)?;
        out.fill(0.0);
        Ok(())
    }
}

fn open(shape: &str, _: &Tensors) -> Result<Arc<dyn Module>> {
    let d = Details::parse(shape)?;
    Ok(Arc::new(Puller {
        width: text_column(&d.text).width(),
        details: d.fields.len(),
    }))
}

fn text_column(name: &str) -> Column {
    Column {
        name: name.to_owned(),
        kind: TEXT.into(),
        ..Column::default()
    }
}

/// A stretch of a text, in bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct Span {
    start: usize,
    end: usize,
}

/// A text with where its words are.
struct Page<'a> {
    text: &'a str,
    words: Vec<Span>,
}

/// The part of a text that is read.
fn start(text: &str) -> &str {
    let end = text.char_indices().nth(READ).map_or(text.len(), |(i, _)| i);
    text.get(..end).unwrap_or(text)
}

impl<'a> Page<'a> {
    /// Reads the first characters of text.
    fn of(text: &'a str) -> Page<'a> {
        let text = start(text);
        let mut words = Vec::new();
        let mut from = None;
        for (i, c) in text.char_indices() {
            match (word_char(c), from) {
                (true, None) => from = Some(i),
                (false, Some(start)) => {
                    words.push(Span { start, end: i });
                    from = None;
                }
                _ => {}
            }
        }
        words.extend(from.map(|start| Span {
            start,
            end: text.len(),
        }));
        Page { text, words }
    }

    fn at(&self, s: Span) -> &'a str {
        self.text.get(s.start..s.end).unwrap_or_default()
    }

    fn before(&self, at: usize) -> &'a str {
        self.text.get(..at).unwrap_or_default()
    }

    fn from(&self, at: usize) -> &'a str {
        self.text.get(at..).unwrap_or_default()
    }

    /// Finds v, ignoring case, where it starts and ends a word; the first
    /// such place.
    fn find(&self, v: &str) -> Option<Span> {
        let (lower, wanted) = (go_lower(self.text), go_lower(v));
        let same = lower.len() == self.text.len() && wanted.len() == v.len();
        // When lowering changed the length, look for it as written.
        let (text, wanted) = if same {
            (lower.as_str(), wanted.as_str())
        } else {
            (self.text, v)
        };
        let part = |c: Option<char>| c.is_some_and(word_char);
        let (first, last) = (part(v.chars().next()), part(v.chars().next_back()));
        let mut from = 0;
        while let Some(i) = text.get(from..).and_then(|rest| rest.find(wanted)) {
            let start = from + i;
            let end = start + wanted.len();
            let cut_before = first && part(self.before(start).chars().next_back());
            let cut_after = last && part(self.from(end).chars().next());
            // Both only hold where the text's own characters part too.
            let whole = self.text.is_char_boundary(start) && self.text.is_char_boundary(end);
            if whole && !cut_before && !cut_after {
                return Some(Span { start, end });
            }
            from = start + text.get(start..)?.chars().next()?.len_utf8();
        }
        None
    }

    /// Tells each clue of what is around the stretch s, of a shape: the
    /// two words before it and the one after, the sign right before it,
    /// where in the text it is and its first word. Each is written to
    /// clue, which saves making room for every one.
    fn clues(&self, s: Span, shape: &str, clue: &mut String, mut tell: impl FnMut(&str)) {
        let mut say = |name: &str, write: &dyn Fn(&mut String)| {
            clue.clear();
            clue.push_str(name);
            write(clue);
            tell(clue);
        };
        let own = self.at(s);
        say("loose=", &|c| c.push_str(shape));
        say("shape=", &|c| exact(own, c));
        let lower = |w: Option<&Span>| go_lower(w.map_or("", |w| self.at(*w)));
        let earlier = self.words.partition_point(|w| w.end <= s.start);
        let word = |back: usize| earlier.checked_sub(back).and_then(|i| self.words.get(i));
        let last = lower(word(1));
        say("before=", &|c| c.push_str(&last));
        if let Some(w) = word(2) {
            let other = lower(Some(w));
            say("before2=", &|c| c.push_str(&other));
            say("before12=", &|c| {
                c.push_str(&other);
                c.push(' ');
                c.push_str(&last);
            });
        }
        let later = self.words.partition_point(|w| w.start < s.end);
        let next = lower(self.words.get(later));
        say("after=", &|c| c.push_str(&next));
        say("sign=", &|c| self.sign(s.start, c));
        let place = (4 * s.start / self.text.len().max(1)).min(3);
        say("at=", &|c| {
            // Writing to a String can't fail.
            let _ = write!(c, "{place}");
        });
        let mut words = own.split(|c| !word_char(c)).filter(|w| !w.is_empty());
        if let (Some(first), Some(_)) = (words.next(), words.next()) {
            say("starts=", &|c| c.push_str(&go_lower(first)));
        }
    }

    /// Writes the sign before the place at, past spaces, as in "Order #"
    /// and "Email:".
    fn sign(&self, at: usize, out: &mut String) {
        let all = self.before(at);
        let before = all.trim_end();
        let between = all.get(before.len()..).unwrap_or_default();
        match before.chars().next_back() {
            None => out.push_str("line"),
            Some(_) if between.contains('\n') => out.push_str("line"),
            Some(c) if word_char(c) => out.push_str("none"),
            Some(c) => out.push(c),
        }
    }
}

impl Field {
    /// Gets the shapes ready to be looked for.
    fn ready(&mut self) {
        self.patterns = self.shapes.iter().map(|s| Pattern::of(s)).collect();
    }

    /// The stretches of a page, starting at a word or the sign before it,
    /// that have one of the shapes and end where a word does, each the
    /// longest of its shape from where it starts, with that shape's place.
    fn stretches(&self, page: &Page<'_>) -> Vec<(Span, usize)> {
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        for word in &page.words {
            // A shape may start with a sign before the word: #, $ or +.
            let sign = page.before(word.start).chars().next_back();
            let sign = sign.filter(|c| !c.is_whitespace() && !word_char(*c));
            let signed = sign.map(|c| word.start - c.len_utf8());
            for start in [Some(word.start), signed].into_iter().flatten() {
                for (p, pattern) in self.patterns.iter().enumerate() {
                    let Some(length) = pattern.end(page.from(start)) else {
                        continue;
                    };
                    let end = start + length;
                    if page.from(end).chars().next().is_some_and(word_char) {
                        continue; // it would cut a word in two
                    }
                    let s = Span { start, end };
                    if seen.insert(s) {
                        out.push((s, p));
                    }
                }
            }
        }
        out
    }

    /// Tells the clues of each of a page's stretches, by its place among
    /// them.
    fn clues(
        &self,
        page: &Page<'_>,
        stretches: &[(Span, usize)],
        clue: &mut String,
        mut tell: impl FnMut(usize, &str),
    ) {
        let mut had = vec![false; self.shapes.len()];
        for (i, (s, p)) in stretches.iter().enumerate() {
            let shape = self.shapes.get(*p).map_or("", String::as_str);
            page.clues(*s, shape, clue, |c| tell(i, c));
            let Some(had) = had.get_mut(*p).filter(|had| !**had) else {
                continue;
            };
            *had = true;
            clue.clear();
            clue.push_str("first=");
            clue.push_str(shape);
            tell(i, clue);
        }
    }

    /// Finds the detail in a page.
    fn pull(&self, page: &Page<'_>, clue: &mut String) -> Detail {
        let stretches = self.stretches(page);
        let mut scores = vec![0.0; stretches.len()];
        self.clues(page, &stretches, clue, |i, c| {
            if let Some(s) = scores.get_mut(i) {
                *s += self.clues.get(c).copied().unwrap_or(0.0);
            }
        });
        let (best, none) = chances(&mut scores, self.none);
        let mut d = Detail {
            label: self.name.clone(),
            chance: none,
            ..Detail::default()
        };
        if let Some((i, (s, _))) = best.and_then(|i| Some((i, stretches.get(i)?))) {
            d.text = page.at(*s).to_owned();
            d.start = page.before(s.start).chars().count();
            d.end = d.start + d.text.chars().count();
            d.chance = scores.get(i).copied().unwrap_or(0.0);
        }
        d
    }

    /// A field that looks for the ways the values at these places are
    /// written. The rare ways, under one value in 50, are left out, but at
    /// least the commonest few are kept.
    fn looking_for(name: &str, pages: &[Page<'_>], at: &[Option<Span>]) -> Field {
        let mut count: HashMap<String, usize> = HashMap::new();
        let mut found = 0;
        for (page, s) in pages.iter().zip(at) {
            if let Some(s) = s {
                *count.entry(loose(page.at(*s))).or_default() += 1;
                found += 1;
            }
        }
        let mut shapes: Vec<(String, usize)> = count.into_iter().collect();
        shapes.sort_unstable_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        while shapes.len() > 3 && shapes.last().is_some_and(|(_, n)| n * 50 < found) {
            shapes.pop();
        }
        shapes.truncate(MOST_SHAPES);
        let mut f = Field {
            name: name.to_owned(),
            shapes: shapes.into_iter().map(|(s, _)| s).collect(),
            clues: HashMap::new(),
            none: 0.0,
            patterns: Vec::new(),
        };
        f.ready();
        f
    }
}

/// The columns a table's details and its text are in.
struct Columns {
    details: Vec<usize>,
    text: usize,
}

impl Columns {
    fn of(c: &Cells) -> Result<Columns> {
        if c.also.len() > MOST_ALSO {
            return table_error(format!(
                "at most {MOST_ALSO} more details can be pulled out beside {}",
                go_quote(&c.target)
            ));
        }
        let mut details = Vec::new();
        for name in std::iter::once(&c.target).chain(&c.also) {
            let Some(j) = c.find(name) else {
                return no_column(name);
            };
            if details.contains(&j) {
                return table_error(format!("{} is picked twice", go_quote(name)));
            }
            details.push(j);
        }
        // The text is the column with the most words, of those left.
        let mut most = (0, None);
        for j in (0..c.header.len()).filter(|j| !details.contains(j)) {
            let cells = c.rows.iter().filter_map(|r| r.get(j));
            let n = cells.map(count_words).sum();
            if n > most.0 {
                most = (n, Some(j));
            }
        }
        match most {
            (n, Some(text)) if n >= 4 * c.rows.len() => Ok(Columns { details, text }),
            _ => table_error("no column holds text to pull details out of; add one of messages, emails or notes, a few sentences each"),
        }
    }
}

/// How often details were found right in texts kept aside.
#[derive(Default)]
struct Score {
    right: usize,
    asked: usize,
}

/// Learns to pull one detail, of column j, out of the pages; aside says
/// which of them are kept aside to score it on.
fn learn_one(
    c: &Cells,
    j: usize,
    pages: &[Page<'_>],
    text: &str,
    aside: Option<&[bool]>,
    score: &mut Score,
) -> Result<Field> {
    let name = c.header.get(j).map_or("", String::as_str);
    let values: Vec<&str> = c.rows.iter().map(|r| cell(r, j)).collect();
    // Where each value is in its text, as the text writes it.
    let at: Vec<Option<Span>> = pages
        .iter()
        .zip(&values)
        .map(|(page, v)| if v.is_empty() { None } else { page.find(v) })
        .collect();
    let written = values.iter().filter(|v| !v.is_empty()).count();
    let found = at.iter().flatten().count();
    if written > 0 && found * 2 < written {
        return table_error(format!("only {found} of {written} values in {} are written in {} as they are; each must be copied from its text, or left empty when the text doesn't say", go_quote(name), go_quote(text)));
    }
    if found < FEWEST_EACH {
        return table_error(format!(
            "only {found} texts hold a value of {}; at least {FEWEST_EACH} are needed",
            go_quote(name)
        ));
    }
    let mut f = Field::looking_for(name, pages, &at);
    let mut clues = Clues::default();
    let mut clue = String::new();
    let texts: Vec<Text> = pages
        .iter()
        .zip(&at)
        .map(|(page, at)| {
            let stretches = f.stretches(page);
            let mut told = vec![Vec::new(); stretches.len()];
            f.clues(page, &stretches, &mut clue, |i, c| {
                if let Some(t) = told.get_mut(i) {
                    t.push(clues.number(c));
                }
            });
            Text {
                answer: at.and_then(|at| stretches.iter().position(|(s, _)| *s == at)),
                stretches: told,
            }
        })
        .collect();
    // A row whose value isn't in its text says nothing of where it is, and
    // would teach that the text doesn't hold it.
    let known = |i: usize| {
        let has = |v: Option<&Option<Span>>| v.is_some_and(Option::is_some);
        has(at.get(i)) || values.get(i).is_some_and(|v| v.is_empty())
    };
    let these = |keep: &dyn Fn(usize) -> bool| -> Vec<&Text> {
        let some = texts.iter().enumerate().filter(|(i, _)| keep(*i));
        some.map(|(_, t)| t).collect()
    };
    if let Some(aside) = aside {
        let kept = |i: usize| aside.get(i).copied().unwrap_or(false);
        let w = learn(&clues, &these(&|i| known(i) && !kept(i)));
        let scored = Field {
            clues: w.clues,
            none: w.none,
            ..f.clone()
        };
        for (i, page) in pages.iter().enumerate().filter(|(i, _)| kept(*i)) {
            let got = scored.pull(page, &mut clue);
            // A detail the shapes can't find is a miss.
            let want = at.get(i).copied().flatten();
            let right = match want {
                None => got.text.is_empty(),
                Some(s) => {
                    got.text == page.at(s) && got.start == page.before(s.start).chars().count()
                }
            };
            score.right += usize::from(right);
            score.asked += 1;
        }
    }
    let w = learn(&clues, &these(&known));
    (f.clues, f.none) = (w.clues, w.none);
    Ok(f)
}

/// What [`details`] makes of a table: clues, as many as the texts it reads
/// are long, and no numbers of a row.
fn makes(c: &Cells) -> Makes {
    let Ok(at) = Columns::of(c) else {
        return Makes::default();
    };
    let texts = c.rows.iter().map(|r| r.get(at.text).unwrap_or_default());
    Makes {
        beside: texts.map(|v| start(v).len()).sum(),
        ..Makes::default()
    }
}

/// Learns to pull details out of a column of text.
fn details(c: &Cells, w: &dyn Watch) -> Result<Learned> {
    let at = Columns::of(c)?;
    let text = c.header.get(at.text).cloned().unwrap_or_default();
    let pages: Vec<Page<'_>> = c
        .rows
        .iter()
        .map(|r| Page::of(r.get(at.text).unwrap_or_default()))
        .collect();
    let n = pages.len();
    let aside = (n >= 50).then(|| {
        let mut aside = vec![false; n];
        for i in Rand::new(Pcg::new(107, 109)).perm(n).iter().take(n / 5) {
            if let Some(a) = aside.get_mut(*i) {
                *a = true;
            }
        }
        aside
    });
    let mut score = Score::default();
    let mut fields = Vec::with_capacity(at.details.len());
    for (k, j) in at.details.iter().enumerate() {
        go_on(w)?;
        fields.push(learn_one(
            c,
            *j,
            &pages,
            &text,
            aside.as_deref(),
            &mut score,
        )?);
        w.progress(k + 1, at.details.len());
    }
    let model = Details { text, fields };
    Ok(Learned {
        model: Tensors::new().with_shape(serde_json::to_string(&model)?),
        columns: vec![text_column(&model.text)],
        labels: model.labels().map(str::to_owned).collect(),
        accuracy: score.right as f64 / score.asked.max(1) as f64,
        ..Learned::default()
    })
}

pub static DETAILS: Learner = Learner {
    how: How::Cells(ByCells {
        learn: details,
        makes,
        keeps: |_| Keeps::Any,
    }),
    build: open,
    merge: None,
    holds_back: false,
};
