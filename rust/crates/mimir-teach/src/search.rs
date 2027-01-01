// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Teaching a document search model, or a re-ranker, from a table's text: a
//! small BERT taught from nothing, with a vocabulary learned from the passages
//! and questions, and written as a BERT converted from Hugging Face is.

use std::collections::HashSet;
use std::hash::{Hash, Hasher};
use std::ops::Range;

use ferrostat::map::Map;
use ferrostat::nn::loss::bce_with_logits;
use ferrostat::nn::optim::Optimizer;
use ferrostat::nn::{Activation, LayerNorm, Linear, Module, TransformerBlock};
use ferrostat::random::Rng;
use ferrostat::tensor::{Tape, Tensor, Var};
use ferrostat::text::{build_vocab, BertConfig, Encoder, Tokenizer, CLS, SEP};
use mim::{Metadata, Value};
use mimir_arch::learner::go_on;
use mimir_arch::{Cells, Watch};
use mimir_data::gorand::{Pcg, Rand};

use crate::error::{too_big, Error, Result};
use crate::media::layers::unit;
use crate::parts::{Memory, Paired, FIRST, ROWS, SECOND};
use crate::report::Taught;
use crate::weights::{normal, Named};

/// The most examples it learns from.
const MAX_EXAMPLES: usize = 50_000;
/// The most examples kept aside to score on.
const MAX_HELD: usize = 500;
/// The most passages a search is scored over.
const MAX_SCORED: usize = 2_000;
/// The fewest examples it learns from.
const MIN_EXAMPLES: usize = 8;
/// From this many examples on, it teaches BERT-mini, not BERT-tiny.
const LARGE: usize = 2_000;

const SEED: u64 = 42;
const VOCAB: usize = 8_000;
/// The most tokens of a text, or of a question and passage together.
const CONTEXT: usize = 128;
const BATCH: usize = 32;
const LEARNING_RATE: f64 = 5e-4;
/// The softmax over a batch's passages divides by this.
const TEMPERATURE: f32 = 0.05;
/// The passages of other questions each question of a re-ranker reads.
const NEGATIVES: usize = 3;
const EPS: f64 = 1e-12;
/// How a model pools its tokens.
const MEAN: i64 = 1;
const RANK: i64 = 4;

/// A question and the passage that answers it.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Example {
    query: String,
    passage: String,
}

/// Teaches a search model from the passages of the column picked as the
/// answer and the questions in the first text column beside it; without
/// questions, from the passages alone. With rerank set the model reads a
/// question and a passage together and says how well they fit. It scores
/// the model on the examples kept aside: how often a search finds a
/// question's own passage first of up to 2,000, or how often a re-ranker
/// puts it first of 10.
pub fn teach(cells: &Cells, rerank: bool, watch: &dyn Watch) -> Result<Taught> {
    let mut ex = examples(cells)?;
    let mut r = Rand::new(Pcg::new(SEED, 0));
    r.shuffle(&mut ex);
    let held = if ex.len() >= 40 {
        (ex.len() / 10).min(MAX_HELD)
    } else {
        0
    };
    let (test, learn) = ex.split_at(held);
    let o = Options {
        rerank,
        shape: if learn.len() >= LARGE {
            BertConfig::MINI
        } else {
            BertConfig::TINY
        },
        epochs: (3_000 / (learn.len() / BATCH).max(1)).clamp(5, 40),
    };
    let texts: Vec<&str> = ex.iter().map(|e| e.passage.as_str()).collect();
    watch.progress(0, o.epochs);
    let file = teach_bert(learn, &texts, &o, watch).map_err(|e| match e {
        e @ (Error::Stopped | Error::Table(_)) => e,
        e => Error::Table(e.to_string()),
    })?;
    let mut got = Taught {
        file,
        examples: learn.len(),
        held,
        accuracy: 0.0,
    };
    if held > 0 {
        got.accuracy = score(&got.file, test, &ex, rerank, &mut r)?;
    }
    Ok(got)
}

/// The examples of a table: each question beside its passage, or runs of
/// words cut out of the passages as their questions.
fn examples(cells: &Cells) -> Result<Vec<Example>> {
    let Some(p) = cells.find(&cells.target) else {
        return table("pick the column of passages, like answers or articles".into());
    };
    let text =
        |(j, h): &(usize, &String)| *j != p && cells.kinds.get(*h).is_some_and(|k| k == "text");
    let q = cells.header.iter().enumerate().find(text).map(|(j, _)| j);
    let mut out = match q {
        None => {
            let passages = cells.rows.iter().filter_map(|r| r.get(p));
            let passages: Vec<&str> = passages
                .filter(|s| !s.trim().is_empty())
                .map(String::as_str)
                .collect();
            self_examples(&passages, SEED)
        }
        Some(q) => asked(cells, q, p),
    };
    if out.len() < MIN_EXAMPLES {
        let n = out.len();
        return table(match q {
            None => format!("it found {n} passages of 8 words or more to learn from, and needs at least {MIN_EXAMPLES}; a column of questions beside them helps most"),
            Some(_) => format!("it found {n} questions with a passage to learn from, and needs at least {MIN_EXAMPLES}"),
        });
    }
    out.truncate(MAX_EXAMPLES);
    Ok(out)
}

fn table<T>(message: String) -> Result<T> {
    Err(Error::Table(message))
}

/// The questions of column q beside the passages of column p, trimmed,
/// without blanks or repeats.
fn asked(cells: &Cells, q: usize, p: usize) -> Vec<Example> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for r in &cells.rows {
        let (Some(query), Some(passage)) = (r.get(q), r.get(p)) else {
            continue;
        };
        let (query, passage) = (query.trim(), passage.trim());
        if query.is_empty() || passage.is_empty() || !seen.insert((query, passage)) {
            continue;
        }
        out.push(Example {
            query: query.to_owned(),
            passage: passage.to_owned(),
        });
    }
    out
}

/// Examples made from passages alone: from each passage of 8 words or more, a
/// run of a sixth of its words, 3 to 32, is the question and the rest the
/// passage.
fn self_examples(passages: &[&str], seed: u64) -> Vec<Example> {
    let mut r = Rand::new(Pcg::new(seed, 0xc102e));
    let mut out = Vec::new();
    for p in passages {
        let words: Vec<&str> = p.split_whitespace().collect();
        if words.len() < 8 {
            continue;
        }
        let n = (words.len() / 6).clamp(3, 32);
        let at = r.int_n(words.len() - n + 1);
        let (before, rest) = words.split_at(at);
        let (run, after) = rest.split_at(n);
        let passage: Vec<&str> = before.iter().chain(after).copied().collect();
        out.push(Example {
            query: run.join(" "),
            passage: passage.join(" "),
        });
    }
    out
}

/// How a model is taught.
struct Options {
    rerank: bool,
    shape: BertConfig,
    epochs: usize,
}

/// Teaches a BERT from the examples, with a vocabulary learned from them and
/// from texts too, and returns its file. Each step is taken in parts that
/// fit the memory the run may use, as [`Memory`] says.
fn teach_bert(
    examples: &[Example],
    texts: &[&str],
    o: &Options,
    watch: &dyn Watch,
) -> Result<Vec<u8>> {
    let ex: Vec<&Example> = examples
        .iter()
        .filter(|e| !e.query.trim().is_empty() && !e.passage.trim().is_empty())
        .collect();
    if ex.len() < MIN_EXAMPLES {
        return Err(Error::Other(format!(
            "it needs at least {MIN_EXAMPLES} questions with a passage to learn from"
        )));
    }
    let held = ex
        .iter()
        .map(|e| e.query.len() + e.passage.len())
        .sum::<usize>()
        + texts.iter().map(|s| s.len()).sum::<usize>();
    let tok = Tokenizer::new(&vocabulary(&ex, texts, watch.budget(), held)?);
    let mut tape = Tape::new();
    let mut net = Bert::new(&mut tape, o, tok.vocab().len(), tok.pad_id())?;
    let mut t = Teacher {
        tok: &tok,
        rng: Rand::new(Pcg::new(SEED, 0x5eed)),
    };
    let mut mem = Memory::new(watch, &tape, held)?;
    t.measure(&mut mem, &mut tape, &mut net, o.rerank)?;
    let mut opt = Optimizer::adamw(LEARNING_RATE).clip_grad_norm(1.0);
    for epoch in 0..o.epochs {
        let order = t.rng.perm(ex.len());
        let mut steps = 0;
        for part in order.chunks(BATCH) {
            if part.len() < 2 {
                break;
            }
            go_on(watch)?;
            let part: Vec<&Example> = part.iter().filter_map(|&i| ex.get(i).copied()).collect();
            let v = if o.rerank {
                t.rank_step(&mut mem, &mut tape, &mut net, &part, &ex)?
            } else {
                t.embed_step(&mut mem, &mut tape, &mut net, &part)?
            };
            if v.is_nan() {
                return Err(Error::Other(
                    "embed: teach: the loss became NaN; try a smaller learning rate".into(),
                ));
            }
            opt.step(&mut tape)?;
            tape.zero_grad();
            tape.reset();
            steps += 1;
        }
        if steps > 0 {
            watch.progress(epoch + 1, o.epochs);
        }
    }
    net.file(&tape, &metadata(o, tok.vocab()))
}

/// What counting the words of texts for a vocabulary takes for each word
/// it hasn't seen before, at the most.
const PER_WORD: usize = 256;
/// Texts are counted in pieces of at most this many bytes, so that the
/// words of one piece are never many at once.
const PIECE: usize = 1 << 20;

/// The vocabulary of the examples and texts. With a budget, only as many
/// of them are counted as leave what their different words take within
/// what the run may use beside the held bytes: the vocabulary of the most
/// common words is then learned from the first of them, and the words of
/// the rest are read in pieces of those.
fn vocabulary(
    ex: &[&Example],
    texts: &[&str],
    budget: Option<usize>,
    held: usize,
) -> Result<Vec<String>> {
    let all = ex
        .iter()
        .flat_map(|e| [e.query.as_str(), e.passage.as_str()])
        .chain(texts.iter().copied());
    let size: usize = ex
        .iter()
        .map(|e| e.query.len() + e.passage.len())
        .sum::<usize>()
        + texts.iter().map(|s| s.len()).sum::<usize>();
    let room = budget.map(|b| b.saturating_sub(held) / 2);
    let corpus: Vec<&str> = match room {
        // Fewer words than half the bytes fit in any case.
        Some(room) if (size / 2).saturating_mul(PER_WORD) > room => counted(all, room),
        _ => all.collect(),
    };
    if corpus.is_empty() {
        return Err(too_big());
    }
    Ok(build_vocab(&corpus, VOCAB)?)
}

/// The texts, in pieces cut at spaces, up to the first whose different
/// words would take more than room bytes to count.
fn counted<'s>(texts: impl Iterator<Item = &'s str>, room: usize) -> Vec<&'s str> {
    let words = Tokenizer::new::<&str>(&[]);
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for piece in texts.flat_map(pieces) {
        for w in words.words(piece) {
            let mut h = std::hash::DefaultHasher::new();
            w.hash(&mut h);
            seen.insert(h.finish());
        }
        if seen.len().saturating_mul(PER_WORD) > room {
            break;
        }
        out.push(piece);
    }
    out
}

/// s in pieces of at most [`PIECE`] bytes, each cut after a space where
/// it has one, so that no word is cut in two.
fn pieces(mut s: &str) -> impl Iterator<Item = &str> {
    std::iter::from_fn(move || {
        if s.is_empty() {
            return None;
        }
        let mut end = s.len().min(PIECE);
        while !s.is_char_boundary(end) {
            end -= 1;
        }
        if end < s.len() {
            if let Some(space) = s.get(..end).and_then(|head| head.rfind(' ')) {
                end = space + 1;
            }
        }
        let (head, tail) = s.split_at_checked(end)?;
        s = tail;
        Some(head)
    })
}

/// What a teaching run reads texts with, and draws its order and the
/// passages of other questions from.
struct Teacher<'a> {
    tok: &'a Tokenizer,
    rng: Rand,
}

impl Teacher<'_> {
    /// The ids of the first most tokens of s.
    fn ids(&self, s: &str, most: usize) -> Vec<u32> {
        let mut row = self.single_of(s, most + 2);
        row.pop();
        row.get(1..).map(<[u32]>::to_vec).unwrap_or_default()
    }

    /// `[CLS]`, the first tokens of a text and `[SEP]`, length tokens at
    /// the most.
    fn single_of(&self, s: &str, length: usize) -> Vec<u32> {
        let mut row = self.tok.encode(s, length);
        // Padding is never one of a text's own tokens.
        while row.last() == Some(&self.tok.pad_id()) {
            row.pop();
        }
        row
    }

    /// `[CLS]`, a text's tokens and `[SEP]`.
    fn single(&self, s: &str) -> Vec<u32> {
        self.single_of(s, CONTEXT)
    }

    /// `[CLS]` question `[SEP]` passage `[SEP]`, the longer of the two cut
    /// first to fit. Neither keeps more than [`CONTEXT`] tokens in any
    /// case, so reading only so many of each changes nothing.
    fn pair(&self, q: &str, p: &str) -> Vec<u32> {
        let (mut a, mut b) = (self.ids(q, CONTEXT), self.ids(p, CONTEXT));
        while a.len() + b.len() + 3 > CONTEXT {
            if a.len() > b.len() {
                a.pop();
            } else {
                b.pop();
            }
        }
        let (cls, sep) = (self.tok.id(CLS), self.tok.id(SEP));
        let mut out = Vec::with_capacity(a.len() + b.len() + 3);
        out.push(cls);
        out.extend(a);
        out.push(sep);
        out.extend(b);
        out.push(sep);
        out
    }

    /// Learns what the largest part of a step takes: a question with its
    /// passages, or a text, of [`CONTEXT`] tokens each.
    fn measure(
        &self,
        mem: &mut Memory,
        tape: &mut Tape<f32>,
        net: &mut Bert,
        rerank: bool,
    ) -> Result<()> {
        let longest = vec![self.tok.id(CLS); CONTEXT];
        if rerank {
            let rows = vec![longest; NEGATIVES + 1];
            let labels = labels(1);
            return mem.measure(tape, ROWS, |tape| rank_loss(tape, net, &rows, &labels));
        }
        let rows = [longest];
        for side in [FIRST, SECOND] {
            mem.measure(tape, side, |tape| embed(tape, net, &rows))?;
        }
        Ok(())
    }

    /// One step of a search model, in parts when the whole batch doesn't
    /// fit: CLIP's loss over questions and their passages, each question's
    /// softmax over the batch's passages, and each passage's over its
    /// questions.
    fn embed_step(
        &self,
        mem: &mut Memory,
        tape: &mut Tape<f32>,
        net: &mut Bert,
        part: &[&Example],
    ) -> Result<f32> {
        let side = |pick: fn(&Example) -> &str| -> Vec<Vec<u32>> {
            part.iter().map(|e| self.single(pick(e))).collect()
        };
        let mut both = Both {
            net,
            sides: [side(|e| &e.query), side(|e| &e.passage)],
        };
        mem.step_paired(tape, [part.len(); 2], &mut both)
    }

    /// One step of a re-ranker, some questions at a time when the whole
    /// batch doesn't fit. The passages of other questions are drawn for the
    /// whole batch first, in the order they always were.
    fn rank_step(
        &mut self,
        mem: &mut Memory,
        tape: &mut Tape<f32>,
        net: &mut Bert,
        part: &[&Example],
        all: &[&Example],
    ) -> Result<f32> {
        let k = NEGATIVES + 1;
        let mut rows = Vec::with_capacity(part.len() * k);
        for e in part {
            rows.push(self.pair(&e.query, &e.passage));
            for _ in 0..NEGATIVES {
                let other = self.other_passage(all, &e.passage);
                rows.push(self.pair(&e.query, other));
            }
        }
        let labels = labels(part.len());
        let each = vec![1.0; part.len()];
        mem.step(tape, &each, |tape, qs| {
            let some = qs.start * k..qs.end * k;
            let (Some(rows), Some(labels)) = (rows.get(some.clone()), labels.get(some)) else {
                return Err(Error::Other("a part of a batch it doesn't have".into()));
            };
            rank_loss(tape, net, rows, labels)
        })
    }

    /// Another example's passage, drawn at random; empty after 8 draws of
    /// this one.
    fn other_passage<'e>(&mut self, all: &[&'e Example], passage: &str) -> &'e str {
        for _ in 0..8 {
            let other = all
                .get(self.rng.int_n(all.len()))
                .map(|e| e.passage.as_str());
            if let Some(other) = other.filter(|o| *o != passage) {
                return other;
            }
        }
        ""
    }
}

/// The labels of the rows of n questions: each question's own passage
/// first, then the passages of others.
fn labels(n: usize) -> Vec<f32> {
    let mut one = [0.0; NEGATIVES + 1];
    if let Some(first) = one.first_mut() {
        *first = 1.0;
    }
    one.repeat(n)
}

/// Rows of tokens padded to the longest, row after row.
fn pad(rows: &[Vec<u32>], with: u32) -> (Vec<u32>, usize) {
    let s = rows.iter().map(Vec::len).max().unwrap_or(1).max(1);
    let mut flat = Vec::with_capacity(rows.len() * s);
    for r in rows {
        flat.extend(r);
        flat.resize(flat.len() + s - r.len(), with);
    }
    (flat, s)
}

/// The unit embeddings of rows of tokens: the mean of each one's tokens.
fn embed(tape: &mut Tape<f32>, net: &mut Bert, rows: &[Vec<u32>]) -> Result<Var> {
    let (ids, s) = pad(rows, net.pad);
    let n = rows.len();
    let mut w = vec![0.0; n * s];
    for (r, w) in rows.iter().zip(w.chunks_mut(s)) {
        w.iter_mut()
            .take(r.len())
            .for_each(|v| *v = 1.0 / r.len() as f32);
    }
    let z = net.encode(tape, &ids, n)?;
    let w = tape.input_slice(&[n, s, 1], &w)?;
    let z = tape.mul(z, w)?;
    let z = tape.sum(z, 1, false)?;
    unit(tape, z)
}

/// CLIP's loss over the unit embeddings of n questions and of their
/// passages.
fn clip_loss(tape: &mut Tape<f32>, q: Var, p: Var, n: usize) -> Result<Var> {
    let pt = tape.transpose(p, 0, 1)?;
    let logits = tape.matmul(q, pt)?;
    let logits = tape.scale(logits, 1.0 / TEMPERATURE)?;
    let each: Vec<usize> = (0..n).collect();
    let a = tape.cross_entropy(logits, &each)?;
    let turned = tape.transpose(logits, 0, 1)?;
    let b = tape.cross_entropy(turned, &each)?;
    let both = tape.add(a, b)?;
    Ok(tape.scale(both, 0.5)?)
}

/// A re-ranker's loss over the rows of some questions, each with its
/// passage and the passages of others: the softmax over each question's
/// rows and each pair's own sigmoid.
fn rank_loss(
    tape: &mut Tape<f32>,
    net: &mut Bert,
    rows: &[Vec<u32>],
    labels: &[f32],
) -> Result<Var> {
    let k = NEGATIVES + 1;
    let questions = rows.len() / k;
    let (ids, _) = pad(rows, net.pad);
    let logits = net.logits(tape, &ids, rows.len())?;
    let grouped = tape.reshape(logits, &[questions, k])?;
    let list = tape.cross_entropy(grouped, &vec![0; questions])?;
    let flat = tape.reshape(logits, &[rows.len()])?;
    let labels = tape.input_slice(&[rows.len()], labels)?;
    let pairs = bce_with_logits(tape, flat, labels)?;
    Ok(tape.add(list, pairs)?)
}

/// The questions and passages of a search model's batch, as tokens.
struct Both<'n> {
    net: &'n mut Bert,
    sides: [Vec<Vec<u32>>; 2],
}

impl Paired for Both<'_> {
    fn whole(&mut self, tape: &mut Tape<f32>) -> Result<Var> {
        let [qs, ps] = &self.sides;
        let q = embed(tape, self.net, qs)?;
        let p = embed(tape, self.net, ps)?;
        clip_loss(tape, q, p, qs.len())
    }

    fn embed(&mut self, tape: &mut Tape<f32>, side: usize, rows: Range<usize>) -> Result<Var> {
        let rows = self.sides.get(side).and_then(|s| s.get(rows));
        embed(tape, self.net, rows.unwrap_or_default())
    }

    fn loss(&mut self, tape: &mut Tape<f32>, a: Var, b: Var) -> Result<Var> {
        let n = self.sides.first().map_or(0, Vec::len);
        clip_loss(tape, a, b, n)
    }
}

/// A BERT whose every weight learns, with a re-ranker's pooler and
/// classifier.
struct Bert {
    words: Var,
    positions: Var,
    types: Var,
    norm: LayerNorm,
    layers: Vec<TransformerBlock>,
    score: Option<(Linear, Linear)>,
    shape: BertConfig,
    pad: u32,
}

impl Bert {
    /// Fresh weights: the embeddings drawn from N(0, 0.02²), the rest as
    /// PyTorch starts them.
    fn new(tape: &mut Tape<f32>, o: &Options, vocab: usize, pad: u32) -> Result<Self> {
        let d = o.shape.dim;
        let mut draw = Rand::new(Pcg::new(SEED, 0xbe27));
        let mut table = |tape: &mut Tape<f32>, n: usize| -> Result<Var> {
            Ok(tape.param(Tensor::from_vec(&[n, d], normal(&mut draw, 0.02, n * d))?)?)
        };
        let (words, positions, types) =
            (table(tape, vocab)?, table(tape, CONTEXT)?, table(tape, 1)?);
        let norm = LayerNorm::new(tape, d)?.eps(EPS);
        let mut rng = Rng::seed_from_u64(SEED);
        let layers = (0..o.shape.depth)
            .map(|_| {
                let l = TransformerBlock::new(tape, d, o.shape.heads, o.shape.hidden, &mut rng)?;
                Ok(l.activation(Activation::Gelu).eps(EPS))
            })
            .collect::<Result<Vec<_>>>()?;
        let score = if o.rerank {
            Some((
                Linear::new(tape, d, d, &mut rng)?,
                Linear::new(tape, d, 1, &mut rng)?,
            ))
        } else {
            None
        };
        Ok(Bert {
            words,
            positions,
            types,
            norm,
            layers,
            score,
            shape: o.shape,
            pad,
        })
    }

    /// Each token's features, [n, s, d], of n rows of ids; padding is
    /// hidden from attention.
    fn encode(&mut self, tape: &mut Tape<f32>, ids: &[u32], n: usize) -> Result<Var> {
        let (s, d) = (ids.len() / n.max(1), self.shape.dim);
        let at: Vec<usize> = ids.iter().map(|&i| i as usize).collect();
        let places: Vec<usize> = (0..n).flat_map(|_| 0..s).collect();
        let w = tape.index_select(self.words, &at)?;
        let p = tape.index_select(self.positions, &places)?;
        let t = tape.index_select(self.types, &vec![0; ids.len()])?;
        let z = tape.add(w, p)?;
        let z = tape.add(z, t)?;
        let z = tape.reshape(z, &[n, s, d])?;
        let mut z = self.norm.forward(tape, z)?;
        let mut keep: Vec<bool> = ids.iter().map(|&i| i != self.pad).collect();
        // A row of nothing but padding still attends to its first token.
        for row in keep.chunks_mut(s.max(1)) {
            if let (false, Some(first)) = (row.contains(&true), row.first_mut()) {
                *first = true;
            }
        }
        for l in &mut self.layers {
            z = l.forward_masked(tape, z, Some(&keep))?;
        }
        Ok(z)
    }

    /// A re-ranker's score of each of n rows, [n, 1]: its classifier over
    /// the tanh of the pooled `[CLS]` features.
    fn logits(&mut self, tape: &mut Tape<f32>, ids: &[u32], n: usize) -> Result<Var> {
        let z = self.encode(tape, ids, n)?;
        let Some((pooler, classifier)) = &mut self.score else {
            return Err(Error::Other("a search model has no scores of pairs".into()));
        };
        let cls = tape.narrow(z, 1, 0, 1)?;
        let cls = tape.reshape(cls, &[n, self.shape.dim])?;
        let p = pooler.forward(tape, cls)?;
        let p = tape.tanh(p)?;
        Ok(classifier.forward(tape, p)?)
    }

    /// The model's file, with the names Hugging Face's BERT gives its
    /// weights.
    fn file(&self, tape: &Tape<f32>, md: &Metadata) -> Result<Vec<u8>> {
        let d = self.shape.dim;
        let mut out = Named::default();
        let e = "embeddings";
        let vocab = tape.value(self.words)?.dims().first().copied().unwrap_or(0);
        out.add(
            &format!("{e}.word_embeddings.weight"),
            tape,
            self.words,
            &[vocab, d],
        )?;
        out.add(
            &format!("{e}.position_embeddings.weight"),
            tape,
            self.positions,
            &[CONTEXT, d],
        )?;
        out.add(
            &format!("{e}.token_type_embeddings.weight"),
            tape,
            self.types,
            &[1, d],
        )?;
        out.norm(&format!("{e}.LayerNorm"), tape, &self.norm)?;
        for (i, l) in self.layers.iter().enumerate() {
            let p = format!("encoder.layer.{i}.");
            let a = &l.attn;
            for (part, x) in [("query", &a.q), ("key", &a.k), ("value", &a.v)] {
                out.linear(&format!("{p}attention.self.{part}"), tape, x)?;
            }
            out.linear(&format!("{p}attention.output.dense"), tape, &a.out)?;
            out.norm(&format!("{p}attention.output.LayerNorm"), tape, &l.norm1)?;
            out.linear(&format!("{p}intermediate.dense"), tape, &l.ff1)?;
            out.linear(&format!("{p}output.dense"), tape, &l.ff2)?;
            out.norm(&format!("{p}output.LayerNorm"), tape, &l.norm2)?;
        }
        if let Some((pooler, classifier)) = &self.score {
            out.linear("pooler.dense", tape, pooler)?;
            out.linear("classifier", tape, classifier)?;
        }
        out.write(md)
    }
}

/// The metadata of a model taught here, as mim-import writes a converted
/// BERT's.
fn metadata(o: &Options, tokens: &[String]) -> Metadata {
    let int = |n: usize| Value::Int(i64::try_from(n).unwrap_or(i64::MAX));
    let c = o.shape;
    let mut md = Metadata::new();
    md.insert("general.architecture", Value::String("bert".into()))
        .insert("general.name", Value::String("taught from scratch".into()))
        .insert("bert.embedding_length", int(c.dim))
        .insert("bert.block_count", int(c.depth))
        .insert("bert.attention.head_count", int(c.heads))
        .insert("bert.feed_forward_length", int(c.hidden))
        .insert("bert.context_length", int(CONTEXT))
        .insert("bert.token_type_count", Value::Int(1))
        .insert(
            "bert.pooling_type",
            Value::Int(if o.rerank { RANK } else { MEAN }),
        )
        .insert("bert.attention.layer_norm_epsilon", Value::Float(EPS))
        .insert("tokenizer.ggml.model", Value::String("bert".into()))
        .insert("tokenizer.ggml.tokens", Value::Strings(tokens.to_vec()))
        .insert("tokenizer.ggml.lowercase", Value::Bool(true));
    md
}

/// The share of the examples kept aside that the model taught gets right:
/// a search finds the question's own passage first of up to
/// [`MAX_SCORED`]; a re-ranker puts it first of 10, drawn by r.
fn score(
    file: &[u8],
    test: &[Example],
    all: &[Example],
    rerank: bool,
    r: &mut Rand,
) -> Result<f64> {
    let mut m = Encoder::from_map(Map::from_bytes(file)?)?;
    let mut seen = HashSet::new();
    let mut passages: Vec<&str> = Vec::new();
    for e in test.iter().chain(all) {
        if passages.len() < MAX_SCORED && seen.insert(e.passage.as_str()) {
            passages.push(&e.passage);
        }
    }
    let mut right = 0;
    if rerank {
        for e in test {
            let mut list = vec![e.passage.as_str()];
            while list.len() < 10 && list.len() < passages.len() {
                if let Some(p) = passages.get(r.int_n(passages.len())) {
                    if !list.contains(p) {
                        list.push(p);
                    }
                }
            }
            let scores = m.rank(&e.query, &list)?;
            if first_best(&scores) == Some(0) {
                right += 1;
            }
        }
    } else {
        let width = m.width().max(1);
        let docs = m.embed_documents(&passages)?;
        let queries: Vec<&str> = test.iter().map(|e| e.query.as_str()).collect();
        let asked = m.embed_queries(&queries)?;
        for (e, q) in test.iter().zip(asked.chunks(width)) {
            let mut best = (None, -2f32);
            for (p, d) in passages.iter().zip(docs.chunks(width)) {
                let s: f32 = d.iter().zip(q).map(|(a, b)| a * b).sum();
                if s > best.1 {
                    best = (Some(*p), s);
                }
            }
            if best.0 == Some(e.passage.as_str()) {
                right += 1;
            }
        }
    }
    Ok(f64::from(right) / test.len().max(1) as f64)
}

/// The first place of the largest score, as Go's `slices.Index` of
/// `slices.Max` finds it.
fn first_best(scores: &[f32]) -> Option<usize> {
    let top = scores.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    scores.iter().position(|&s| s == top)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::parts::parts_of;
    use crate::parts::tests::{apart, Budget};
    use crate::weights::golden::same_as_go;
    use mimir_arch::Unwatched;

    /// The examples Go's test teaches from too.
    fn colours() -> (Vec<Example>, Vec<String>) {
        let colours = [
            "red", "blue", "green", "yellow", "black", "white", "pink", "grey", "brown", "orange",
        ];
        let ex: Vec<Example> = colours
            .iter()
            .enumerate()
            .map(|(i, c)| Example {
                query: format!("Where is the {c} thing?"),
                passage: format!(
                    "Item {i} is a {c} thing, kept on shelf {} of the store.",
                    i % 4
                ),
            })
            .collect();
        let passages = ex.iter().map(|e| e.passage.clone()).collect();
        (ex, passages)
    }

    #[test]
    fn teaches_the_same_in_parts() {
        let (ex, passages) = colours();
        let texts: Vec<&str> = passages.iter().map(String::as_str).collect();
        for rerank in [false, true] {
            let shape = BertConfig {
                dim: 32,
                depth: 1,
                heads: 2,
                hidden: 64,
                ..BertConfig::TINY
            };
            let o = Options {
                rerank,
                shape,
                epochs: 3,
            };
            let whole = teach_bert(&ex, &texts, &o, &Unwatched).unwrap();
            let roomy = teach_bert(&ex, &texts, &o, &Budget(1 << 40)).unwrap();
            assert!(whole == roomy, "rerank {rerank}: not the same with room");
            parts_of(3);
            let parts = teach_bert(&ex, &texts, &o, &Unwatched).unwrap();
            parts_of(usize::MAX);
            let d = apart(&whole, &parts);
            assert!(d < 2e-4, "rerank {rerank}: {d} apart");
        }
    }

    #[test]
    fn what_cant_fit_says_what_to_do() {
        let (ex, passages) = colours();
        let texts: Vec<&str> = passages.iter().map(String::as_str).collect();
        let o = Options {
            rerank: true,
            shape: BertConfig::TINY,
            epochs: 1,
        };
        let e = teach_bert(&ex, &texts, &o, &Budget(1 << 20)).unwrap_err();
        assert_eq!(e, crate::error::too_big());
        assert!(
            e.to_string()
                .starts_with("training: bad table: there isn't enough memory"),
            "{e}"
        );
    }

    #[test]
    fn long_texts_are_counted_in_pieces_of_whole_words() {
        let text = "word and more ".repeat(100_000);
        let got: Vec<&str> = pieces(&text).collect();
        assert_eq!(got.len(), 2);
        assert!(got[0].len() <= PIECE && got[0].ends_with(' '));
        assert_eq!(got.concat(), text);
        let whole = build_vocab(&[text.as_str()], 50).unwrap();
        assert_eq!(build_vocab(&got, 50).unwrap(), whole);
        assert_eq!(pieces("").count(), 0);
    }

    #[test]
    fn counting_words_stops_at_its_room() {
        let texts: Vec<String> = (0..1000).map(|i| format!("w{i} x{i} y{i}")).collect();
        let all = counted(texts.iter().map(String::as_str), usize::MAX);
        assert_eq!(all.len(), 1000);
        // Each text has three words of its own.
        let some = counted(texts.iter().map(String::as_str), 30 * PER_WORD);
        assert_eq!(some, texts[..10]);
    }

    #[test]
    fn writes_the_files_go_writes() {
        let (ex, passages) = colours();
        let texts: Vec<&str> = passages.iter().map(String::as_str).collect();
        for (rerank, which) in [(false, "embed"), (true, "rerank")] {
            let shape = BertConfig {
                dim: 32,
                depth: 1,
                heads: 2,
                hidden: 64,
                ..BertConfig::TINY
            };
            let o = Options {
                rerank,
                shape,
                epochs: 1,
            };
            let file = teach_bert(&ex, &texts, &o, &Unwatched).unwrap();
            same_as_go(&file, which);
            let mut r = Rand::new(Pcg::new(SEED, 0));
            let accuracy = score(&file, &ex, &ex, rerank, &mut r).unwrap();
            assert!((0.0..=1.0).contains(&accuracy), "{which}");
        }
    }

    #[test]
    fn cuts_questions_out_of_passages() {
        let p = "one two three four five six seven eight nine ten eleven twelve";
        let ex = self_examples(&[p, "too short to learn from"], 42);
        assert_eq!(ex.len(), 1);
        let words = |s: &str| s.split_whitespace().count();
        assert_eq!(words(&ex[0].query), 3);
        assert_eq!(words(&ex[0].passage), 9);
        assert!(p.contains(&ex[0].query));
    }

    #[test]
    fn finds_the_first_best() {
        assert_eq!(first_best(&[0.5, 0.9, 0.9]), Some(1));
        assert_eq!(first_best(&[]), None);
    }
}
