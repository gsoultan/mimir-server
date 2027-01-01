// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Language models: they continue a prompt one token at a time.

mod chat;
mod engine;
mod sampling;
mod sequences;
mod shape;
#[cfg(test)]
mod tests;
mod vocab;

use std::sync::OnceLock;

use ferrostat::llm::Pretrained;
use ferrostat::map::Map;
use ferrostat::model::Model;
use mimir_data::gorand::{Pcg, Rand};

pub use chat::{plain_chat, Message, ROLE_ASSISTANT, ROLE_SYSTEM, ROLE_USER};
pub use sampling::{Generation, OnText, Sampling};
pub use shape::JsonShape;

use crate::cancel::Cancel;
use crate::error::{bad_input, bad_weights, Error, Result};
use crate::turn::Turn;
use chat::Format;
use engine::{of_the_fine_tune, Engine, Takes};
use sampling::{likeliest, Picker, Written};
use sequences::{common, Sequence, Sequences};
use vocab::{Part, Vocab};

/// How many answers a language model converted without slots writes at once.
/// Each has a cache of its own, so they interleave: a question asked while
/// others are answered starts at once rather than after them. More would
/// share the processors too thinly, so the rest wait their turn. A model
/// with slots writes as many answers at once as it has slots, in one run
/// per token.
const MAX_GENERATIONS: usize = 4;

/// The most slots a file may say it has, for each of which some memory is
/// taken when it is opened. It is also the most mim-import makes.
const MOST_SLOTS: usize = 1024;

/// The most tokens of one text [`LanguageModel::embed`] reads; the rest is
/// left out, as OpenAI's API does past its own limit.
pub const MAX_EMBED_TOKENS: usize = 512;

/// Says whether file is a Mimir Model file of a language model: a graph
/// that reads tokens at positions and answers logits, as the mim crate
/// builds for a GGUF model. It doesn't check that the model runs; see
/// [`LanguageModel::open`].
pub fn is_language_model(file: &[u8]) -> bool {
    mim::File::parse(file)
        .map_err(Error::from)
        .and_then(|f| engine::inputs(&f))
        .is_ok()
}

/// A loaded Mimir Model file of a language model. It is safe to ask from
/// many threads at once: it answers as many as it has slots, and the others
/// wait their turn.
pub struct LanguageModel {
    context: usize,
    format: Format,
    vocab: Vocab,
    sequences: Sequences,
    /// Its files, which its embedder is opened from.
    files: (Map, Option<Map>),
    /// Computes embeddings, one text after another; made on first use.
    embedder: OnceLock<Result<Turn<Pretrained>>>,
}

/// Which tokens a fine-tune reads, and which of them it learns to write.
pub type Learned = (Vec<u32>, Vec<bool>);

impl LanguageModel {
    /// Loads a Mimir Model file of a language model and its tokenizer.
    /// Fails with [`Error::BadWeights`] for a file that is not one or that
    /// can't be run.
    ///
    /// It takes none of the memory a chat does. Where that is more than
    /// computations may ever have (see [`crate::set_compute_budget`]), each
    /// chat fails with [`Error::MemoryBudget`], whose text says what to do;
    /// the model still makes embeddings and counts tokens.
    pub fn open(map: Map) -> Result<LanguageModel> {
        LanguageModel::load(map, None)
    }

    /// Loads a fine-tune: the language model of base with the LoRA adapter
    /// of adapter, a Mimir Model adapter file, applied to it. base_sha256
    /// is the lowercase hex SHA-256 of base, checked against the base the
    /// adapter names. Fails with [`Error::BadWeights`] for files that
    /// aren't these.
    pub fn open_fine_tune(base: Map, adapter: &Map, base_sha256: &str) -> Result<LanguageModel> {
        let read = |map: &Map| mim::File::parse(map.bytes()).map(|_| ());
        read(&base).map_err(|e| Error::BadWeights(e.to_string()))?;
        let fits = || -> Result<()> {
            let base = mim::File::parse(base.bytes())?;
            let lora = mim::File::parse(adapter.bytes())?;
            Ok(lora.lora()?.check_base(&base, Some(base_sha256))?)
        };
        fits().map_err(|e| of_the_fine_tune(&e))?;
        LanguageModel::load(base, Some(adapter.clone()))
    }

    fn load(map: Map, adapter: Option<Map>) -> Result<LanguageModel> {
        let file = mim::File::parse(map.bytes()).map_err(|e| Error::BadWeights(e.to_string()))?;
        let inputs = engine::inputs(&file)?;
        let md = file
            .metadata()
            .map_err(|e| Error::BadWeights(e.to_string()))?;
        let mut context = inputs.bound;
        let mut slots = MAX_GENERATIONS;
        if inputs.slots {
            // The cache holds the slots one after another, each a context
            // long.
            let n = match md.get("mim.slots") {
                Some(mim::ValueRef::Int(n)) => n,
                Some(mim::ValueRef::Uint(n)) => i64::try_from(n).unwrap_or(0),
                _ => 0,
            };
            slots = usize::try_from(n).unwrap_or(0);
            if !(2..=MOST_SLOTS).contains(&slots) || context % slots != 0 {
                return bad_weights(format_args!(
                    "a cache of {context} positions doesn't split into {n} slots"
                ));
            }
            context /= slots;
        }
        let (vocab, format) = Vocab::open(&map)?;
        let sequences = if inputs.slots && adapter.is_none() {
            let model = Model::from_map(map.clone()).map_err(|e| Error::from(e).of_weights())?;
            let takes = Takes::of_graph(&file, slots).map_err(Error::of_weights)?;
            Sequences::together(model, takes, context, slots)
        } else {
            let engine = Engine::open(&map, adapter.as_ref()).map_err(Error::of_weights)?;
            context = engine.longest(context);
            Sequences::apart(engine, context, slots)
        };
        Ok(LanguageModel {
            context,
            format,
            vocab,
            sequences,
            files: (map, adapter),
            embedder: OnceLock::new(),
        })
    }

    /// The tokens of text. With special set, the text of control and
    /// user-defined tokens becomes those tokens, as a chat's markers must;
    /// with start, the beginning-of-text token comes first, if the model
    /// wants one.
    fn encode(&self, text: &str, special: bool, start: bool) -> Result<Vec<u32>> {
        self.encode_until(&Cancel::new(), text, special, start)
    }

    /// [`encode`](Self::encode), unless cancel says stop.
    fn encode_until(
        &self,
        cancel: &Cancel,
        text: &str,
        special: bool,
        start: bool,
    ) -> Result<Vec<u32>> {
        let mut parts = Vec::new();
        if start {
            parts.push(Part::Start);
        }
        if special {
            self.vocab.marked(cancel, text, &mut parts)?;
        } else {
            parts.push(Part::Text(text.to_owned()));
        }
        self.vocab.spell(cancel, parts)
    }

    /// The tokens of a text for the model to go on with. One that can't fit
    /// however it is spelled is refused before the work.
    fn prompt(&self, cancel: &Cancel, text: &str, special: bool) -> Result<Vec<u32>> {
        if self.vocab.is_past(text, self.context) {
            return Err(Error::FarTooLong {
                max: self.context - 1,
            });
        }
        self.encode_until(cancel, text, special, true)
    }

    /// How many tokens text is to the model.
    pub fn count(&self, text: &str) -> Result<usize> {
        Ok(self.encode(text, false, false)?.len())
    }

    /// The most tokens the model reads and writes in one generation,
    /// prompt included.
    pub fn context(&self) -> usize {
        self.context
    }

    /// How many answers the model writes at once; more wait their turn.
    pub fn slots(&self) -> usize {
        self.sequences.len()
    }

    /// Whether the model writes the answers it writes at once in one run
    /// per token, rather than in turns.
    pub fn batched(&self) -> bool {
        self.sequences.batched()
    }

    /// Names the chat format the model is written to in: chatml, qwen3,
    /// phi4, llama3, zephyr, phi3, inst, gemma or plain.
    pub fn chat_format(&self) -> &'static str {
        self.format.name()
    }

    /// Names the model's tokens; see [`Vocab::key`].
    pub(crate) fn vocab_key(&self) -> &str {
        self.vocab.key()
    }

    /// Writes the model's next turn in a chat. messages must end with a
    /// user message; a system message, if any, comes first. Fails with
    /// [`Error::BadInput`] or [`Error::TooLong`] for a chat that doesn't
    /// fit the model.
    pub fn chat(
        &self,
        cancel: &Cancel,
        messages: &[Message],
        mut s: Sampling<'_>,
    ) -> Result<Generation> {
        if messages.last().is_none_or(|m| m.role != ROLE_USER) {
            return bad_input("a chat must end with a user message");
        }
        for (i, m) in messages.iter().enumerate() {
            match m.role.as_str() {
                ROLE_SYSTEM if i != 0 => {
                    return bad_input("only the first message can be the instructions")
                }
                ROLE_SYSTEM | ROLE_USER | ROLE_ASSISTANT => {}
                role => {
                    let role = quoted(role);
                    return bad_input(format!(
                        "a message's role is system, user or assistant, not {role}"
                    ));
                }
            }
        }
        let stops = self.format.stops().iter().map(|&s| s.to_owned());
        s.stop.extend(stops);
        let ids = self.prompt(cancel, &self.format.render(messages), true)?;
        self.go_on(cancel, ids, s)
    }

    /// The tokens of a chat as the model reads it, written in its chat
    /// format, and which of them are the assistant's answers: the tokens a
    /// fine-tune learns to write, each answer up to and including the
    /// marker that ends its turn. Unlike [`chat`](Self::chat), it takes any
    /// order of user and assistant messages.
    pub fn chat_tokens(&self, messages: &[Message]) -> Result<Learned> {
        let mut ids = self.encode("", true, true)?;
        let mut learn = vec![false; ids.len()];
        let mut add = |text: &str, learned: bool| -> Result<()> {
            ids.extend(self.encode(text, true, false)?);
            learn.resize(ids.len(), learned);
            Ok(())
        };
        let reply = self.format.reply();
        for (role, turn) in self.format.turns(messages) {
            match turn.strip_prefix(reply) {
                Some(answer) if role == ROLE_ASSISTANT => {
                    add(reply, false)?;
                    add(answer, true)?;
                }
                _ => add(&turn, false)?,
            }
        }
        Ok((ids, learn))
    }

    /// The tokens of a prompt followed by its completion and the
    /// end-of-text token, and which of them are the completion's, the
    /// tokens a fine-tune learns to write. Without a completion, every
    /// token of the prompt is learned: it is a passage of text to write
    /// like.
    pub fn completion_tokens(&self, prompt: &str, completion: &str) -> Result<Learned> {
        let mut ids = self.encode(prompt, false, true)?;
        let mut learn = vec![completion.is_empty(); ids.len()];
        if !completion.is_empty() {
            ids.extend(self.encode(completion, false, false)?);
        }
        if (self.vocab.eos() as usize) < self.vocab.len() {
            ids.push(self.vocab.eos());
        }
        learn.resize(ids.len(), true);
        Ok((ids, learn))
    }

    /// An embedding of each text: the mean of the model's last hidden
    /// states over the text's tokens, scaled to length 1, so the dot
    /// product of two says how alike the texts are. A fine-tune embeds with
    /// its adapter. Also returns how many tokens it read in all.
    pub fn embed(&self, cancel: &Cancel, texts: &[&str]) -> Result<(Vec<Vec<f32>>, usize)> {
        let embedder = self.embedder.get_or_init(|| self.open_embedder());
        embedder
            .as_ref()
            .map_err(Error::clone)?
            .take(cancel, "embedding texts", |m| {
                let mut tokens = 0;
                let mut out = Vec::with_capacity(texts.len());
                for text in texts {
                    cancel.check()?;
                    if text.trim().is_empty() {
                        return bad_input("an empty text has no embedding");
                    }
                    let mut ids = self.encode_until(cancel, text, false, true)?;
                    ids.truncate(MAX_EMBED_TOKENS);
                    out.push(m.embedding(&ids)?);
                    tokens += ids.len();
                }
                Ok((out, tokens))
            })
    }

    /// The model that makes embeddings: the layers of the file, with the
    /// adapter's pairs. It shares the file's weights.
    fn open_embedder(&self) -> Result<Turn<Pretrained>> {
        let (map, adapter) = &self.files;
        match engine::own(map.clone(), adapter.as_ref()) {
            Ok(m) => Ok(Turn::new(m, Pretrained::fork)),
            Err(e) if adapter.is_some() => Err(e),
            Err(e) => bad_input(format!("this model can't make embeddings: {e}")),
        }
    }

    /// Continues prompt. Fails with [`Error::BadInput`] for an empty
    /// prompt and [`Error::TooLong`] for one longer than the model's
    /// context. Once cancelled, it stops at the next token.
    pub fn generate(&self, cancel: &Cancel, prompt: &str, s: Sampling<'_>) -> Result<Generation> {
        let ids = self.prompt(cancel, prompt, false)?;
        if ids.is_empty() || prompt.is_empty() {
            return bad_input("the prompt is empty");
        }
        self.go_on(cancel, ids, s)
    }

    /// Continues the tokens of a prompt.
    fn go_on(&self, cancel: &Cancel, ids: Vec<u32>, s: Sampling<'_>) -> Result<Generation> {
        if ids.len() >= self.context {
            return Err(Error::TooLong {
                tokens: ids.len(),
                max: self.context - 1,
            });
        }
        let most = ids.len().saturating_add(s.max_tokens).min(self.context);
        let sequence = self.sequences.acquire(cancel, &ids, most)?;
        Answer::new(self, sequence, ids, s).write(cancel)
    }

    /// Puts up to n tokens in out that likely come after history, the
    /// likeliest token each time, as a helper model's guesses at what
    /// another model writes next. seq is the helper's sequence, which it
    /// brings up to history first.
    fn guess(
        &self,
        cancel: &Cancel,
        seq: &mut Sequence<'_>,
        history: &[u32],
        n: usize,
        logits: &mut Vec<f32>,
        out: &mut Vec<u32>,
    ) -> Result<()> {
        if n == 0 || history.len() + n > self.context {
            return Ok(());
        }
        seq.rewind(common(seq.tokens(), history).min(history.len().saturating_sub(1)));
        let new = history.get(seq.tokens().len()..).unwrap_or(&[]);
        seq.feed(cancel, new, false, logits)?;
        loop {
            let t = likeliest(logits);
            if self.vocab.ends(t) {
                return Ok(());
            }
            out.push(t);
            if out.len() == n {
                return Ok(());
            }
            seq.feed(cancel, &[t], false, logits)?;
        }
    }
}

/// An answer while it is written.
struct Answer<'m, 's> {
    model: &'m LanguageModel,
    sequence: Sequence<'m>,
    /// The prompt and the tokens written.
    history: Vec<u32>,
    picker: Picker,
    s: Sampling<'s>,
    written: Written,
    g: Generation,
}

impl<'m, 's> Answer<'m, 's> {
    fn new(
        model: &'m LanguageModel,
        sequence: Sequence<'m>,
        prompt: Vec<u32>,
        mut s: Sampling<'s>,
    ) -> Answer<'m, 's> {
        if s.json.is_some() {
            // The shape decides where the answer ends; a stop in a JSON
            // string would cut it short.
            s.stop.clear();
        }
        Answer {
            g: Generation {
                prompt_tokens: prompt.len(),
                cached_tokens: sequence.tokens().len(),
                context: model.context,
                ..Generation::default()
            },
            picker: Picker::new(&s, Rand::new(Pcg::new(s.seed, 0x006d_696d_6972))),
            model,
            sequence,
            history: prompt,
            s,
            written: Written::default(),
        }
    }

    /// Writes the answer. Each round reads the tokens not yet read, and the
    /// helper's guesses at the ones after them, in one run. The model's own
    /// choice after each guess it agrees with is that guess, so those
    /// tokens cost no run of their own; the first choice it doesn't agree
    /// with, or the one after the last guess, is read in the next round.
    fn write(mut self, cancel: &Cancel) -> Result<Generation> {
        let helper = self.s.helper.take();
        let mut helper = helper.as_deref().and_then(|h| {
            let most = self.history.len().saturating_add(self.s.max_tokens);
            let most = most.min(h.context);
            // A helper that is busy or fails only makes the answer slower.
            let seq = h.sequences.try_acquire(&self.history, most)?.ok()?;
            Some((h, seq))
        });
        let (mut logits, mut theirs) = (Vec::new(), Vec::new());
        let mut guesses = Vec::new();
        let mut done = self.g.generated_tokens >= self.s.max_tokens;
        while !done {
            guesses.clear();
            if let (Some((h, seq)), true) = (&mut helper, self.g.generated_tokens > 0) {
                let n = self.room();
                if h.guess(cancel, seq, &self.history, n, &mut theirs, &mut guesses)
                    .is_err()
                {
                    guesses.clear();
                    helper = None;
                }
            }
            done = self.round(cancel, &guesses, &mut logits)?;
        }
        let end = self.written.whole();
        self.pass_on(end)?;
        self.g.text = self.written.text;
        Ok(self.g)
    }

    /// How many tokens a helper may guess ahead.
    fn room(&self) -> usize {
        let context = self.model.context.saturating_sub(self.history.len() + 1);
        let left = self.s.max_tokens - self.g.generated_tokens;
        self.s.guesses.min(context).min(left.saturating_sub(1))
    }

    /// Reads what wasn't read yet and guesses, writes the tokens that
    /// follow, and says whether the answer ends there.
    fn round(&mut self, cancel: &Cancel, guesses: &[u32], logits: &mut Vec<f32>) -> Result<bool> {
        let from = self.sequence.tokens().len();
        let mut feed = self.history.get(from..).unwrap_or(&[]).to_vec();
        let new = feed.len();
        feed.extend_from_slice(guesses);
        self.sequence
            .feed(cancel, &feed, !guesses.is_empty(), logits)?;
        self.g.guessed_tokens += guesses.len();
        let (rows, first) = if guesses.is_empty() {
            (1, 0)
        } else {
            (feed.len(), new.saturating_sub(1))
        };
        let width = logits.len() / rows;
        let rows = logits.chunks_exact(width.max(1)).skip(first);
        let done = self.follow(rows, guesses)?;
        // The cache holds the guesses past the first the model didn't agree
        // with; the next round reads over them.
        self.sequence.rewind(self.history.len().saturating_sub(1));
        Ok(done)
    }

    /// Writes the token each row of logits picks, for as long as the
    /// guesses were right, and says whether the answer ends there.
    fn follow<'r>(
        &mut self,
        rows: impl Iterator<Item = &'r [f32]>,
        guesses: &[u32],
    ) -> Result<bool> {
        let mut guesses = guesses.iter();
        for row in rows {
            let vocab = &self.model.vocab;
            let Some(t) = self.picker.pick(row, vocab) else {
                let text = &self.written;
                return Err(Error::Other(format!(
                    "runtime: no token continues the JSON answer {text}"
                )));
            };
            if self.emit(t)? {
                return Ok(true);
            }
            if guesses.next() != Some(&t) {
                break;
            }
            self.g.accepted_tokens += 1;
        }
        Ok(false)
    }

    /// Adds token t to the answer and says whether the answer ends there.
    fn emit(&mut self, t: u32) -> Result<bool> {
        let vocab = &self.model.vocab;
        if vocab.ends(t) {
            self.g.finished = true;
            return Ok(true);
        }
        let piece = vocab.piece(t);
        self.written.push(piece);
        self.history.push(t);
        self.g.generated_tokens += 1;
        if self.picker.wrote(piece) || self.written.stop(&self.s.stop, piece.len()) {
            self.g.finished = true;
            return Ok(true);
        }
        let end = self.written.settled(&self.s.stop);
        self.pass_on(end)?;
        let full = self.history.len() > self.model.context;
        Ok(full || self.g.generated_tokens == self.s.max_tokens)
    }

    /// Passes on the text up to end, which can no longer change.
    fn pass_on(&mut self, end: usize) -> Result<()> {
        let new = self.written.settle(end);
        match &mut self.s.on_text {
            Some(tell) if !new.is_empty() => tell(new),
            _ => Ok(()),
        }
    }
}

/// s between quotes, as Go's %q writes it.
pub(crate) fn quoted(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\x07' => out.push_str("\\a"),
            '\x08' => out.push_str("\\b"),
            '\x0b' => out.push_str("\\v"),
            '\x0c' => out.push_str("\\f"),
            c if (c as u32) < 0x20 || c == '\x7f' => {
                out.push_str(&format!("\\x{:02x}", c as u32));
            }
            c if c.is_control() => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}
