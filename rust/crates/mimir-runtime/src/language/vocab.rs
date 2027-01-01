// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! A model's tokens: text to them, and them to text.

use std::sync::mpsc::{channel, sync_channel, Receiver, Sender, SyncSender};
use std::sync::OnceLock;
use std::thread;

use aho_corasick::{AhoCorasick, AhoCorasickKind, MatchKind};
use ferrostat::map::Map;
use mim::tokenizer::Encoder;
use mim::{Sha256, Tokenizer, ValueRef};

use super::chat::Format;
use crate::cancel::Cancel;
use crate::error::{bad_weights, Error, Result};
use crate::safe;

/// Token types, as GGUF's tokenizer.ggml.token_type stores them.
const CONTROL: i64 = 3;
const USER_DEFINED: i64 = 4;

/// What the tokens of a language model spell, and how a text is spelled
/// with them.
///
/// The mim crate's tokenizer borrows the file it was read from, so it lives
/// on a thread of its own beside the file, which sleeps until a text is to
/// be split up. The thread ends with the model. What the tokens spell is
/// copied out here, where it is read for each token written.
pub(super) struct Vocab {
    ask: Sender<Job>,
    /// The bytes of the tokens, one after the other, and where each ends.
    pieces: Vec<u8>,
    ends: Vec<u32>,
    kinds: Vec<Kind>,
    markers: Markers,
    /// The most bytes of a text that one token stands for, or more.
    longest: usize,
    bos: u32,
    eos: u32,
    key: OnceLock<String>,
}

/// What a token is to an answer.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Text,
    /// Not written by an answer in a JSON shape.
    Marker,
    /// Ends an answer when the model writes it.
    End,
}

/// A part of a text to spell with tokens.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Part {
    /// The beginning-of-text token, if the model wants one.
    Start,
    Token(u32),
    Text(String),
}

struct Job {
    parts: Vec<Part>,
    cancel: Cancel,
    reply: SyncSender<Result<Vec<u32>>>,
}

/// The control and user-defined tokens, such as <|im_start|>, which a text
/// may hold as they are written. A model can have thousands of them, and a
/// long chat as many marks, so all are looked for in one pass.
pub(super) struct Markers {
    /// Finds them, the longest where several start alike. It takes tens of
    /// bytes for each byte of their texts, which a table of every step for
    /// every byte would take thousands for.
    find: AhoCorasick,
    /// The token of each, in the order it knows them.
    ids: Vec<u32>,
}

impl Markers {
    /// Those with these texts and ids. The least id of those spelled alike
    /// stands, as the first of them does in the file.
    fn new(mut all: Vec<(String, u32)>) -> Result<Markers> {
        all.sort_unstable();
        all.dedup_by(|b, a| a.0 == b.0);
        let find = AhoCorasick::builder()
            .match_kind(MatchKind::LeftmostLongest)
            .kind(Some(AhoCorasickKind::ContiguousNFA))
            .build(all.iter().map(|(text, _)| text))
            .map_err(|e| Error::BadWeights(format!("its control tokens: {e}")))?;
        Ok(Markers {
            find,
            ids: all.into_iter().map(|(_, id)| id).collect(),
        })
    }

    /// Adds text to parts, the markers in it as their tokens. It takes a
    /// time that grows with the length of the text and no more, and stops
    /// when cancel says so.
    fn split(&self, cancel: &Cancel, text: &str, parts: &mut Vec<Part>) -> Result<()> {
        let plain = |from: usize, to: usize| {
            let some = text.get(from..to).filter(|t| !t.is_empty());
            some.map(|t| Part::Text(t.to_owned()))
        };
        let mut from = 0;
        for m in self.find.find_iter(text) {
            cancel.check()?;
            parts.extend(plain(from, m.start()));
            let id = self.ids.get(m.pattern().as_usize());
            parts.extend(id.map(|id| Part::Token(*id)));
            from = m.end();
        }
        parts.extend(plain(from, text.len()));
        Ok(())
    }
}

/// What the tokenizer's thread says once it has read the file.
type Opened = Result<(Vocab, Format)>;

impl Vocab {
    /// Reads the tokenizer of a file, and the format its chats are in.
    pub fn open(map: &Map) -> Opened {
        let (ask, jobs) = channel();
        let (reply, opened) = sync_channel(1);
        let map = map.clone();
        thread::Builder::new()
            .name("mimir-tokenizer".into())
            .spawn(move || serve(&map, ask, &jobs, &reply))
            .map_err(|e| Error::Other(format!("start the tokenizer: {e}")))?;
        opened.recv().unwrap_or_else(|_| Err(gone()))
    }

    fn read(md: &mim::MetadataView<'_>, t: &Tokenizer<'_>, ask: Sender<Job>) -> Result<Vocab> {
        let mut v = Vocab {
            ask,
            pieces: Vec::new(),
            ends: Vec::with_capacity(t.vocab_size()),
            kinds: vec![Kind::Text; t.vocab_size()],
            markers: Markers::new(Vec::new())?,
            longest: 1,
            bos: t.bos(),
            eos: t.eos(),
            key: OnceLock::new(),
        };
        for id in (0u32..).take(t.vocab_size()) {
            // As the file spells it, which takes no fewer bytes than the
            // text a token is found in: spaces and the like take more.
            v.longest = v.longest.max(t.token(id).map_or(0, str::len));
            v.pieces.extend_from_slice(t.piece(id));
            let end = u32::try_from(v.pieces.len());
            v.ends
                .push(end.map_err(|_| Error::BadWeights("its tokens are too long".into()))?);
        }
        let mut markers = Vec::new();
        if let Some(ValueRef::Ints(types)) = md.get("tokenizer.ggml.token_type") {
            for ((id, kind), of) in (0u32..).zip(&mut v.kinds).zip(types.ints()) {
                let text = t.token(id).unwrap_or("");
                if !matches!(of, CONTROL | USER_DEFINED) || text.is_empty() {
                    continue;
                }
                *kind = if of == CONTROL {
                    Kind::End
                } else {
                    Kind::Marker
                };
                markers.push((text.to_owned(), id));
            }
        }
        v.markers = Markers::new(markers)?;
        Ok(v)
    }

    /// Spells parts, one after the other, unless cancel says stop.
    pub fn spell(&self, cancel: &Cancel, parts: Vec<Part>) -> Result<Vec<u32>> {
        let (reply, spelled) = sync_channel(1);
        let job = Job {
            parts,
            cancel: cancel.clone(),
            reply,
        };
        self.ask.send(job).map_err(|_| gone())?;
        spelled.recv().map_err(|_| gone())?
    }

    /// Adds text to parts, with the text of control and user-defined tokens
    /// as those tokens, as a chat's markers must be.
    pub fn marked(&self, cancel: &Cancel, text: &str, parts: &mut Vec<Part>) -> Result<()> {
        self.markers.split(cancel, text, parts)
    }

    /// Whether text is more than so many tokens however it is spelled, which
    /// is known without spelling it.
    pub fn is_past(&self, text: &str, tokens: usize) -> bool {
        text.len() > self.longest.saturating_mul(tokens)
    }

    pub fn len(&self) -> usize {
        self.ends.len()
    }

    pub fn eos(&self) -> u32 {
        self.eos
    }

    /// Whether an answer ends where the model writes id.
    pub fn ends(&self, id: u32) -> bool {
        id == self.eos || self.kinds.get(id as usize) == Some(&Kind::End)
    }

    /// The bytes a token stands for, which may be part of a character.
    pub fn piece(&self, id: u32) -> &[u8] {
        let end = |i: usize| self.ends.get(i).map_or(0, |e| *e as usize);
        let i = id as usize;
        let start = i.checked_sub(1).map_or(0, end);
        self.pieces.get(start..end(i)).unwrap_or(&[])
    }

    /// The bytes a token adds to an answer in a JSON shape, or none for one
    /// it can't hold.
    pub fn written(&self, id: u32) -> &[u8] {
        let text = self.kinds.get(id as usize) == Some(&Kind::Text);
        if !text || id == self.eos || id == self.bos {
            return &[];
        }
        self.piece(id)
    }

    /// Names the model's tokens: two models with the same key write the
    /// same text with the same token ids, so one can guess for the other.
    pub fn key(&self) -> &str {
        self.key.get_or_init(|| {
            let mut h = Sha256::new();
            for n in [self.len() as u32, self.bos, self.eos] {
                h.update(&n.to_le_bytes());
            }
            for n in &self.ends {
                h.update(&n.to_le_bytes());
            }
            h.update(&self.pieces);
            h.finish().iter().map(|b| format!("{b:02x}")).collect()
        })
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
impl Vocab {
    /// These tokens, all plain text, without a way to spell a text.
    pub fn of(tokens: &[&str]) -> Vocab {
        let mut v = Vocab {
            ask: channel().0,
            pieces: Vec::new(),
            ends: Vec::new(),
            kinds: vec![Kind::Text; tokens.len()],
            markers: Markers::new(Vec::new()).unwrap(),
            longest: tokens.iter().map(|t| t.len()).max().unwrap_or(1),
            bos: u32::MAX,
            eos: u32::MAX,
            key: OnceLock::new(),
        };
        for t in tokens {
            v.pieces.extend_from_slice(t.as_bytes());
            v.ends.push(v.pieces.len() as u32);
        }
        v
    }
}

/// The thread of a tokenizer: says what it opened, then spells texts until
/// the model is dropped.
fn serve(map: &Map, ask: Sender<Job>, jobs: &Receiver<Job>, opened: &SyncSender<Opened>) {
    let read = || -> Result<_> {
        let file = mim::File::parse(map.bytes()).map_err(|e| Error::BadWeights(e.to_string()))?;
        file.metadata()
            .map_err(|e| Error::BadWeights(e.to_string()))
    };
    let md = match read() {
        Ok(md) => md,
        Err(e) => return drop(opened.send(Err(e))),
    };
    let made = safe::run(
        || "reading a tokenizer".to_owned(),
        || match Tokenizer::new(&md) {
            Ok(t) => Ok((Vocab::read(&md, &t, ask)?, t)),
            Err(e) => bad_weights(format_args!("its tokenizer: {}", e.detail())),
        },
    );
    let (vocab, tokenizer) = match made {
        Ok(made) => made,
        Err(e) => return drop(opened.send(Err(e))),
    };
    let template = md.get_str("tokenizer.chat_template").unwrap_or("");
    let format = Format::of(template, |marker| {
        let mut tokens = (0u32..).take(tokenizer.vocab_size());
        tokens.any(|id| tokenizer.token(id) == Some(marker))
    });
    let _ = opened.send(Ok((vocab, format)));
    let mut encoder = Encoder::new();
    while let Ok(job) = jobs.recv() {
        let Job {
            parts,
            cancel,
            reply,
        } = job;
        let spelled = safe::run(
            || "splitting a text into tokens".to_owned(),
            || {
                let mut out = Vec::new();
                for part in &parts {
                    cancel.check()?;
                    match part {
                        Part::Start => tokenizer.encode("", true, &mut encoder, &mut out)?,
                        Part::Token(id) => out.push(*id),
                        Part::Text(t) => tokenizer.encode(t, false, &mut encoder, &mut out)?,
                    }
                }
                Ok(out)
            },
        );
        let _ = reply.send(spelled);
    }
}

fn gone() -> Error {
    Error::Other("runtime: the model's tokenizer stopped".into())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::time::{Duration, Instant};

    use mimir_data::gorand::{Pcg, Rand};

    use super::*;

    /// The markers of a text, each looked for in all that is left of it
    /// after every one found: slow, but plain to see.
    fn one_by_one(mut all: Vec<(String, u32)>, mut text: &str) -> Vec<Part> {
        all.sort_by(|(a, i), (b, j)| b.len().cmp(&a.len()).then(a.cmp(b)).then(i.cmp(j)));
        all.dedup_by(|b, a| a.0 == b.0);
        let mut parts = Vec::new();
        while !text.is_empty() {
            // The longest come first, so they win where two start alike.
            let next = all
                .iter()
                .filter_map(|(s, id)| text.find(s.as_str()).map(|at| (at, s.len(), *id)))
                .min_by_key(|(at, len, _)| (*at, usize::MAX - len));
            let Some((at, len, id)) = next else {
                parts.push(Part::Text(text.to_owned()));
                break;
            };
            let (before, from) = text.split_at(at);
            if !before.is_empty() {
                parts.push(Part::Text(before.to_owned()));
            }
            parts.push(Part::Token(id));
            text = from.get(len..).unwrap_or("");
        }
        parts
    }

    /// From 1 to most of these letters.
    fn word(rand: &mut Rand, letters: &[&str], most: usize) -> String {
        let n = 1 + rand.int_n(most);
        (0..n).map(|_| letters[rand.int_n(letters.len())]).collect()
    }

    /// Texts made of markers and pieces of them, where many markers begin
    /// alike, hold one another or are spelled the same.
    #[test]
    fn one_pass_finds_the_markers_that_looking_for_each_does() {
        const LETTERS: [&str; 8] = ["<", "|", "a", ">", "\n", " ", "\u{e9}", "\u{2581}"];
        let mut rand = Rand::new(Pcg::new(41, 6400));
        let (mut tokens, mut texts) = (0, 0);
        for round in 0..5000 {
            let letters = &LETTERS[..2 + round % 7];
            let mut markers: Vec<String> = Vec::new();
            for _ in 0..1 + rand.int_n(9) {
                let mut marker = word(&mut rand, letters, 4);
                // Some go on where another ends.
                if !markers.is_empty() && rand.int_n(2) == 0 {
                    marker.insert_str(0, &markers[rand.int_n(markers.len())]);
                }
                markers.push(marker);
            }
            let ids = rand.perm(markers.len()).into_iter().map(|id| id as u32);
            let all: Vec<_> = markers.iter().cloned().zip(ids).collect();
            let mut text = String::new();
            for _ in 0..rand.int_n(12) {
                let marker = &markers[rand.int_n(markers.len())];
                let some = marker.chars().count();
                let from = rand.int_n(some);
                match rand.int_n(3) {
                    0 => text.push_str(marker),
                    1 => text.extend(marker.chars().skip(from)),
                    _ => text.push_str(&word(&mut rand, letters, 2)),
                }
            }
            let mut got = Vec::new();
            let found = Markers::new(all.clone()).unwrap();
            found.split(&Cancel::new(), &text, &mut got).unwrap();
            tokens += got.iter().filter(|p| matches!(p, Part::Token(_))).count();
            texts += got.iter().filter(|p| matches!(p, Part::Text(_))).count();
            assert_eq!(got, one_by_one(all, &text), "{markers:?} in {text:?}");
        }
        assert!(tokens > 5000 && texts > 1000, "{tokens} and {texts}");
    }

    /// Markers as Gemma 3 has them, 6,400 with every run of line breaks and
    /// of spaces, in a chat of a megabyte with one after every letter.
    #[test]
    fn thousands_of_markers_are_found_in_one_pass() {
        let runs = (1..=31).flat_map(|n| ["\n".repeat(n), "\u{2581}".repeat(n)]);
        let unused = (0..6338).map(|i| format!("<unused{i}>"));
        let all: Vec<_> = runs.chain(unused).zip(0..).collect();
        assert_eq!(all.len(), 6400);
        let markers = Markers::new(all).unwrap();
        let takes = markers.find.memory_usage();
        assert!(takes < 2 << 20, "they take {takes} bytes");
        let text = "a\n".repeat(1 << 19);
        // One search after another would go on for hours.
        let soon = Cancel::until(Instant::now() + Duration::from_secs(8));
        let mut parts = Vec::new();
        markers.split(&soon, &text, &mut parts).unwrap();
        assert_eq!(parts.len(), 1 << 20);
        assert_eq!(parts[1], Part::Token(0));
    }

    #[test]
    fn a_text_is_left_when_its_caller_has_gone() {
        let markers = Markers::new(vec![("\n".into(), 7)]).unwrap();
        let cancel = Cancel::new();
        cancel.cancel();
        let got = markers.split(&cancel, "one\ntwo", &mut Vec::new());
        assert_eq!(got, Err(Error::Cancelled));
    }
}
