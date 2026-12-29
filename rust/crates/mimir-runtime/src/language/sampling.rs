// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Picking each next token, and what the picked ones spell.

use std::fmt;
use std::sync::Arc;

use mimir_data::gorand::Rand;

use super::shape::{JsonShape, State};
use super::vocab::Vocab;
use super::LanguageModel;
use crate::cache::Helper;
use crate::error::Result;

/// What is told of a text while it is written; see [`Sampling::on_text`].
pub type OnText<'a> = &'a mut (dyn FnMut(&str) -> Result<()> + 'a);

/// Says how a generation picks each next token.
#[derive(Default)]
pub struct Sampling<'a> {
    /// The most tokens to write.
    pub max_tokens: usize,
    /// 0 always picks the likeliest token; higher values pick less likely
    /// ones more often.
    pub temperature: f64,
    /// Limits sampling to the k likeliest tokens; 0 means 40.
    pub top_k: usize,
    /// Makes sampling repeatable.
    pub seed: u64,
    /// Ends the text before the first of these the model writes.
    pub stop: Vec<String>,
    /// When set, gets the text as it is written, piece by piece; the
    /// pieces add up to [`Generation::text`]. An error from it ends the
    /// generation with that error. While it runs the answer waits, but
    /// answers written alongside don't.
    pub on_text: Option<OnText<'a>>,
    /// When set, makes the answer a JSON value of this shape: each token
    /// that would break it is left out, and the answer ends when the value
    /// does. `stop` is then not looked for.
    pub json: Option<JsonShape>,
    /// When set, a small model with the same tokenizer that guesses up to
    /// `guesses` tokens ahead, which the model checks all at once:
    /// speculative decoding. The answer is the same as without it, for the
    /// same seed, and comes sooner the more guesses are right. While all of
    /// the helper's slots are taken, the answer goes on without it.
    pub helper: Option<Arc<LanguageModel>>,
    pub guesses: usize,
    /// Names a helper for [`Cache`](crate::Cache) to load and set `helper`
    /// to.
    pub helper_model: Option<Helper<'a>>,
}

/// The text a language model wrote.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Generation {
    pub text: String,
    pub prompt_tokens: usize,
    /// How many of the prompt's tokens the model had already read, for an
    /// earlier answer, and didn't read again.
    pub cached_tokens: usize,
    pub generated_tokens: usize,
    /// How many tokens a helper model guessed.
    pub guessed_tokens: usize,
    /// How many of them the model wrote.
    pub accepted_tokens: usize,
    /// Whether the model ended the text itself, rather than running into
    /// `max_tokens` or the end of its context.
    pub finished: bool,
    /// The most tokens the model reads and writes at once.
    pub context: usize,
}

/// How many of the likeliest tokens are picked from by default.
pub(super) const TOP_K: usize = 40;

/// Picks tokens for one answer, and keeps the memory that takes.
pub(super) struct Picker {
    temperature: f64,
    top_k: usize,
    rng: Rand,
    likely: Vec<u32>,
    weights: Vec<f64>,
    /// The shape the answer is held to, as far as it is written.
    json: Option<State>,
}

impl Picker {
    pub fn new(s: &Sampling<'_>, rng: Rand) -> Picker {
        Picker {
            temperature: s.temperature,
            top_k: if s.top_k == 0 { TOP_K } else { s.top_k },
            rng,
            likely: Vec::new(),
            weights: Vec::new(),
            json: s.json.as_ref().map(JsonShape::start),
        }
    }

    /// The next token, or `None` if none keeps the answer in its shape.
    pub fn pick(&mut self, logits: &[f32], vocab: &Vocab) -> Option<u32> {
        let Some(json) = &mut self.json else {
            if self.temperature <= 0.0 {
                return Some(likeliest(logits));
            }
            top(logits, self.top_k, &mut self.likely);
            return self.sample(logits);
        };
        let want = if self.temperature > 0.0 {
            self.top_k
        } else {
            1
        };
        // Most of the time the likeliest few tokens include ones that fit;
        // only when they don't are all of them sorted.
        for n in [64, logits.len()] {
            top(logits, n, &mut self.likely);
            let mut left = want;
            self.likely.retain(|&id| {
                let piece = vocab.written(id);
                if left == 0 || piece.is_empty() {
                    return false;
                }
                let fits = json.allows(piece);
                left -= usize::from(fits);
                fits
            });
            if left == 0 {
                break;
            }
        }
        match (self.temperature <= 0.0, &self.likely[..]) {
            (true, l) | (_, l @ ([] | [_])) => l.first().copied(),
            _ => self.sample(logits),
        }
    }

    /// Draws one of the likely tokens, by how likely each is.
    fn sample(&mut self, logits: &[f32]) -> Option<u32> {
        let of = |id: u32| f64::from(logits.get(id as usize).copied().unwrap_or(f32::MIN));
        let best = of(*self.likely.first()?);
        let weigh = |&id: &u32| ((of(id) - best) / self.temperature).exp();
        self.weights.clear();
        self.weights.extend(self.likely.iter().map(weigh));
        let mut r = self.rng.float64() * self.weights.iter().sum::<f64>();
        let drawn = self.weights.iter().position(|w| {
            r -= w;
            r <= 0.0
        });
        match drawn {
            Some(i) => self.likely.get(i).copied(),
            None => self.likely.last().copied(),
        }
    }

    /// Notes that piece was written, and says whether the answer's value
    /// is whole.
    pub fn wrote(&mut self, piece: &[u8]) -> bool {
        self.json.as_mut().is_some_and(|json| {
            json.feed(piece);
            json.complete()
        })
    }
}

/// The likeliest token, the first of those alike.
pub(super) fn likeliest(logits: &[f32]) -> u32 {
    let mut best = (0, logits.first().copied().unwrap_or(0.0));
    for (i, &x) in (0u32..).zip(logits) {
        if x > best.1 {
            best = (i, x);
        }
    }
    best.0
}

/// Puts the ids of the n likeliest tokens in out, likeliest first, ties by
/// id.
fn top(logits: &[f32], n: usize, out: &mut Vec<u32>) {
    let of = |id: u32| logits.get(id as usize).copied().unwrap_or(f32::MIN);
    let before = |a: &u32, b: &u32| of(*b).total_cmp(&of(*a)).then(a.cmp(b));
    let len = u32::try_from(logits.len()).unwrap_or(u32::MAX);
    out.clear();
    if n >= logits.len() {
        out.extend(0..len);
    } else if n > 0 {
        // Keeps up to twice as many, and drops the worse half when full.
        let mut floor = f32::NEG_INFINITY;
        for (id, &x) in (0..len).zip(logits) {
            if x < floor {
                continue;
            }
            out.push(id);
            if out.len() >= 2 * n.max(32) {
                out.select_nth_unstable_by(n - 1, before);
                out.truncate(n);
                floor = out.last().map_or(floor, |&id| of(id));
            }
        }
    }
    out.sort_unstable_by(before);
    out.truncate(n);
}

/// What an answer says so far, and how much of that can no longer change.
#[derive(Default)]
pub(super) struct Written {
    bytes: Vec<u8>,
    /// How many of the bytes were passed on.
    sent: usize,
    pub text: String,
}

impl Written {
    pub fn push(&mut self, piece: &[u8]) {
        self.bytes.extend_from_slice(piece);
    }

    /// Cuts the text before the first stop in it and says whether there
    /// was one.
    pub fn stop(&mut self, stops: &[String], last: usize) -> bool {
        // Only what the last piece may have ended is new.
        let longest = stops.iter().map(String::len).max().unwrap_or(0);
        let from = self.bytes.len().saturating_sub(last + longest);
        let new = self.bytes.get(from..).unwrap_or(&[]);
        let first = stops.iter().filter_map(|s| find(new, s.as_bytes())).min();
        if let Some(at) = first {
            self.bytes.truncate(from + at);
        }
        first.is_some()
    }

    /// How much of the text can't change any more: all of it but a last
    /// character still being written and an end that could be the start of
    /// a stop.
    pub fn settled(&self, stops: &[String]) -> usize {
        let whole = trim_partial(&self.bytes);
        let held = |s: &String| {
            let s = s.as_bytes();
            (1..s.len())
                .rev()
                .find(|&n| s.get(..n).is_some_and(|start| whole.ends_with(start)))
        };
        whole.len() - stops.iter().filter_map(held).max().unwrap_or(0)
    }

    /// How much of the text there is, less a last character the model
    /// hasn't finished writing.
    pub fn whole(&self) -> usize {
        trim_partial(&self.bytes).len()
    }

    /// Passes the text up to end on: adds it to the answer and returns what
    /// is new.
    pub fn settle(&mut self, end: usize) -> &str {
        let from = self.text.len();
        if let Some(new) = self.bytes.get(self.sent..end) {
            clean(new, &mut self.text);
            self.sent = end;
        }
        self.text.get(from..).unwrap_or("")
    }
}

impl fmt::Display for Written {
    /// The text as Go's %q writes it.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&super::quoted(&String::from_utf8_lossy(&self.bytes)))
    }
}

fn find(text: &[u8], what: &[u8]) -> Option<usize> {
    match what.len() {
        0 => Some(0),
        n => text.windows(n).position(|w| w == what),
    }
}

/// Drops a last character the model hasn't finished writing.
fn trim_partial(b: &[u8]) -> &[u8] {
    match std::str::from_utf8(b.get(b.len().saturating_sub(3)..).unwrap_or(b)) {
        Ok(_) => b,
        Err(_) => {
            // The start of the last character is within the last three
            // bytes, if it isn't whole.
            for n in 1..=b.len().min(3) {
                let (head, tail) = b.split_at(b.len() - n);
                match tail.first() {
                    Some(0x80..=0xbf) => continue,
                    Some(_) => {
                        let e = std::str::from_utf8(tail).err();
                        return match e.map(|e| (e.valid_up_to(), e.error_len())) {
                            Some((0, None)) => head,
                            _ => b,
                        };
                    }
                    None => return b,
                }
            }
            b
        }
    }
}

/// Appends b to out without control characters other than line breaks and
/// tabs, and with each run of invalid bytes replaced.
fn clean(b: &[u8], out: &mut String) {
    let mut broken = false;
    for chunk in b.utf8_chunks() {
        for c in chunk.valid().chars() {
            broken = false;
            if !c.is_control() || c == '\n' || c == '\t' {
                out.push(c);
            }
        }
        if !chunk.invalid().is_empty() && !broken {
            broken = true;
            out.push('\u{fffd}');
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use mimir_data::gorand::Pcg;

    fn stops(s: &[&str]) -> Vec<String> {
        s.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn a_stop_cuts_the_text_before_it() {
        for (text, stop, want) in [
            (
                "hello\nUser: next",
                &["\nUser:", "\nAssistant:"][..],
                "hello",
            ),
            ("hello", &["x"], "hello"),
            ("a</s>b[INST]", &["[INST]", "</s>"], "a"),
        ] {
            let mut w = Written::default();
            // However it is cut up, the stop is found.
            for part in text.as_bytes().chunks(3) {
                w.push(part);
                if w.stop(&stops(stop), part.len()) {
                    break;
                }
            }
            let end = w.whole();
            assert_eq!(w.settle(end), want, "{text:?}");
        }
    }

    #[test]
    fn a_text_that_may_still_change_is_held_back() {
        for (text, stop, want) in [
            (&b"hello"[..], &["\nUser:"][..], 5),
            (b"hello\nUs", &["\nUser:"], 5),
            (b"hello\nUser", &["\nUser:", "o\nUser:x"], 4),
            (b"caf\xc3", &[], 3),
            (b"\xe2\x82", &[], 0),
            (b"\xe2\x82\xac", &[], 3),
            (b"ab\xff", &[], 3),
        ] {
            let mut w = Written::default();
            w.push(text);
            assert_eq!(w.settled(&stops(stop)), want, "{text:?}");
        }
    }

    #[test]
    fn text_is_always_valid() {
        for (b, want) in [
            (&b"caf\xc3\xa9"[..], "café"),
            (b"caf\xc3", "caf"),
            (b"a\x00b\x07c\r\nd\te", "abc\nd\te"),
            (b"a\xff\xfeb", "a\u{fffd}b"),
            (b"", ""),
        ] {
            let mut w = Written::default();
            w.push(b);
            let end = w.whole();
            assert_eq!(w.settle(end), want, "{b:?}");
        }
    }

    /// However deep an answer nests, trying what comes next takes no
    /// longer: here all but one of many tokens don't fit.
    #[test]
    fn deep_answers_are_written_as_fast_as_flat_ones() {
        let lists = br##"{"type":"object","properties":{"a":{"$ref":"#/$defs/a"}},"$defs":{"a":{"type":"array","minItems":1,"items":{"$ref":"#/$defs/a"}}}}"##;
        let json = Some(JsonShape::new(lists).unwrap());
        let s = Sampling {
            temperature: 1.0,
            json,
            ..Sampling::default()
        };
        let mut tokens = vec!["]"; 50_000];
        tokens[40_000] = "[";
        let vocab = Vocab::of(&tokens);
        let logits = vec![0.0; tokens.len()];
        let (done, wait) = std::sync::mpsc::channel();
        let mut picker = Picker::new(&s, Rand::new(Pcg::new(1, 2)));
        std::thread::spawn(move || {
            assert!(!picker.wrote(br#"{"a":"#));
            assert!(!picker.wrote(&[b'['; 50_000]));
            let picked = [(); 3].map(|()| {
                let t = picker.pick(&logits, &vocab);
                picker.wrote(b"[");
                t
            });
            done.send(picked)
        });
        let picked = wait.recv_timeout(std::time::Duration::from_secs(2));
        assert_eq!(picked.unwrap(), [Some(40_000); 3]);
    }

    #[test]
    fn the_likeliest_come_first_and_ties_by_id() {
        let mut rng = Rand::new(Pcg::new(1, 2));
        let logits: Vec<f32> = (0..500).map(|_| rng.int_n(90) as f32).collect();
        let mut all: Vec<u32> = (0..500).collect();
        all.sort_by(|&a, &b| {
            let of = |i: u32| logits[i as usize];
            of(b).total_cmp(&of(a)).then(a.cmp(&b))
        });
        let mut out = Vec::new();
        for n in [0, 1, 7, 40, 64, 499, 500, 900] {
            top(&logits, n, &mut out);
            assert_eq!(out, all[..n.min(500)], "{n}");
        }
        assert_eq!(likeliest(&logits), all[0]);
        assert_eq!(likeliest(&[]), 0);
    }
}
