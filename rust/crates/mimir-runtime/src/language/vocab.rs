// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! A model's tokens: text to them, and them to text.

use std::sync::mpsc::{channel, sync_channel, Receiver, Sender, SyncSender};
use std::sync::OnceLock;
use std::thread;

use ferrostat::map::Map;
use mim::tokenizer::Encoder;
use mim::{Sha256, Tokenizer, ValueRef};

use super::chat::Format;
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
    /// The text of each control and user-defined token, such as
    /// <|im_start|>, and its id, the longest first.
    special: Vec<(String, u32)>,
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
pub(super) enum Part {
    /// The beginning-of-text token, if the model wants one.
    Start,
    Token(u32),
    Text(String),
}

struct Job {
    parts: Vec<Part>,
    reply: SyncSender<Result<Vec<u32>>>,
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
            special: Vec::new(),
            bos: t.bos(),
            eos: t.eos(),
            key: OnceLock::new(),
        };
        for id in (0u32..).take(t.vocab_size()) {
            v.pieces.extend_from_slice(t.piece(id));
            let end = u32::try_from(v.pieces.len());
            v.ends
                .push(end.map_err(|_| Error::BadWeights("its tokens are too long".into()))?);
        }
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
                v.special.push((text.to_owned(), id));
            }
        }
        // The first of those spelled alike stands, as in the file.
        v.special
            .sort_by(|(a, i), (b, j)| b.len().cmp(&a.len()).then(a.cmp(b)).then(i.cmp(j)));
        v.special.dedup_by(|b, a| a.0 == b.0);
        Ok(v)
    }

    /// Spells parts, one after the other.
    pub fn spell(&self, parts: Vec<Part>) -> Result<Vec<u32>> {
        let (reply, spelled) = sync_channel(1);
        self.ask.send(Job { parts, reply }).map_err(|_| gone())?;
        spelled.recv().map_err(|_| gone())?
    }

    /// Adds text to parts, with the text of control and user-defined tokens
    /// as those tokens, as a chat's markers must be.
    pub fn marked(&self, mut text: &str, parts: &mut Vec<Part>) {
        while !text.is_empty() {
            // The longest come first, so they win where two start alike.
            let next = self
                .special
                .iter()
                .filter_map(|(s, id)| text.find(s.as_str()).map(|at| (at, s.len(), *id)))
                .min_by_key(|(at, len, _)| (*at, usize::MAX - len));
            let Some((at, len, id)) = next else {
                parts.push(Part::Text(text.to_owned()));
                return;
            };
            let (before, from) = text.split_at(at);
            if !before.is_empty() {
                parts.push(Part::Text(before.to_owned()));
            }
            parts.push(Part::Token(id));
            text = from.get(len..).unwrap_or("");
        }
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
impl Vocab {
    /// These tokens, all plain text, without a way to spell a text.
    pub fn of(tokens: &[&str]) -> Vocab {
        let mut v = Vocab {
            ask: channel().0,
            pieces: Vec::new(),
            ends: Vec::new(),
            kinds: vec![Kind::Text; tokens.len()],
            special: Vec::new(),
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
    while let Ok(Job { parts, reply }) = jobs.recv() {
        let spelled = safe::run(
            || "splitting a text into tokens".to_owned(),
            || {
                let mut out = Vec::new();
                for part in &parts {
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
