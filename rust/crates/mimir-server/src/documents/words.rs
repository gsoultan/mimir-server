// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The words of questions and passages: which are worth searching by, and how
//! well the passages that hold them match.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use regex::Regex;

use crate::solutions::cond::go_lower;

/// The most words of a question it is searched by.
const MOST_WORDS: usize = 32;

/// Words too common to search by, in English and Indonesian. Sorted, for
/// the lookup.
const STOP_WORDS: [&str; 76] = [
    "a",
    "ada",
    "adalah",
    "agar",
    "akan",
    "an",
    "and",
    "apa",
    "are",
    "as",
    "at",
    "atau",
    "bagaimana",
    "be",
    "bisa",
    "but",
    "by",
    "can",
    "dan",
    "dari",
    "dengan",
    "di",
    "do",
    "does",
    "for",
    "from",
    "has",
    "have",
    "how",
    "i",
    "if",
    "in",
    "ini",
    "is",
    "it",
    "its",
    "itu",
    "jika",
    "juga",
    "kami",
    "ke",
    "kita",
    "mana",
    "me",
    "my",
    "of",
    "on",
    "or",
    "our",
    "pada",
    "saya",
    "siapa",
    "so",
    "that",
    "the",
    "their",
    "them",
    "there",
    "these",
    "this",
    "to",
    "untuk",
    "was",
    "we",
    "were",
    "what",
    "when",
    "where",
    "which",
    "who",
    "why",
    "will",
    "with",
    "yang",
    "you",
    "your",
];

/// Text in lower case.
fn lower(text: &str) -> String {
    if text.is_ascii() {
        text.to_ascii_lowercase()
    } else {
        go_lower(text)
    }
}

/// The words of a text in lower case: runs of letters and numbers.
fn each_word(lower: &str) -> impl Iterator<Item = &str> {
    static WORD: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"[\p{L}\p{N}]+").ok());
    let all = WORD.as_ref().map(|w| w.find_iter(lower));
    all.into_iter().flatten().map(|m| m.as_str())
}

/// Cuts a few common English endings off a word, so "returned" and
/// "returns" count as "return" when passages are ranked, as they do in the
/// full-text search.
fn stem(w: &str) -> &str {
    let cut = |end: &&str| w.strip_suffix(*end).filter(|cut| cut.len() > 3);
    ["ing", "ed", "es", "ly", "s"]
        .iter()
        .find_map(cut)
        .unwrap_or(w)
}

/// The words of a question worth searching by, in lower case, each once.
pub fn search_words(question: &str) -> Vec<String> {
    let text = lower(question);
    let mut seen = HashSet::new();
    each_word(&text)
        .filter(|w| w.chars().nth(1).is_some() && STOP_WORDS.binary_search(w).is_err())
        .filter(|w| seen.insert(*w))
        .take(MOST_WORDS)
        .map(str::to_owned)
        .collect()
}

/// Scores passages by the question's words they hold, rarer words counting
/// more (as in BM25, with the passages given standing in for the
/// collection). The scores are in the passages' order.
pub fn rank(passages: &[&str], question: &[String]) -> Vec<f64> {
    let question: Vec<&str> = question.iter().map(|w| stem(w)).collect();
    // How often each passage holds each word of the question.
    let mut held = vec![vec![0u32; question.len()]; passages.len()];
    let mut places: HashMap<&str, Vec<usize>> = HashMap::new();
    for (i, w) in question.iter().enumerate() {
        places.entry(w).or_default().push(i);
    }
    for (text, counts) in passages.iter().zip(&mut held) {
        for w in each_word(&lower(text)) {
            for &i in places.get(stem(w)).into_iter().flatten() {
                if let Some(n) = counts.get_mut(i) {
                    *n = n.saturating_add(1);
                }
            }
        }
    }
    // A word asked for twice in two forms counts twice, here and below.
    let holders = |at: &[usize]| -> f64 {
        let holds = |c: &&Vec<u32>| at.first().and_then(|&i| c.get(i)).is_some_and(|&n| n > 0);
        (held.iter().filter(holds).count() * at.len()) as f64
    };
    let n = passages.len() as f64 + 1.0;
    let rare: Vec<f64> = question
        .iter()
        .map(|w| (1.0 + n / holders(places.get(w).map_or(&[], |p| p))).ln())
        .collect();
    held.iter()
        .map(|counts| {
            let score = |(&n, idf): (&u32, &f64)| {
                let tf = f64::from(n);
                idf * tf * 2.2 / (tf + 1.2)
            };
            let there = counts.iter().zip(&rare).filter(|(n, _)| **n > 0);
            there.map(score).sum()
        })
        .collect()
}

/// Something found, by its place among what was searched, and how well it
/// fits.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Scored {
    pub at: usize,
    pub score: f64,
}

/// Go's order of floats, best first.
pub fn best_first(a: f64, b: f64) -> Ordering {
    b.partial_cmp(&a)
        .unwrap_or_else(|| a.is_nan().cmp(&b.is_nan()))
}

/// The `n` best, best first. Which of two as good comes first is for `first`
/// to say, by their places among what was searched.
pub fn top(
    mut all: Vec<Scored>,
    n: usize,
    first: impl Fn(usize, usize) -> Ordering,
) -> Vec<Scored> {
    all.sort_unstable_by(|a, b| best_first(a.score, b.score).then_with(|| first(a.at, b.at)));
    all.truncate(n);
    all
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    #[test]
    fn the_words_searched_by_are_go_s() {
        assert!(STOP_WORDS.is_sorted());
        let words = search_words("What is the refund policy for damaged items? Refund!");
        assert_eq!(words, ["refund", "policy", "damaged", "items"]);
        assert!(search_words("apa itu yang").is_empty());
        assert_eq!(search_words("Größe x ÉTÉ 7 42"), ["größe", "été", "42"]);
        let many: String = (0..50).map(|i| format!("word{i} ")).collect();
        assert_eq!(search_words(&many).len(), MOST_WORDS);
    }

    #[test]
    fn passages_rank_by_the_words_they_hold() {
        let passages = [
            "Damaged items are refunded in full.",
            "Items ship on weekdays. Items, items, items.",
            "Nothing here.",
        ];
        let question = ["damaged", "item", "refund"].map(str::to_owned);
        let scores = rank(&passages, &question);
        assert!(scores[0] > scores[1]);
        assert_eq!(scores[2], 0.0);
        // Two words of one stem count twice: 2 passages of 3 hold it, so each
        // is as rare as one that 4 of them held.
        let twice = rank(&passages, &["item", "items"].map(str::to_owned));
        let once = (1.0 + 4.0 / 4.0f64).ln() * 2.2 / 2.2;
        assert!((twice[0] - 2.0 * once).abs() < 1e-12);
    }

    #[test]
    fn the_best_come_first_and_ties_in_order() {
        let of = |s: &[f64]| -> Vec<Scored> {
            let all = s.iter().enumerate();
            all.map(|(at, &score)| Scored { at, score }).collect()
        };
        let in_order = |a: usize, b: usize| a.cmp(&b);
        let best = top(of(&[0.5, f64::NAN, 0.9, 0.5]), 3, in_order);
        assert_eq!(best.iter().map(|s| s.at).collect::<Vec<_>>(), [2, 0, 3]);
        assert_eq!(top(of(&[f64::NAN, 0.1]), 9, in_order)[1].at, 0);
        let other_way = top(of(&[0.5, f64::NAN, 0.9, 0.5]), 3, |a, b| b.cmp(&a));
        assert_eq!(
            other_way.iter().map(|s| s.at).collect::<Vec<_>>(),
            [2, 3, 0]
        );
    }
}
