// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Vocabularies learned from the texts a model is taught with: the
//! characters or bytes they use, then the pairs of pieces that most often
//! stand side by side, merged one at a time.

use std::collections::hash_map::Entry;
use std::collections::{BTreeMap, HashMap, HashSet};

use mimir_data::schema::{go_lower, word_char};

/// Two pieces that become one wherever they stand side by side.
pub(crate) type Merge = (String, String);

/// A SentencePiece vocabulary of the BPE kind, as the file of a
/// llama-family model holds it. Token 0 is `<unk>`, 1 `<s>` and 2 `</s>`;
/// 3 to 258 are the bytes, which any character no piece spells falls back
/// to.
#[derive(Debug, Default)]
pub(crate) struct Pieces {
    pub tokens: Vec<String>,
    pub scores: Vec<f64>,
    pub kinds: Vec<i64>,
}

const NORMAL: i64 = 1;
const UNKNOWN: i64 = 2;
/// The kind of the tokens that say what to do.
pub(crate) const CONTROL: i64 = 3;
const BYTE: i64 = 6;

/// Stands for the space before a word.
const SPACE_MARK: char = '▁';

impl Pieces {
    /// Adds a token, once.
    fn add(&mut self, seen: &mut HashSet<String>, token: String, score: f64, kind: i64) {
        if seen.insert(token.clone()) {
            self.tokens.push(token);
            self.scores.push(score);
            self.kinds.push(kind);
        }
    }
}

/// Learns a vocabulary of at most size tokens from texts: the special and
/// byte tokens, the characters the texts use, and the merges of their
/// words, each scored below the one merged before. An encoder that merges
/// the best-scored pair first then splits a word as it was learned.
pub(crate) fn learn_pieces(texts: &[String], size: usize) -> Pieces {
    let (mut p, mut seen) = (Pieces::default(), HashSet::new());
    p.add(&mut seen, "<unk>".into(), 0.0, UNKNOWN);
    p.add(&mut seen, "<s>".into(), 0.0, CONTROL);
    p.add(&mut seen, "</s>".into(), 0.0, CONTROL);
    for b in 0..=u8::MAX {
        p.add(&mut seen, format!("<0x{b:02X}>"), 0.0, BYTE);
    }
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for w in texts.iter().flat_map(|s| s.split(' ')) {
        if !w.is_empty() {
            *counts.entry(w).or_default() += 1;
        }
    }
    let mut chars: BTreeMap<char, usize> = BTreeMap::new();
    let mut words = Vec::with_capacity(counts.len());
    for (w, &n) in &counts {
        let spelled = std::iter::once(SPACE_MARK).chain(w.chars());
        // Control characters are left to the byte tokens.
        for c in spelled.clone().filter(|&c| plain(c)) {
            *chars.entry(c).or_default() += n;
        }
        words.push((spelled.map(String::from).collect(), n));
    }
    // The commonest first, scored below every merge.
    let mut chars: Vec<(char, usize)> = chars.into_iter().collect();
    chars.sort_by_key(|&(_, n)| std::cmp::Reverse(n));
    let low = -(size as f64) - 1.0;
    for (c, _) in chars {
        if p.tokens.len() >= size {
            break;
        }
        p.add(&mut seen, c.into(), low, NORMAL);
    }
    let room = size.saturating_sub(p.tokens.len());
    for (rank, (a, b)) in learn_merges(words, room).into_iter().enumerate() {
        p.add(&mut seen, a + &b, -(rank as f64), NORMAL);
    }
    p
}

fn plain(c: char) -> bool {
    !c.is_control() || c == '\n' || c == '\t'
}

/// Learns at most `most` merges from words, each spelled in symbols and
/// with how often it comes: the pair that stands side by side most often
/// becomes one symbol wherever it stands, and of pairs as common the one
/// whose merge sorts first. A pair seen once is never merged. The merges
/// come in the order they were made, which is their rank.
fn learn_merges(words: Vec<(Vec<String>, usize)>, most: usize) -> Vec<Merge> {
    let mut l = Merging::new(words);
    let mut merges = Vec::new();
    while merges.len() < most {
        let Some(pair) = l.commonest() else { break };
        let (Some(a), Some(b)) = (l.names.get(pair.0), l.names.get(pair.1)) else {
            break;
        };
        merges.push((a.clone(), b.clone()));
        l.merge(pair);
    }
    merges
}

/// A symbol's place in the list of them.
type Symbol = usize;

/// The words while their symbols are merged.
#[derive(Default)]
struct Merging {
    names: Vec<String>,
    ids: HashMap<String, Symbol>,
    words: Vec<(Vec<Symbol>, usize)>,
    /// How often each pair stands side by side, and the words where it
    /// once did.
    pairs: HashMap<(Symbol, Symbol), (usize, HashSet<usize>)>,
}

impl Merging {
    fn new(words: Vec<(Vec<String>, usize)>) -> Self {
        let mut l = Merging::default();
        for (symbols, n) in words {
            let word = symbols.into_iter().map(|s| l.symbol(s)).collect();
            l.words.push((word, n));
        }
        for i in 0..l.words.len() {
            l.count(i);
        }
        l
    }

    fn symbol(&mut self, name: String) -> Symbol {
        match self.ids.entry(name) {
            Entry::Occupied(e) => *e.get(),
            Entry::Vacant(e) => {
                self.names.push(e.key().clone());
                *e.insert(self.names.len() - 1)
            }
        }
    }

    /// Counts the pairs of a word.
    fn count(&mut self, word: usize) {
        let Some((symbols, n)) = self.words.get(word) else {
            return;
        };
        for pair in symbols.iter().copied().zip(symbols.iter().copied().skip(1)) {
            let (count, at) = self.pairs.entry(pair).or_default();
            *count += n;
            at.insert(word);
        }
    }

    /// Takes the pairs of a word off the counts.
    fn uncount(&mut self, word: usize) {
        let Some((symbols, n)) = self.words.get(word) else {
            return;
        };
        for pair in symbols.iter().copied().zip(symbols.iter().copied().skip(1)) {
            if let Entry::Occupied(mut e) = self.pairs.entry(pair) {
                let left = e.get().0.saturating_sub(*n);
                e.get_mut().0 = left;
                if left == 0 {
                    e.remove();
                }
            }
        }
    }

    /// The pair to merge next, unless none is seen twice.
    fn commonest(&self) -> Option<(Symbol, Symbol)> {
        let name = |s: Symbol| self.names.get(s).map_or("", String::as_str);
        // Pairs compare by what they merge to, then by their first half.
        let merged = |p: (Symbol, Symbol)| name(p.0).chars().chain(name(p.1).chars());
        let mut best: Option<((Symbol, Symbol), usize)> = None;
        for (&pair, &(n, _)) in &self.pairs {
            let better = match best {
                None => n > 1,
                Some((_, most)) if n != most => n > most,
                Some((other, _)) => merged(pair)
                    .cmp(merged(other))
                    .then_with(|| name(pair.0).cmp(name(other.0)))
                    .is_lt(),
            };
            if better {
                best = Some((pair, n));
            }
        }
        best.map(|(pair, _)| pair)
    }

    /// Makes one symbol of a pair in every word that has it.
    fn merge(&mut self, pair: (Symbol, Symbol)) {
        let name = [pair.0, pair.1]
            .iter()
            .filter_map(|&s| self.names.get(s).map(String::as_str))
            .collect();
        let merged = self.symbol(name);
        let at = self.pairs.get(&pair).map(|(_, at)| at.clone());
        for word in at.unwrap_or_default() {
            self.uncount(word);
            if let Some((symbols, _)) = self.words.get_mut(word) {
                join(symbols, pair, merged);
            }
            self.count(word);
        }
        self.pairs.remove(&pair);
    }
}

/// Puts merged for each pair in word, from the left.
fn join<T: PartialEq + Clone>(word: &mut Vec<T>, pair: (T, T), merged: T) {
    let mut out = Vec::with_capacity(word.len());
    let mut rest = word.as_slice();
    loop {
        match rest {
            [a, b, more @ ..] if *a == pair.0 && *b == pair.1 => {
                out.push(merged.clone());
                rest = more;
            }
            [a, more @ ..] => {
                out.push(a.clone());
                rest = more;
            }
            [] => break,
        }
    }
    *word = out;
}

/// The printable character that stands for each byte in a vocabulary,
/// as GPT-2 has them: itself if it is one, and the others from U+0100 on.
const BYTE_CHARS: [char; 256] = byte_chars();

const fn byte_chars() -> [char; 256] {
    let mut out = ['\0'; 256];
    let (mut b, mut others) = (0u32, 0u32);
    while b < 256 {
        let shown = matches!(b, 0x21..=0x7E | 0xA1..=0xAC | 0xAE..);
        let at = if shown { b } else { 256 + others };
        if !shown {
            others += 1;
        }
        out[b as usize] = match char::from_u32(at) {
            Some(c) => c,
            None => char::REPLACEMENT_CHARACTER,
        };
        b += 1;
    }
    out
}

/// A word's bytes, each as its character.
fn spell(word: &str) -> Vec<String> {
    word.bytes().map(|b| byte_char(b).into()).collect()
}

fn byte_char(b: u8) -> char {
    BYTE_CHARS[usize::from(b)]
}

/// Learns a vocabulary of bytes and merges from words, after the tokens it
/// has already.
fn learn_bytes(
    mut tokens: Vec<String>,
    words: impl Iterator<Item = (Vec<String>, usize)>,
    room: usize,
) -> (Vec<String>, Vec<Merge>) {
    let mut seen: HashSet<String> = tokens.iter().cloned().collect();
    let merges = learn_merges(words.collect(), room);
    for (a, b) in &merges {
        let t = format!("{a}{b}");
        if seen.insert(t.clone()) {
            tokens.push(t);
        }
    }
    (tokens, merges)
}

/// Ends the last piece of a word of CLIP's.
const WORD_END: &str = "</w>";

/// A text as CLIP reads it: each run of spaces, tabs and line breaks made
/// one space, the ends trimmed, in lower case.
fn photo_text(s: &str) -> String {
    let squeezed = s
        .split([' ', '\t', '\n', '\u{c}', '\r'])
        .filter(|w| !w.is_empty());
    let mut out = String::with_capacity(s.len());
    for (i, w) in squeezed.enumerate() {
        if i > 0 {
            out.push(' ');
        }
        out.push_str(w);
    }
    go_lower(out.trim())
}

/// A word of CLIP's in its first symbols: its bytes, the last one marked
/// as ending it.
fn photo_symbols(w: &str) -> Vec<String> {
    let mut symbols = spell(w);
    if let Some(last) = symbols.last_mut() {
        last.push_str(WORD_END);
    }
    symbols
}

/// Learns CLIP's kind of vocabulary, of at most size tokens, and its
/// merges: the bytes, alone and ending a word, the merges of the texts'
/// words, then the tokens that start and end a text.
pub(crate) fn learn_photo_words(texts: &[String], size: usize) -> (Vec<String>, Vec<Merge>) {
    let bytes = || BYTE_CHARS.iter().map(|&c| String::from(c));
    let tokens: Vec<String> = bytes().chain(bytes().map(|b| b + WORD_END)).collect();
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for s in texts {
        for w in photo_words(&photo_text(s)) {
            *counts.entry(w.to_owned()).or_default() += 1;
        }
    }
    let words = counts.into_iter().map(|(w, n)| (photo_symbols(&w), n));
    let room = size.saturating_sub(tokens.len() + 2);
    let (mut tokens, merges) = learn_bytes(tokens, words, room);
    tokens.extend(["<|startoftext|>".into(), "<|endoftext|>".into()]);
    (tokens, merges)
}

/// Spells words in the tokens of a vocabulary of merges: the pair of the
/// lowest rank is merged, wherever it stands, until no pair is left that
/// was learned.
pub(crate) struct Bpe {
    ids: HashMap<String, u32>,
    /// Each pair by the tokens it is of, with its rank and what it makes.
    ranks: HashMap<(u32, u32), (usize, u32)>,
}

impl Bpe {
    pub fn new(tokens: &[String], merges: &[Merge]) -> Self {
        let mut ids = HashMap::with_capacity(tokens.len());
        for (i, t) in (0..).zip(tokens) {
            ids.entry(t.clone()).or_insert(i);
        }
        let mut ranks = HashMap::with_capacity(merges.len());
        for (rank, (a, b)) in merges.iter().enumerate() {
            let id = |t: &str| ids.get(t).copied();
            if let (Some(x), Some(y), Some(to)) = (id(a), id(b), id(&format!("{a}{b}"))) {
                ranks.entry((x, y)).or_insert((rank, to));
            }
        }
        Bpe { ids, ranks }
    }

    /// The tokens of a word given in its first symbols, each a token.
    fn word(&self, symbols: &[String], out: &mut Vec<u32>) {
        let mut ids: Vec<u32> = symbols
            .iter()
            .filter_map(|s| self.ids.get(s).copied())
            .collect();
        loop {
            let pairs = ids.iter().zip(ids.iter().skip(1));
            let best = pairs
                .filter_map(|(&a, &b)| self.ranks.get(&(a, b)).map(|&(rank, to)| (rank, a, b, to)))
                .min_by_key(|&(rank, ..)| rank);
            let Some((_, a, b, to)) = best else { break };
            join(&mut ids, (a, b), to);
        }
        out.extend(ids);
    }
}

/// How CLIP's text encoder reads a text, as Go's reads it; the models
/// taught read through ferrostat's, which the tests compare with this.
#[cfg(test)]
pub(crate) struct PhotoWords {
    bpe: Bpe,
    first: u32,
    last: u32,
    context: usize,
}

#[cfg(test)]
impl PhotoWords {
    /// For a vocabulary of [`learn_photo_words`], whose last two tokens
    /// start and end a text, and texts of at most context tokens.
    pub fn new(tokens: &[String], merges: &[Merge], context: usize) -> Self {
        let n = u32::try_from(tokens.len()).unwrap_or(u32::MAX);
        PhotoWords {
            bpe: Bpe::new(tokens, merges),
            first: n.saturating_sub(2),
            last: n.saturating_sub(1),
            context,
        }
    }

    /// The tokens of a text between the start and the end, at most the
    /// context.
    pub fn encode(&self, text: &str) -> Vec<u32> {
        let room = self.context.saturating_sub(1);
        let mut out = vec![self.first];
        for w in photo_words(&photo_text(text)) {
            self.bpe.word(&photo_symbols(w), &mut out);
            if out.len() >= room {
                out.truncate(room);
                break;
            }
        }
        out.push(self.last);
        out
    }
}

/// What a character is to the rules that split texts into words.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Class {
    Space,
    Letter,
    Number,
    Sign,
}

fn class(c: char) -> Class {
    if matches!(c, ' ' | '\t' | '\n' | '\r' | '\u{c}') {
        Class::Space
    } else if c.is_numeric() {
        Class::Number
    } else if word_char(c) {
        Class::Letter
    } else {
        Class::Sign
    }
}

/// How far a run of one class goes from the start of s, in bytes.
fn run(s: &str, of: Class) -> usize {
    s.find(|c| class(c) != of).unwrap_or(s.len())
}

/// The words of a text as CLIP splits them: the endings that follow an
/// apostrophe, runs of letters, single digits, and runs of other signs.
fn photo_words(mut s: &str) -> Vec<&str> {
    const ENDINGS: [&str; 7] = ["'s", "'t", "'re", "'ve", "'m", "'ll", "'d"];
    let mut out = Vec::new();
    while let Some(first) = s.chars().next() {
        let of = class(first);
        let ending = ENDINGS.iter().find(|e| s.starts_with(**e));
        let len = match (ending, of) {
            (Some(e), _) => e.len(),
            (None, Class::Number | Class::Space) => first.len_utf8(),
            (None, _) => run(s, of),
        };
        let Some((word, rest)) = s.split_at_checked(len) else {
            break;
        };
        if of != Class::Space {
            out.push(word);
        }
        s = rest;
    }
    out
}

/// The words of a text as GPT-2 splits them: runs of letters, of digits or
/// of other signs, each with the space before it, and runs of spaces.
fn spoken_words(mut s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    while let Some(first) = s.chars().next() {
        let after = s.strip_prefix(' ').unwrap_or(s);
        let len = match after.chars().next().map(class) {
            Some(of) if of != Class::Space => s.len() - after.len() + run(after, of),
            _ => run(s, class(first)),
        };
        let Some((word, rest)) = s.split_at_checked(len.max(first.len_utf8())) else {
            break;
        };
        out.push(word);
        s = rest;
    }
    out
}

/// The byte-level vocabulary of a model that writes down speech, learned
/// from what it will hear, and how to spell with it.
pub(crate) struct Spelling {
    pub tokens: Vec<String>,
    bpe: Bpe,
}

impl Spelling {
    /// Learns a vocabulary of at most size tokens from texts.
    pub fn learn(texts: &[String], size: usize) -> Self {
        let tokens: Vec<String> = BYTE_CHARS.iter().map(|&c| String::from(c)).collect();
        let mut counts: BTreeMap<String, usize> = BTreeMap::new();
        for s in texts {
            for w in spoken_words(&format!(" {}", s.trim())) {
                *counts.entry(w.to_owned()).or_default() += 1;
            }
        }
        let words = counts.into_iter().map(|(w, n)| (spell(&w), n));
        let room = size.saturating_sub(tokens.len());
        let (tokens, merges) = learn_bytes(tokens, words, room);
        let bpe = Bpe::new(&tokens, &merges);
        Spelling { tokens, bpe }
    }

    /// The tokens of a text.
    pub fn encode(&self, s: &str) -> Vec<u32> {
        let mut out = Vec::new();
        for w in spoken_words(s) {
            self.bpe.word(&spell(w), &mut out);
        }
        out
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use serde::Deserialize;

    /// What Go learns from the same texts (testdata/pieces.json).
    #[derive(Deserialize)]
    struct Go {
        texts: Vec<String>,
        pieces: GoPieces,
        clip_tokens: Vec<String>,
        clip_merges: Vec<String>,
        byte_tokens: Vec<String>,
        byte_merges: Vec<[String; 2]>,
        byte_encoded: Vec<Vec<u32>>,
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "PascalCase")]
    struct GoPieces {
        tokens: Vec<String>,
        scores: Vec<f64>,
        types: Vec<i64>,
    }

    fn go() -> Go {
        let b = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/testdata/pieces.json"));
        serde_json::from_slice(&b.unwrap()).unwrap()
    }

    #[test]
    fn pieces_are_learned_as_go_learns_them() {
        let go = go();
        let p = learn_pieces(&go.texts, 600);
        assert_eq!(p.tokens, go.pieces.tokens);
        assert_eq!(p.scores, go.pieces.scores);
        assert_eq!(p.kinds, go.pieces.types);
    }

    #[test]
    fn photo_words_are_learned_as_go_learns_them() {
        let go = go();
        let (tokens, merges) = learn_photo_words(&go.texts, 900);
        assert_eq!(tokens, go.clip_tokens);
        let merges: Vec<String> = merges.iter().map(|(a, b)| format!("{a} {b}")).collect();
        assert_eq!(merges, go.clip_merges);
    }

    #[test]
    fn spoken_words_are_learned_and_spelled_as_go_does() {
        let go = go();
        let s = Spelling::learn(&go.texts, 700);
        assert_eq!(s.tokens, go.byte_tokens);
        let rest = go.texts.len() - go.byte_encoded.len();
        for (text, want) in go.texts[rest..].iter().zip(&go.byte_encoded) {
            assert_eq!(s.encode(&format!(" {}", text.trim())), *want, "{text:?}");
        }
        let merges: Vec<[String; 2]> = go.byte_merges;
        let bpe = Bpe::new(
            &s.tokens,
            &merges.into_iter().map(|[a, b]| (a, b)).collect::<Vec<_>>(),
        );
        assert_eq!(bpe.ranks.len(), s.bpe.ranks.len());
    }

    #[test]
    fn texts_split_into_words_as_go_splits_them() {
        assert_eq!(
            photo_words("it's a dog's toy!!'s 12 ab"),
            ["it", "'s", "a", "dog", "'s", "toy", "!!'", "s", "1", "2", "ab"]
        );
        assert_eq!(
            spoken_words(" hello  world 42!? x"),
            [" hello", "  ", "world", " 42", "!?", " x"]
        );
        assert_eq!(photo_text("  Big\t\tRed \n Dress "), "big red dress");
    }
}
