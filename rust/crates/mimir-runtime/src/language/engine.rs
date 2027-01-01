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
//! multiplied with to 8 bits, as llama.cpp does, which is
//! faster and moves the logits a little.
//!
//! Either keeps the keys and values of what it read, for each layer and
//! position: hundreds of megabytes for a conversation. How much is worked
//! out here before anything is allocated ([`Takes`]), so that a
//! conversation starts only once there is room for it.

use std::collections::HashSet;

use ferrostat::llm::{LlmConfig, LoraConfig, Pretrained, PROJECTIONS};
use ferrostat::map::Map;
use ferrostat::model::{Dim, Feed, Model, Session};
use ferrostat::StatError;
use mim::ValueKind;

use super::sequences::Read;
use crate::budget::{self, Share};
use crate::convert::CONTEXT;
use crate::error::{bad_weights, Error, Result};
use crate::file::{named, variables_size};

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

/// The bytes that a conversation takes.
#[derive(Clone, Copy, Debug)]
pub(super) struct Takes {
    /// Its cache, all of it from the start, and what its runs work in, or a
    /// little more: what they take isn't known before they run.
    bytes: usize,
    /// What it would take if its file, which has a graph, were made again
    /// for one conversation at a time: of as many tokens, and of
    /// [`CONTEXT`] at the most.
    again: Option<[usize; 2]>,
}

impl Takes {
    /// What one with a file's graph takes, which reads the tokens of so
    /// many conversations in one run.
    pub fn of_graph(file: &mim::File<'_>, together: usize) -> Result<Takes> {
        let graph = file.graph()?;
        // The new caches are written over the old ones.
        let caches: HashSet<u32> = graph.updates().map(|u| u.value).collect();
        let values: Vec<_> = (0u32..)
            .zip(graph.values())
            .filter(|(i, v)| v.kind == ValueKind::Intermediate && !caches.contains(i))
            .map(|(_, v)| v.shape)
            .collect();
        let logits = graph.values().find(|v| v.kind == ValueKind::Output);
        let logits = logits.map(|v| v.shape);
        // The cache is as long as all its conversations.
        let (cache, positions) = (variables_size(file)?, inputs(file)?.bound.max(1));
        // What so many conversations of so many tokens take in one file.
        let takes = |conversations: usize, context: usize| {
            let tokens = MOST_AT_ONCE.saturating_mul(conversations);
            let all = context.saturating_mul(conversations);
            let size = |shape: mim::graph::Ints<'_>, tokens: usize| {
                shape.iter().fold(4usize, |bytes, d| {
                    bytes.saturating_mul(match usize::try_from(d) {
                        Ok(d) if d == positions => all,
                        Ok(d) => d,
                        // Its free dimension is the number of tokens a run
                        // reads.
                        Err(_) => tokens,
                    })
                })
            };
            let largest = values.iter().map(|v| size(*v, tokens)).max().unwrap_or(0);
            let row = logits.map_or(0, |v| size(v, 1));
            // A session keeps the steps of each number of tokens it has
            // read, and their logits: of 1, 2, 4 up to the most at once, and
            // of the guesses of a helper. A repeated run needs those of its
            // own once more. Between its steps a run has fewer values than
            // this, and most are smaller.
            let rows = tokens.saturating_mul(3).saturating_add(ANY_NUMBER);
            let work = row
                .saturating_mul(rows)
                .saturating_add(largest.saturating_mul(8));
            let cache = cache as u128 * all as u128 / positions as u128;
            usize::try_from(cache)
                .unwrap_or(usize::MAX)
                .saturating_add(work)
        };
        let context = positions / together.max(1);
        Ok(Takes {
            bytes: takes(together, context),
            again: Some([takes(1, context), takes(1, context.min(CONTEXT))]),
        })
    }

    /// What one of n tokens takes with ferrostat's own model.
    fn of_own(c: &LlmConfig, n: usize) -> Takes {
        let product = |of: &[usize]| of.iter().fold(1usize, |a, b| a.saturating_mul(*b));
        // Attention over the cache, and the widths of a layer, for the
        // steps of each number of tokens.
        let widths = n.saturating_add(c.hidden).saturating_add(c.embed);
        let steps = product(&[16, MOST_AT_ONCE, widths]);
        let work = steps.saturating_add(product(&[2 * ANY_NUMBER, 4, c.vocab]));
        // Keys and values of 32 bits, for each layer and position.
        let cache = product(&[2, 4, c.layers, c.kv_heads, c.head_dim, n]);
        Takes {
            bytes: cache.saturating_add(work),
            again: None,
        }
    }

    pub fn bytes(self) -> usize {
        self.bytes
    }

    /// Fails if this never fits, not even alone, and says what to do. The
    /// cache is that of length tokens.
    pub fn fits(self, length: usize) -> Result<()> {
        let most = budget::most();
        if self.bytes <= most {
            return Ok(());
        }
        let again = |how: &str, ctx: usize, rest: &str| {
            format!("Convert it again {how} (mim-import -graph -ctx {ctx}{rest})")
        };
        // A file is made for one chat at a time unless one asks for more.
        let what = match self.again {
            Some([one, _]) if one <= most => again("for one chat at a time", length, " -slots 1"),
            Some([_, short]) if short <= most => again("with a shorter context", CONTEXT, ""),
            _ => "Use a smaller model".to_owned(),
        };
        Err(Error::MemoryBudget(format!(
            "a chat with it takes {} of memory and this server can give it {}. {what}, or give the server more memory",
            size(self.bytes, true),
            size(most, false)
        )))
    }
}

/// A number of bytes as people read it, "470 MB" or "4.7 GB", rounded up or
/// down.
fn size(bytes: usize, up: bool) -> String {
    let count = |unit: usize| {
        if up {
            bytes.div_ceil(unit)
        } else {
            bytes / unit
        }
    };
    let mb = count(1 << 20);
    if mb < 1000 {
        return format!("{mb} MB");
    }
    let tenths = count((1 << 30) / 10);
    format!("{}.{} GB", tenths / 10, tenths % 10)
}

/// Reads the tokens of one conversation.
pub(super) trait Reader: Send {
    /// The most tokens the conversation can have.
    fn length(&self) -> usize;

    /// The bytes it holds of the budget.
    fn bytes(&self) -> usize;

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
    Graph(Model, Takes),
    /// ferrostat's own model, whose weights its forks share.
    Own(Box<Pretrained>),
}

impl Engine {
    /// Opens the model of a file, or of a fine-tune with its adapter.
    pub fn open(map: &Map, adapter: Option<&Map>) -> Result<Engine> {
        if adapter.is_some() {
            return Ok(Engine::Own(Box::new(own(map.clone(), adapter)?)));
        }
        // A graph that can't be run shows here, not at the first question:
        // reading it checks its operations, types and shapes. A session
        // would find no more, and take the whole cache for it.
        match Model::from_map(map.clone()) {
            Ok(m) => {
                let file = mim::File::parse(map.bytes())?;
                Ok(Engine::Graph(m, Takes::of_graph(&file, 1)?))
            }
            Err(e @ StatError::Unsupported(_)) => match own(map.clone(), None) {
                Ok(m) => Ok(Engine::Own(Box::new(m))),
                Err(_) => bad_weights(e),
            },
            Err(e) => Err(Error::from(e).of_weights()),
        }
    }

    /// The longest conversation of up to context tokens that the memory of
    /// this server can hold, for a cache that is as long as its
    /// conversation. That of a graph is as long as its file says. Nor is it
    /// cut to less than any conversation starts with: that doesn't fit, and
    /// [`fits`](Self::fits) says so.
    pub fn longest(&self, context: usize) -> usize {
        let Engine::Own(own) = self else {
            return context;
        };
        let takes = |n| Takes::of_own(own.config(), n).bytes();
        let each = takes(1).saturating_sub(takes(0)).max(1);
        let most = budget::most().saturating_sub(takes(0)) / each;
        context.min(most.max(LEAST_CACHE))
    }

    /// How long a cache to make for a conversation of up to n tokens, of a
    /// context: longer ones than were asked for find their next turn in it.
    pub fn length(&self, n: usize, context: usize) -> usize {
        match self {
            Engine::Graph(..) => context,
            Engine::Own(_) => {
                let double = n.max(LEAST_CACHE).checked_next_power_of_two();
                double.unwrap_or(n).min(context.max(n))
            }
        }
    }

    /// The bytes a conversation takes with a cache of length tokens. Fails
    /// if it never fits.
    pub fn takes(&self, length: usize) -> Result<usize> {
        let takes = match self {
            Engine::Graph(_, takes) => *takes,
            Engine::Own(own) => Takes::of_own(own.config(), length),
        };
        takes.fits(length)?;
        Ok(takes.bytes())
    }

    /// What reads a conversation of up to length tokens, in room it was
    /// given.
    pub fn reader(&self, length: usize, share: Share) -> Result<Box<dyn Reader>> {
        Ok(match self {
            Engine::Graph(model, _) => Box::new(Graph::new(model, share)?),
            Engine::Own(own) => {
                let mut model = own.fork()?;
                model.start(length)?;
                let mut own = Own { model, share };
                own.count();
                Box::new(own)
            }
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

impl Own {
    /// Says how much it holds now. The engine takes no limit of its own.
    fn count(&mut self) {
        self.share.holds(self.model.memory());
    }
}

impl Reader for Own {
    fn length(&self) -> usize {
        self.model.capacity()
    }

    fn bytes(&self) -> usize {
        self.share.bytes()
    }

    fn read(&mut self, ids: &[u32], pos: usize, all: bool, out: &mut Vec<f32>) -> Result<()> {
        self.model.rewind(pos)?;
        if all {
            self.model.feed_all(ids, out)?;
        } else {
            out.extend_from_slice(self.model.feed(ids)?);
        }
        self.count();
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
    /// A session of model with its whole cache, in room it was given.
    pub fn new(model: &Model, share: Share) -> Result<Graph> {
        Ok(Graph {
            session: model.session()?,
            share,
            tokens: Vec::new(),
            positions: Vec::new(),
            slots: Vec::new(),
        })
    }

    /// The bytes it holds of the budget.
    pub fn bytes(&self) -> usize {
        self.share.bytes()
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
    /// Its cache is as long as any conversation the model takes.
    fn length(&self) -> usize {
        usize::MAX
    }

    fn bytes(&self) -> usize {
        self.share.bytes()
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
