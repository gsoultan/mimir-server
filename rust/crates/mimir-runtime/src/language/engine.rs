// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What reads tokens and answers logits: the graph in the file, and for
//! fine-tunes, which a graph can't take in, ferrostat's own language
//! models.
//!
//! Both compute the same, but the graph rounds what quantized weights are
//! multiplied with to 8 bits, as the Go server and llama.cpp do, which is
//! faster and moves the logits a little.

use ferrostat::llm::{LoraConfig, Pretrained, PROJECTIONS};
use ferrostat::map::Map;
use ferrostat::model::{Dim, Feed, Model, Session};
use ferrostat::StatError;

use super::sequences::Read;
use crate::budget::Share;
use crate::error::{bad_weights, Error, Result};
use crate::file::named;

/// The most tokens read in one run. A run can't be stopped, so this is how
/// long one who cancels waits, and how long a long prompt holds up the
/// answers written alongside it. It also bounds the logits of a run, which
/// a graph gives for every token.
pub(super) const MOST_AT_ONCE: usize = 64;

/// The most guesses a graph checks at once in any number. Else it reads
/// tokens in powers of two, since a session keeps the steps of each number
/// of tokens it has seen.
const ANY_NUMBER: usize = 16;

/// The smallest cache, in tokens, that a conversation of its own starts
/// with; it doubles as conversations get longer.
const LEAST_CACHE: usize = 512;

/// How a language model's graph reads tokens.
pub(super) struct Inputs {
    /// The longest block of tokens one run reads.
    pub bound: usize,
    /// Whether it reads which slot of its cache each token goes to too.
    pub slots: bool,
}

/// Checks the inputs and output of a language model's graph.
pub(super) fn inputs(file: &mim::File<'_>) -> Result<Inputs> {
    let (ins, outs, _) = crate::file::values(file).map_err(Error::of_weights)?;
    let names: Vec<&str> = ins.iter().map(|i| i.name.as_str()).collect();
    let slots = match names[..] {
        ["tokens", "positions"] => Some(false),
        ["tokens", "positions", "slots"] => Some(true),
        _ => None,
    };
    let (Some(slots), Some(tokens), [out]) = (slots, ins.first(), &outs[..]) else {
        return bad_weights("not a language model: want tokens and positions in, logits out");
    };
    if out.name != "logits" {
        return bad_weights("not a language model: want tokens and positions in, logits out");
    }
    match tokens.shape[..] {
        [Dim::Size(1), Dim::Symbol {
            bound: Some(bound), ..
        }] if bound > 1 => Ok(Inputs { bound, slots }),
        _ => bad_weights(format_args!(
            "tokens input {} isn't one block of up to a context of tokens",
            named(tokens)
        )),
    }
}

/// Reads the tokens of one conversation.
pub(super) trait Reader: Send {
    /// Gets ready for a conversation of up to n tokens, with room for at
    /// most `most`, and says whether it still knows what it read before.
    fn hold(&mut self, n: usize, most: usize) -> Result<bool>;

    /// Reads ids at the positions from pos on, and appends to out the
    /// logits of the last of them, or of each.
    fn read(&mut self, ids: &[u32], pos: usize, all: bool, out: &mut Vec<f32>) -> Result<()>;

    /// How many of the next n tokens to read at once, for the logits of
    /// all of them or the last.
    fn at_once(&self, n: usize, all: bool) -> usize;
}

/// What makes the readers of a model.
pub(super) enum Engine {
    /// The file's graph, each conversation in a session of its own.
    Graph(Model),
    /// ferrostat's own model, whose weights its forks share.
    Own(Box<Pretrained>),
}

impl Engine {
    /// Opens the model of a file, or of a fine-tune with its adapter.
    pub fn open(map: Map, adapter: Option<&Map>) -> Result<Engine> {
        if adapter.is_some() {
            return Ok(Engine::Own(Box::new(own(map, adapter)?)));
        }
        // A graph that can't be run shows now, not at the first question.
        let graph = Model::from_map(map.clone()).and_then(|m| m.session().map(|_| m));
        match graph {
            Ok(m) => Ok(Engine::Graph(m)),
            Err(e @ StatError::Unsupported(_)) => match own(map, None) {
                Ok(m) => Ok(Engine::Own(Box::new(m))),
                Err(_) => bad_weights(e),
            },
            Err(e) => Err(Error::from(e).of_weights()),
        }
    }

    pub fn reader(&self) -> Result<Box<dyn Reader>> {
        Ok(match self {
            Engine::Own(own) => Box::new(Own {
                model: own.fork()?,
                share: Share::default(),
            }),
            Engine::Graph(model) => Box::new(Graph::new(model)?),
        })
    }
}

/// ferrostat's own model of a file, with the pairs of its adapter.
pub(super) fn own(map: Map, adapter: Option<&Map>) -> Result<Pretrained> {
    let opened = Pretrained::from_map(map).map_err(Error::from);
    match adapter {
        None => opened,
        Some(adapter) => opened
            .and_then(|mut m| apply(&mut m, adapter).map(|()| m))
            .map_err(|e| of_the_fine_tune(&e)),
    }
}

/// The error of files that aren't a model and its fine-tune.
pub(super) fn of_the_fine_tune(e: &Error) -> Error {
    match e {
        Error::MemoryBudget(_) => e.clone(),
        e => Error::BadWeights(format!("the fine-tune: {}", e.reason())),
    }
}

/// Puts the LoRA pairs of an adapter file next to the weights they adapt.
fn apply(model: &mut Pretrained, adapter: &Map) -> Result<()> {
    let file = mim::File::parse(adapter.bytes())?;
    let lora = file.lora()?;
    let layers: Vec<_> = lora.layers().collect();
    // The pairs all get the rank of the largest: the smaller ones have
    // zeros in the rest.
    let rank = layers.iter().map(|l| l.rank).max().unwrap_or(1);
    let mut targets = [false; PROJECTIONS.len()];
    for l in &layers {
        let at = place(l.target).and_then(|(_, p)| targets.get_mut(p));
        *at.ok_or_else(|| Error::Other(format!("{} can't be fine-tuned", l.target)))? = true;
    }
    model.add_lora(LoraConfig {
        rank,
        alpha: lora.alpha(),
        targets,
        seed: 0,
    })?;
    // Each block has a pair for each target, A before B.
    let adapted: Vec<usize> = (0..).zip(targets).filter(|t| t.1).map(|t| t.0).collect();
    let vars: Vec<_> = model.adapters().params().collect();
    let tape = model.adapters_mut();
    for l in &layers {
        let pair = place(l.target).and_then(|(block, p)| {
            let nth = adapted.iter().position(|&a| a == p)?;
            let at = block.checked_mul(adapted.len())?.checked_add(nth)?;
            vars.get(at.checked_mul(2)?..)?.first_chunk::<2>().copied()
        });
        let Some([a, b]) = pair else {
            return Err(Error::Other(format!("the base model has no {}", l.target)));
        };
        let mut from = vec![0.0; l.rank * l.input];
        mim::dequantize(l.a.dtype, file.tensor_data(&l.a), &mut from)?;
        let (to, _) = tape.param_mut(a)?;
        to.fill(0.0);
        to.iter_mut().zip(&from).for_each(|(t, f)| *t = *f);
        // The model scales by alpha over the common rank.
        let scale = rank as f32 / l.rank as f32;
        let mut from = vec![0.0; l.output * l.rank];
        mim::dequantize(l.b.dtype, file.tensor_data(&l.b), &mut from)?;
        let (to, _) = tape.param_mut(b)?;
        for (to, from) in to.chunks_mut(rank).zip(from.chunks(l.rank)) {
            to.iter_mut().zip(from).for_each(|(t, f)| *t = f * scale);
        }
    }
    Ok(())
}

/// The block and projection of a weight such as "blk.3.attn_q.weight".
fn place(name: &str) -> Option<(usize, usize)> {
    const NAMES: [&str; PROJECTIONS.len()] = [
        "attn_q",
        "attn_k",
        "attn_v",
        "attn_output",
        "ffn_gate",
        "ffn_up",
        "ffn_down",
    ];
    let rest = name.strip_prefix("blk.")?.strip_suffix(".weight")?;
    let (block, projection) = rest.split_once('.')?;
    let p = NAMES.iter().position(|n| *n == projection)?;
    Some((block.parse().ok()?, p))
}

/// A conversation with ferrostat's own model.
struct Own {
    model: Pretrained,
    share: Share,
}

impl Reader for Own {
    fn hold(&mut self, n: usize, most: usize) -> Result<bool> {
        if n <= self.model.capacity() {
            return Ok(true);
        }
        let c = *self.model.config();
        let double = n.max(LEAST_CACHE).checked_next_power_of_two();
        let capacity = double.unwrap_or(n).min(most.max(n));
        // Keys and values of 32 bits, for each layer and position.
        let bytes = [2, 4, c.layers, c.kv_heads, c.head_dim, capacity]
            .iter()
            .try_fold(1usize, |a, &b| a.checked_mul(b))
            .unwrap_or(usize::MAX);
        if bytes > self.share.limit() {
            return Err(Error::MemoryBudget(format!(
                "a conversation of {capacity} tokens takes {bytes} bytes"
            )));
        }
        self.model.start(capacity)?;
        self.share.holds(self.model.memory());
        Ok(false)
    }

    fn read(&mut self, ids: &[u32], pos: usize, all: bool, out: &mut Vec<f32>) -> Result<()> {
        self.model.rewind(pos)?;
        if all {
            self.model.feed_all(ids, out)?;
        } else {
            out.extend_from_slice(self.model.feed(ids)?);
        }
        Ok(())
    }

    fn at_once(&self, n: usize, _: bool) -> usize {
        n.min(MOST_AT_ONCE)
    }
}

/// A run of a file's graph, for one conversation or for all that wait.
pub(super) struct Graph {
    session: Session,
    share: Share,
    tokens: Vec<i32>,
    positions: Vec<i32>,
    slots: Vec<i32>,
}

impl Graph {
    pub fn new(model: &Model) -> Result<Graph> {
        Ok(Graph {
            session: model.session()?,
            share: Share::default(),
            tokens: Vec::new(),
            positions: Vec::new(),
            slots: Vec::new(),
        })
    }

    /// Runs reads in one run, with their slots when batched, and returns
    /// the logits of each token read, in order.
    pub fn run<'a>(
        &mut self,
        reads: impl Iterator<Item = &'a Read>,
        batched: bool,
    ) -> Result<&[f32]> {
        self.tokens.clear();
        self.positions.clear();
        self.slots.clear();
        let whole = |n: usize| i32::try_from(n).unwrap_or(i32::MAX);
        for r in reads {
            // An id past i32 is no token, which the graph then says.
            let ids = r.ids.iter().map(|&t| i32::try_from(t).unwrap_or(-1));
            self.tokens.extend(ids);
            self.positions
                .extend((r.pos..).map(whole).take(r.ids.len()));
            self.slots.resize(self.tokens.len(), whole(r.slot));
        }
        let shape = [1, self.tokens.len()];
        let feeds = [
            ("tokens", Feed::Ints(&self.tokens, &shape)),
            ("positions", Feed::Ints(&self.positions, &shape)),
            ("slots", Feed::Ints(&self.slots, &shape)),
        ];
        let feeds = if batched { &feeds[..] } else { &feeds[..2] };
        self.session.set_memory_limit(self.share.limit());
        let done = self.session.run(feeds);
        self.share.holds(self.session.memory());
        done?;
        let logits = self.session.floats("logits")?;
        if logits.is_empty() || logits.len() % self.tokens.len() != 0 {
            return Err(Error::Other(
                "runtime: run language model: logits don't fit the tokens".into(),
            ));
        }
        Ok(logits)
    }

    /// Empties the cache.
    pub fn reset(&mut self) -> Result<()> {
        Ok(self.session.reset()?)
    }
}

/// How many of the next n tokens a graph reads at once, for the logits of
/// all of them or the last.
pub(super) fn graph_at_once(n: usize, all: bool) -> usize {
    if n == 0 || all && n <= ANY_NUMBER {
        return n;
    }
    1 << n.min(MOST_AT_ONCE).ilog2()
}

/// A conversation with a graph of its own.
impl Reader for Graph {
    fn hold(&mut self, _: usize, _: usize) -> Result<bool> {
        Ok(true)
    }

    fn read(&mut self, ids: &[u32], pos: usize, all: bool, out: &mut Vec<f32>) -> Result<()> {
        let read = Read {
            slot: 0,
            ids: ids.to_vec(),
            pos,
        };
        let logits = self.run(std::iter::once(&read), false)?;
        let width = logits.len() / ids.len().max(1);
        let from = if all { 0 } else { logits.len() - width };
        out.extend_from_slice(logits.get(from..).unwrap_or(&[]));
        Ok(())
    }

    fn at_once(&self, n: usize, all: bool) -> usize {
        graph_at_once(n, all)
    }
}
