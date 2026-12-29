// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! PostgreSQL's English full-text search, as the `search` column of the
//! passages has it: which words a stored document holds, and what a word
//! of a question becomes to be compared with them.
//!
//! The versions before 0.8 had the database match them. stormbreaker can't ask for a
//! match with a column that is a document already, and the passages of a
//! collection are in memory for the search by meaning anyway, so their
//! words are kept beside them and matched there, without another trip to
//! the database. What the column holds was made by PostgreSQL; a
//! question's words go through the same steps here: its list of stop words,
//! and the Snowball stemmer for English (Porter's second).

/// PostgreSQL's english.stop: words it leaves out. Sorted, for the lookup.
const STOP_WORDS: &[&str] = &[
    "a",
    "about",
    "above",
    "after",
    "again",
    "against",
    "all",
    "am",
    "an",
    "and",
    "any",
    "are",
    "as",
    "at",
    "be",
    "because",
    "been",
    "before",
    "being",
    "below",
    "between",
    "both",
    "but",
    "by",
    "can",
    "did",
    "do",
    "does",
    "doing",
    "don",
    "down",
    "during",
    "each",
    "few",
    "for",
    "from",
    "further",
    "had",
    "has",
    "have",
    "having",
    "he",
    "her",
    "here",
    "hers",
    "herself",
    "him",
    "himself",
    "his",
    "how",
    "i",
    "if",
    "in",
    "into",
    "is",
    "it",
    "its",
    "itself",
    "just",
    "me",
    "more",
    "most",
    "my",
    "myself",
    "no",
    "nor",
    "not",
    "now",
    "of",
    "off",
    "on",
    "once",
    "only",
    "or",
    "other",
    "our",
    "ours",
    "ourselves",
    "out",
    "over",
    "own",
    "s",
    "same",
    "she",
    "should",
    "so",
    "some",
    "such",
    "t",
    "than",
    "that",
    "the",
    "their",
    "theirs",
    "them",
    "themselves",
    "then",
    "there",
    "these",
    "they",
    "this",
    "those",
    "through",
    "to",
    "too",
    "under",
    "until",
    "up",
    "very",
    "was",
    "we",
    "were",
    "what",
    "when",
    "where",
    "which",
    "while",
    "who",
    "whom",
    "why",
    "will",
    "with",
    "you",
    "your",
    "yours",
    "yourself",
    "yourselves",
];

/// What PostgreSQL looks for when asked for this word of a question, which
/// is in lower case and holds letters and numbers only; none for a word it
/// leaves out.
pub fn of_word(word: &str) -> Option<String> {
    if word.chars().any(|c| !c.is_alphabetic()) {
        // One with a number in it is taken as it is.
        return Some(word.to_owned());
    }
    if STOP_WORDS.binary_search(&word).is_ok() {
        return None;
    }
    Some(stem(word))
}

/// The words a stored document holds, each once, from the text PostgreSQL
/// writes it as: `'parcel':2,7 'it''s':4A`.
pub fn stored(document: &str, mut each: impl FnMut(&str)) {
    let mut word = String::new();
    let mut inside = false;
    let mut all = document.chars().peekable();
    while let Some(c) = all.next() {
        match c {
            '\'' if !inside => {
                inside = true;
                word.clear();
            }
            '\'' if all.peek() == Some(&'\'') => {
                all.next();
                word.push('\'');
            }
            '\'' => {
                inside = false;
                each(&word);
            }
            '\\' if inside => word.extend(all.next()),
            _ if inside => word.push(c),
            _ => {}
        }
    }
}

/// Words the stemmer has by heart.
const BY_HEART: &[(&str, &str)] = &[
    ("skis", "ski"),
    ("skies", "sky"),
    ("dying", "die"),
    ("lying", "lie"),
    ("tying", "tie"),
    ("idly", "idl"),
    ("gently", "gentl"),
    ("ugly", "ugli"),
    ("early", "earli"),
    ("only", "onli"),
    ("singly", "singl"),
    ("sky", "sky"),
    ("news", "news"),
    ("howe", "howe"),
    ("atlas", "atlas"),
    ("cosmos", "cosmos"),
    ("bias", "bias"),
    ("andes", "andes"),
];

/// Words left as they are once a plural's ending is off.
const WHOLE: &[&str] = &[
    "inning", "outing", "canning", "herring", "earring", "proceed", "exceed", "succeed",
];

/// Endings and what they become, for words long enough before them.
const STEP_2: &[(&str, &str)] = &[
    ("ational", "ate"),
    ("ization", "ize"),
    ("fulness", "ful"),
    ("ousness", "ous"),
    ("iveness", "ive"),
    ("tional", "tion"),
    ("biliti", "ble"),
    ("lessli", "less"),
    ("entli", "ent"),
    ("ation", "ate"),
    ("alism", "al"),
    ("aliti", "al"),
    ("ousli", "ous"),
    ("iviti", "ive"),
    ("fulli", "ful"),
    ("enci", "ence"),
    ("anci", "ance"),
    ("abli", "able"),
    ("izer", "ize"),
    ("ator", "ate"),
    ("alli", "al"),
    ("bli", "ble"),
    ("ogi", "og"),
    ("li", ""),
];

const STEP_3: &[(&str, &str)] = &[
    ("ational", "ate"),
    ("tional", "tion"),
    ("alize", "al"),
    ("icate", "ic"),
    ("iciti", "ic"),
    ("ative", ""),
    ("ical", "ic"),
    ("ness", ""),
    ("ful", ""),
];

/// Endings taken off words longer still.
const STEP_4: &[&str] = &[
    "ement", "ance", "ence", "able", "ible", "ment", "ant", "ent", "ism", "ate", "iti", "ous",
    "ive", "ize", "ion", "al", "er", "ic",
];

/// The stem of a word in lower case: Snowball's English stemmer, as
/// PostgreSQL 12 to 17 have it.
fn stem(word: &str) -> String {
    if let Some((_, stem)) = BY_HEART.iter().find(|(w, _)| *w == word) {
        return (*stem).to_owned();
    }
    if word.chars().nth(2).is_none() {
        return word.to_owned();
    }
    let mut w = Word::new(word);
    w.plural();
    if !WHOLE.iter().any(|whole| w.is(whole)) {
        w.past();
        w.last_y();
        w.step_2();
        w.step_3();
        w.step_4();
        w.last_letter();
    }
    w.letters.iter().map(|c| c.to_ascii_lowercase()).collect()
}

fn vowel(c: char) -> bool {
    matches!(c, 'a' | 'e' | 'i' | 'o' | 'u' | 'y')
}

/// A word being cut down. A `y` that sounds as a consonant is written `Y`
/// meanwhile.
struct Word {
    letters: Vec<char>,
    /// Where the parts begin that endings must lie in to be cut.
    first: usize,
    second: usize,
}

impl Word {
    fn new(word: &str) -> Word {
        let mut letters: Vec<char> = Vec::with_capacity(word.len());
        for c in word.chars() {
            let consonant = letters.last().is_none_or(|&before| vowel(before));
            letters.push(if c == 'y' && consonant { 'Y' } else { c });
        }
        let past = |from: usize| {
            let rest = || letters.iter().enumerate().skip(from);
            let v = rest().find(|(_, c)| vowel(**c)).map(|(i, _)| i);
            let after = v.and_then(|v| {
                let mut rest = rest().skip_while(move |(i, _)| *i <= v);
                rest.find(|(_, c)| !vowel(**c))
            });
            after.map_or(letters.len(), |(i, _)| i + 1)
        };
        let long = ["gener", "commun", "arsen"];
        let first = long
            .iter()
            .find(|l| word.starts_with(**l))
            .map_or_else(|| past(0), |l| l.len());
        Word {
            first,
            second: past(first),
            letters,
        }
    }

    fn is(&self, word: &str) -> bool {
        self.letters.iter().copied().eq(word.chars())
    }

    fn ends(&self, end: &str) -> bool {
        let at = self.letters.len().checked_sub(end.len());
        at.and_then(|at| self.letters.get(at..))
            .is_some_and(|tail| tail.iter().copied().eq(end.chars()))
    }

    /// The letter `back` places before the end, 0 being the last.
    fn back(&self, back: usize) -> Option<char> {
        self.letters.iter().rev().nth(back).copied()
    }

    /// Takes `n` letters off the end and puts `with` there.
    fn end_with(&mut self, n: usize, with: &str) {
        self.letters.truncate(self.letters.len().saturating_sub(n));
        self.letters.extend(with.chars());
    }

    /// Whether an ending of `n` letters lies in the part that begins at
    /// `part`.
    fn within(&self, n: usize, part: usize) -> bool {
        self.letters.len() >= part.saturating_add(n)
    }

    /// Whether there is a vowel before the last `n` letters.
    fn vowel_before(&self, n: usize) -> bool {
        self.letters.iter().rev().skip(n).any(|c| vowel(*c))
    }

    /// Whether the word, but for its last `n` letters, ends in a short
    /// syllable, as "hop" and "at" do.
    fn short(&self, n: usize) -> bool {
        let Some(last) = self.back(n).filter(|c| !vowel(*c)) else {
            return false;
        };
        if !self.back(n + 1).is_some_and(vowel) {
            return false;
        }
        match self.back(n + 2) {
            None => true,
            Some(c) => !vowel(c) && !matches!(last, 'w' | 'x' | 'Y'),
        }
    }

    fn plural(&mut self) {
        if self.ends("sses") {
            self.end_with(2, "");
        } else if self.ends("ied") || self.ends("ies") {
            let cut = if self.letters.len() > 4 { 2 } else { 1 };
            self.end_with(cut, "");
        } else if self.ends("us") || self.ends("ss") {
            // Not a plural.
        } else if self.ends("s") && self.vowel_before(2) {
            self.end_with(1, "");
        }
    }

    fn past(&mut self) {
        for end in ["eedly", "eed"] {
            if self.ends(end) {
                if self.within(end.len(), self.first) {
                    self.end_with(end.len(), "ee");
                }
                return;
            }
        }
        let ends = ["ingly", "edly", "ing", "ed"];
        let Some(end) = ends.iter().find(|e| self.ends(e)) else {
            return;
        };
        if !self.vowel_before(end.len()) {
            return;
        }
        self.end_with(end.len(), "");
        let doubled = self.back(0).filter(|c| self.back(1) == Some(*c));
        if self.ends("at") || self.ends("bl") || self.ends("iz") {
            self.end_with(0, "e");
        } else if doubled.is_some_and(|c| "bdfgmnprt".contains(c)) {
            self.end_with(1, "");
        } else if self.letters.len() == self.first && self.short(0) {
            self.end_with(0, "e");
        }
    }

    fn last_y(&mut self) {
        let after_consonant = self.back(1).is_some_and(|c| !vowel(c));
        if matches!(self.back(0), Some('y' | 'Y')) && after_consonant && self.letters.len() > 2 {
            self.end_with(1, "i");
        }
    }

    fn step_2(&mut self) {
        let Some((end, with)) = STEP_2.iter().find(|(e, _)| self.ends(e)) else {
            return;
        };
        let before = self.back(end.len());
        let fits = match *end {
            "ogi" => before == Some('l'),
            "li" => before.is_some_and(|c| "cdeghkmnrt".contains(c)),
            _ => true,
        };
        if fits && self.within(end.len(), self.first) {
            self.end_with(end.len(), with);
        }
    }

    fn step_3(&mut self) {
        let Some((end, with)) = STEP_3.iter().find(|(e, _)| self.ends(e)) else {
            return;
        };
        let part = if *end == "ative" {
            self.first.max(self.second)
        } else {
            self.first
        };
        if self.within(end.len(), part) {
            self.end_with(end.len(), with);
        }
    }

    fn step_4(&mut self) {
        let Some(end) = STEP_4.iter().find(|e| self.ends(e)) else {
            return;
        };
        let fits = *end != "ion" || matches!(self.back(3), Some('s' | 't'));
        if fits && self.within(end.len(), self.second) {
            self.end_with(end.len(), "");
        }
    }

    fn last_letter(&mut self) {
        let cut = match self.back(0) {
            Some('e') => {
                self.within(1, self.second) || self.within(1, self.first) && !self.short(1)
            }
            Some('l') => self.within(1, self.second) && self.back(1) == Some('l'),
            _ => false,
        };
        if cut {
            self.end_with(1, "");
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    /// Words and what PostgreSQL's `ts_lexize('english_stem', ...)` makes
    /// of them; nothing after a word it leaves out.
    #[test]
    fn words_become_what_postgresql_makes_of_them() {
        assert!(STOP_WORDS.is_sorted());
        let words = include_str!("../../testdata/documents/stems.tsv");
        let mut wrong = Vec::new();
        for line in words.lines() {
            let (word, want) = line.split_once('\t').unwrap();
            let got = of_word(word).unwrap_or_default();
            if got != want {
                wrong.push(format!("{word}: {got}, not {want}"));
            }
        }
        assert!(words.lines().count() > 100);
        assert!(wrong.is_empty(), "{} wrong: {wrong:?}", wrong.len());
        for word in ["covid19", "42", "3d", "é"] {
            assert_eq!(of_word(word).as_deref(), Some(word));
        }
    }

    #[test]
    fn stored_documents_are_read() {
        let mut all = Vec::new();
        stored(
            r"'/usr/bin':3 'back\\slash':5B 'it''s':1,4A 'size' '':9",
            |w| all.push(w.to_owned()),
        );
        assert_eq!(all, ["/usr/bin", r"back\slash", "it's", "size", ""]);
        stored("'cut", |_| unreachable!());
        stored("", |_| unreachable!());
    }
}
