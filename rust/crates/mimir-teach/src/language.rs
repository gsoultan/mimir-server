// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Teaching a small language model from nothing: a Llama-shaped decoder
//! with a vocabulary learned from the writing itself, its weights named as
//! a GGUF file names them, and the forward pass a GGUF model gets, so it
//! runs, and fine-tunes, as an uploaded one does.

use std::borrow::Cow;
use std::collections::HashSet;
use std::hash::{Hash, Hasher};
use std::time::Instant;

use ferrostat::llm::{Llm, LlmConfig};
use ferrostat::nn::optim::Optimizer;
use ferrostat::random::Rng;
use ferrostat::tensor::Tape;
use mim::import::{build_llama, Format, LlamaConfig, LlamaOptions, Source, SourceTensor};
use mim::tokenizer::Encoder;
use mim::{DType, Metadata, MetadataView, Tokenizer, Value};
use mimir_arch::learner::go_on;
use mimir_arch::Watch;
use mimir_data::gorand::{Pcg, Rand};
use mimir_data::table::MIN_ROWS;

use crate::error::{Error, Result};
use crate::parts::{Memory, ROWS};
use crate::pieces::{learn_pieces, Pieces};
use crate::report::{Epoch, TextReport, Written};
use crate::weights::{normal, put, Named};
use crate::writing::{Example, Message, Writing, SYSTEM, USER};

/// Steps taught, at most, for each epoch the settings ask for: one, three
/// and six make about 1,500, 4,500 and 9,000.
const STEPS_PER_EPOCH: usize = 1_500;

/// Below this many bytes of writing, a smaller model is taught.
const SMALL_WRITING: usize = 1 << 20;

/// The longest conversation, in tokens, a converted language model holds.
const CONTEXT: u64 = 4096;

const SEED: u64 = 42;
const BATCH: usize = 16;
const LEARNING_RATE: f64 = 1e-3;

/// The shape of a decoder.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Shape {
    embed: usize,
    layers: usize,
    heads: usize,
    hidden: usize,
    /// The most tokens it reads at once, and the length of what it learns
    /// from.
    context: usize,
    /// The most tokens of its vocabulary.
    vocab: usize,
}

/// About 5 million weights, for a few megabytes of writing.
const LARGE: Shape = Shape {
    embed: 256,
    layers: 4,
    heads: 4,
    hidden: 688,
    context: 256,
    vocab: 4000,
};

/// Less writing teaches a smaller model, which it can fill.
const SMALL: Shape = Shape {
    embed: 128,
    layers: 2,
    heads: 4,
    hidden: 344,
    context: 128,
    vocab: 2000,
};

/// Teaches a language model from writing alone. Each of the epochs is ten
/// passes over it, up to 1,500 steps. With a hold_out above 0 and enough
/// examples, a tenth of them score it.
pub fn teach(
    writing: &Writing,
    epochs: usize,
    hold_out: f64,
    watch: &dyn Watch,
) -> Result<Written> {
    let start = Instant::now();
    let mut texts: Vec<String> = writing.examples.iter().map(text_of).collect();
    Rand::new(Pcg::new(SEED, 0)).shuffle(&mut texts);
    let held = if texts.len() >= MIN_ROWS && hold_out > 0.0 {
        (texts.len() / 10).clamp(1, texts.len() - 1)
    } else {
        0
    };
    let (aside, learn) = texts.split_at(held);
    let passes = epochs.max(1);
    let size: usize = texts.iter().map(String::len).sum();
    let shape = if size < SMALL_WRITING { SMALL } else { LARGE };
    let plan = Plan {
        shape,
        steps: STEPS_PER_EPOCH * passes,
        epochs: 10 * passes,
    };
    let got = taught(learn, aside, &plan, watch)?;
    let mut epoch = Epoch {
        epoch: 1,
        loss: got.loss,
        millis: i64::try_from(start.elapsed().as_millis()).unwrap_or(i64::MAX),
        ..Epoch::default()
    };
    let mut report = TextReport {
        examples: held,
        log_loss: got.loss,
        size_bytes: i64::try_from(got.file.len()).unwrap_or(i64::MAX),
        ..TextReport::default()
    };
    if held > 0 {
        (epoch.val_loss, epoch.accuracy) = (got.held_loss, got.held_right);
        (report.log_loss, report.accuracy) = (got.held_loss, got.held_right);
    } else {
        (report.examples, report.on_training) = (learn.len(), true);
    }
    Ok(Written {
        file: got.file,
        history: vec![epoch],
        report,
    })
}

/// What a model learns from an example: a chat as the plain format it will
/// be written to in, a prompt with its completion, or a passage.
fn text_of(e: &Example) -> String {
    match e {
        Example::Chat(messages) => plain_chat(messages),
        Example::Completion { prompt, completion } => format!("{prompt}{completion}"),
        Example::Passage(text) => text.clone(),
    }
}

/// A whole chat in the plain format of a language model with no chat format of
/// its own.
fn plain_chat(messages: &[Message]) -> String {
    let mut out = String::new();
    for m in messages {
        let c = &m.content;
        match m.role.as_str() {
            SYSTEM => out.push_str(&format!("{c}\n\n")),
            USER => out.push_str(&format!("User: {c}\n")),
            _ => out.push_str(&format!("Assistant: {c}\n")),
        }
    }
    out
}

/// The shape of a model and how long it is taught.
struct Plan {
    shape: Shape,
    /// The most steps in all.
    steps: usize,
    /// How many times it passes over the writing, unless the steps run out
    /// first.
    epochs: usize,
}

/// How a model did, and its file.
struct Taught {
    file: Vec<u8>,
    /// The mean loss per token of the last epoch.
    loss: f64,
    /// That of the texts kept aside, and the share of their tokens it
    /// guessed right; 0 without any.
    held_loss: f64,
    held_right: f64,
}

/// Builds a model, with a vocabulary learned from texts, teaches it to write
/// each next token of them and scores it on the texts kept aside. Each text is
/// one document, from `<s>` to `</s>`.
fn taught(texts: &[String], aside: &[String], plan: &Plan, watch: &dyn Watch) -> Result<Taught> {
    let shape = plan.shape;
    let kept: Vec<String> = texts
        .iter()
        .filter(|t| !t.trim().is_empty())
        .cloned()
        .collect();
    let text: usize = texts.iter().chain(aside).map(String::len).sum();
    let room = watch.budget().map(|b| b.saturating_sub(2 * text));
    let pieces = learn_pieces(spelled_from(&kept, room), shape.vocab);
    let md = metadata(&shape, &pieces);
    let encoded = md.encode()?;
    let view = MetadataView::parse(&encoded)?;
    let words = Tokenizer::new(&view)?;
    let all = stream(&words, &kept)?;
    let lessons = cut(&all, shape.context);
    if lessons.len() < 2 {
        return Err(too_little());
    }
    let mut tape = Tape::new();
    let mut llm = fresh(&mut tape, &shape, pieces.tokens.len())?;
    let held = 2 * text
        + all.len() * std::mem::size_of::<u32>()
        + lessons.len() * std::mem::size_of::<&[u32]>();
    let mut mem = Memory::new(watch, &tape, held)?;
    let longest = vec![1; shape.context + 1];
    let mut batch = Batch::default();
    mem.measure(&mut tape, ROWS, |tape| {
        batch.fill(std::iter::once(longest.as_slice()));
        llm.loss(tape, &batch.tokens, batch.rows, Some(&batch.learn))
            .map_err(Error::from)
    })?;
    let loss = learn(&mut tape, &mut llm, &mut mem, &lessons, plan, watch)?;
    let aside = stream(&words, aside)?;
    let (held_loss, held_right) = score(&mut tape, &mut llm, &cut(&aside, shape.context))?;
    let file = whole_model(weights(&tape, &llm, &shape)?, md)?;
    Ok(Taught {
        file,
        loss,
        held_loss,
        held_right,
    })
}

/// What learning the pieces of words takes for each character of a word
/// it hasn't seen before, at the most, and for the word itself.
const PER_CHAR: usize = 64;
const PER_WORD: usize = 48;

/// The first of the texts whose different words leave learning their
/// pieces within room bytes: all of them without a limit, or when they
/// hold too few characters to need more. The pieces of the most common
/// words are then learned from those, and the words of the rest are
/// spelled in them.
fn spelled_from(texts: &[String], room: Option<usize>) -> &[String] {
    let Some(room) = room else {
        return texts;
    };
    let size: usize = texts.iter().map(String::len).sum();
    if size.saturating_mul(PER_CHAR + PER_WORD) <= room {
        return texts;
    }
    let mut seen = HashSet::new();
    let mut need = 0usize;
    for (i, t) in texts.iter().enumerate() {
        for w in t.split(' ').filter(|w| !w.is_empty()) {
            let mut h = std::hash::DefaultHasher::new();
            w.hash(&mut h);
            if seen.insert(h.finish()) {
                let chars = w.chars().count() + 1;
                need = need.saturating_add(chars * PER_CHAR + PER_WORD);
            }
        }
        if need > room {
            return texts.get(..i).unwrap_or_default();
        }
    }
    texts
}

fn too_little() -> Error {
    Error::Table(
        "there is too little writing to teach a language model from scratch; a few megabytes \
         make a start"
            .into(),
    )
}

/// The metadata of a model taught here, as a GGUF file of a Llama model
/// holds it.
fn metadata(s: &Shape, p: &Pieces) -> Metadata {
    let int = |n: usize| Value::Int(i64::try_from(n).unwrap_or(i64::MAX));
    let text = |s: &str| Value::String(s.into());
    let mut md = Metadata::new();
    md.insert("general.architecture", text("llama"))
        .insert("general.name", text("taught from scratch"))
        .insert("llama.context_length", int(s.context))
        .insert("llama.embedding_length", int(s.embed))
        .insert("llama.feed_forward_length", int(s.hidden))
        .insert("llama.block_count", int(s.layers))
        .insert("llama.attention.head_count", int(s.heads))
        .insert("llama.attention.head_count_kv", int(s.heads))
        .insert("llama.rope.dimension_count", int(s.embed / s.heads))
        .insert("llama.rope.freq_base", Value::Float(10_000.0))
        .insert("llama.attention.layer_norm_rms_epsilon", Value::Float(1e-5))
        .insert("llama.vocab_size", int(p.tokens.len()))
        .insert("tokenizer.ggml.model", text("llama"))
        .insert("tokenizer.ggml.tokens", Value::Strings(p.tokens.clone()))
        .insert("tokenizer.ggml.scores", Value::Floats(p.scores.clone()))
        .insert("tokenizer.ggml.token_type", Value::Ints(p.kinds.clone()))
        .insert("tokenizer.ggml.unknown_token_id", int(0))
        .insert("tokenizer.ggml.bos_token_id", int(1))
        .insert("tokenizer.ggml.eos_token_id", int(2))
        .insert("tokenizer.ggml.add_bos_token", Value::Bool(true))
        .insert("tokenizer.ggml.add_space_prefix", Value::Bool(true));
    md
}

/// The tokens of texts one after another, each from `<s>` to `</s>`.
fn stream(words: &Tokenizer<'_>, texts: &[String]) -> Result<Vec<u32>> {
    let (mut out, mut encoder) = (Vec::new(), Encoder::new());
    for t in texts {
        words.encode(t, true, &mut encoder, &mut out)?;
        out.push(words.eos());
    }
    Ok(out)
}

/// Cuts a stream of tokens into pieces of context + 1, one every context
/// tokens, so each token but the first is learned once.
fn cut(stream: &[u32], context: usize) -> Vec<&[u32]> {
    (0..stream.len().saturating_sub(1))
        .step_by(context.max(1))
        .filter_map(|i| stream.get(i..stream.len().min(i + context + 1)))
        .filter(|p| p.len() >= 2)
        .collect()
}

/// A model of the shape with fresh weights: the embeddings and projections
/// from N(0, 0.02²), the last projection of each block's attention and MLP
/// scaled down by the depth, as GPT-2 does, and the norms one.
fn fresh(tape: &mut Tape<f32>, s: &Shape, vocab: usize) -> Result<Llm> {
    let cfg = LlmConfig {
        // A piece is a token longer than the context.
        rope_interleaved: true,
        ..LlmConfig::llama(
            vocab,
            s.context + 1,
            s.embed,
            s.hidden,
            s.layers,
            s.heads,
            s.heads,
        )
    };
    let llm = Llm::new(tape, cfg, &mut Rng::seed_from_u64(SEED))?;
    let mut rng = Rand::new(Pcg::new(SEED, 0xf2e5));
    let mut normal = |std: f64, n: usize| normal(&mut rng, std, n);
    let (d, h) = (s.embed, s.hidden);
    let deep = 0.02 / (2.0 * s.layers as f64).sqrt();
    let params = llm.params();
    let param = |i: usize| {
        let p = params.get(i).copied();
        p.ok_or_else(|| Error::Other("the model has fewer weights than its shape".into()))
    };
    // The order Go draws them in: the embedding, the output, then each
    // block's q, k, v and o, gate, up and down, each [out, in].
    let embedding = normal(0.02, vocab * d);
    put(tape, param(0)?, &embedding, None)?;
    let output = normal(0.02, vocab * d);
    put(
        tape,
        param(params.len().saturating_sub(1))?,
        &output,
        Some(vocab),
    )?;
    // A block's are its norm, q, k, v, o, the MLP's norm, gate, up, down.
    for block in 0..s.layers {
        let at = 1 + 9 * block;
        let drawn = [(1, 0.02, d), (2, 0.02, d), (3, 0.02, d), (4, deep, d)];
        let mlp = [(6, 0.02, h), (7, 0.02, h), (8, deep, d)];
        for (k, std, out) in drawn.into_iter().chain(mlp) {
            let values = normal(std, out * if k == 8 { h } else { d });
            put(tape, param(at + k)?, &values, Some(out))?;
        }
    }
    Ok(llm)
}

/// Teaches the model from the pieces, a batch at a time: AdamW warms up,
/// then follows a cosine down to a tenth. Returns the mean loss of the
/// last epoch.
fn learn(
    tape: &mut Tape<f32>,
    llm: &mut Llm,
    mem: &mut Memory,
    lessons: &[&[u32]],
    plan: &Plan,
    watch: &dyn Watch,
) -> Result<f64> {
    let per_epoch = lessons.len().div_ceil(BATCH);
    let total = (per_epoch * plan.epochs).min(plan.steps);
    let warm = (total / 10).clamp(1, 100);
    let epochs = total.div_ceil(per_epoch.max(1));
    let mut opt = Optimizer::adamw(LEARNING_RATE)
        .betas(0.9, 0.95)
        .weight_decay(0.1)
        .clip_grad_norm(1.0);
    let mut rng = Rand::new(Pcg::new(SEED, 0x11a));
    let (mut step, mut loss) = (0, 0.0);
    let mut batch = Batch::default();
    for epoch in 0..epochs {
        let order = rng.perm(lessons.len());
        let (mut sum, mut n) = (0.0, 0);
        for part in order.chunks(BATCH) {
            if step >= total {
                break;
            }
            go_on(watch)?;
            opt.set_lr(rate(step, warm, total));
            let part: Vec<&[u32]> = part
                .iter()
                .filter_map(|&i| lessons.get(i).copied())
                .collect();
            // The loss is the mean over the tokens learned, every one but
            // the first of each piece.
            let learned: Vec<f64> = part
                .iter()
                .map(|p| p.len().saturating_sub(1) as f64)
                .collect();
            let v = mem.step(tape, &learned, |tape, some| {
                batch.fill(part.get(some).unwrap_or_default().iter().copied());
                Ok(llm.loss(tape, &batch.tokens, batch.rows, Some(&batch.learn))?)
            })?;
            let v = f64::from(v);
            if v.is_nan() {
                return Err(Error::Other(
                    "llm: teach: the loss became NaN; try a smaller learning rate".into(),
                ));
            }
            opt.step(tape)?;
            tape.zero_grad();
            tape.reset();
            sum += v;
            n += 1;
            step += 1;
        }
        if n > 0 {
            loss = sum / f64::from(n);
        }
        watch.progress(epoch + 1, epochs);
    }
    Ok(loss)
}

/// The learning rate of a step: rising to its peak over the warm steps,
/// then along a cosine down to a tenth of it.
fn rate(step: usize, warm: usize, total: usize) -> f64 {
    if step < warm {
        return LEARNING_RATE * (step + 1) as f64 / warm as f64;
    }
    let f = (step - warm) as f64 / total.saturating_sub(warm).max(1) as f64;
    LEARNING_RATE * (0.1 + 0.9 * 0.5 * (1.0 + (std::f64::consts::PI * f).cos()))
}

/// Pieces laid out as rows of one length, the shorter padded at their end
/// with tokens that are not learned.
#[derive(Default)]
struct Batch {
    tokens: Vec<u32>,
    learn: Vec<bool>,
    rows: usize,
}

impl Batch {
    fn fill<'a>(&mut self, pieces: impl Iterator<Item = &'a [u32]> + Clone) {
        let width = pieces.clone().map(<[u32]>::len).max().unwrap_or(0);
        self.tokens.clear();
        self.learn.clear();
        self.rows = 0;
        for p in pieces {
            let pad = width - p.len();
            self.tokens
                .extend(p.iter().copied().chain(std::iter::repeat_n(0, pad)));
            self.learn
                .extend(std::iter::repeat_n(true, p.len()).chain(std::iter::repeat_n(false, pad)));
            self.rows += 1;
        }
    }
}

/// The mean loss per token of the pieces, and the share of their tokens
/// the model guesses right; 0 and 0 without any.
fn score(tape: &mut Tape<f32>, llm: &mut Llm, pieces: &[&[u32]]) -> Result<(f64, f64)> {
    let (mut loss, mut right, mut count) = (0.0, 0, 0);
    for p in pieces {
        let scored = llm.score(tape, p, 1, None);
        tape.reset();
        let (l, r, c) = scored?;
        loss += l * c as f64;
        right += r;
        count += c;
    }
    let count = count.max(1) as f64;
    Ok((loss / count, right as f64 / count))
}

/// The model's weights by the names a GGUF file gives them, each matrix
/// [out, in].
fn weights(tape: &Tape<f32>, llm: &Llm, s: &Shape) -> Result<Named> {
    let params = llm.params();
    let mut names = vec![("token_embd.weight".to_owned(), false)];
    for b in 0..s.layers {
        let p = format!("blk.{b}.");
        names.push((format!("{p}attn_norm.weight"), false));
        for w in ["attn_q", "attn_k", "attn_v", "attn_output"] {
            names.push((format!("{p}{w}.weight"), true));
        }
        names.push((format!("{p}ffn_norm.weight"), false));
        for w in ["ffn_gate", "ffn_up", "ffn_down"] {
            names.push((format!("{p}{w}.weight"), true));
        }
    }
    names.push(("output_norm.weight".into(), false));
    names.push(("output.weight".into(), true));
    if names.len() != params.len() {
        return Err(Error::Other(
            "the model has other weights than its shape".into(),
        ));
    }
    let mut out = Named::default();
    for ((name, turned), p) in names.into_iter().zip(params) {
        if turned {
            out.turned(&name, tape, p)?;
        } else {
            out.add(&name, tape, p, tape.value(p)?.dims())?;
        }
    }
    Ok(out)
}

/// The whole Mimir Model file of weights named as GGUF names them: with the
/// forward pass that a GGUF model gets when it is converted, so it runs and
/// fine-tunes as one does.
fn whole_model(tensors: Named, metadata: Metadata) -> Result<Vec<u8>> {
    let tensors = tensors
        .0
        .into_iter()
        .map(|(name, shape, data)| SourceTensor {
            name,
            dtype: DType::F32,
            shape,
            data: Cow::Owned(data),
        });
    let mut source = Source {
        format: Format::Gguf,
        tensors: tensors.collect(),
        metadata,
        graph: None,
    };
    let built = LlamaConfig::read(&source.metadata, 0).and_then(|c| {
        let options = LlamaOptions {
            context: c.max_context.min(CONTEXT),
            a8: true,
            f16_cache: true,
            slots: 1,
        };
        build_llama(&mut source, &options)?;
        source.to_vec(true)
    });
    built.map_err(|e| Error::Other(format!("couldn't build the language model: {e}")))
}

/// A small model taught a few steps from texts, for the tests of what
/// takes a language model.
#[cfg(test)]
pub(crate) fn tiny(texts: &[String]) -> Result<Vec<u8>> {
    let plan = Plan {
        shape: SMALL,
        steps: 4,
        epochs: 1,
    };
    Ok(taught(texts, &[], &plan, &mimir_arch::Unwatched)?.file)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
pub(crate) mod tests {
    use super::*;
    use crate::parts::parts_of;
    use crate::parts::tests::{apart, Budget};
    use ferrostat::llm::Pretrained;
    use ferrostat::map::Map;

    /// Some writing: the lines of the repository's README.
    pub(crate) fn lines() -> Vec<String> {
        let readme = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../README.md");
        let text = std::fs::read_to_string(readme).unwrap();
        text.lines()
            .filter(|l| !l.trim().is_empty())
            .map(str::to_owned)
            .collect()
    }

    #[test]
    fn pieces_are_learned_from_the_texts_that_fit() {
        let texts: Vec<String> = (0..100).map(|i| format!("w{i:03} x{i:03}")).collect();
        assert_eq!(spelled_from(&texts, None).len(), 100);
        assert_eq!(spelled_from(&texts, Some(1 << 30)).len(), 100);
        // Each text has two words of four characters of its own.
        let each = 2 * (5 * PER_CHAR + PER_WORD);
        assert_eq!(spelled_from(&texts, Some(10 * each)), &texts[..10]);
        assert!(spelled_from(&texts, Some(1)).is_empty());
    }

    #[test]
    fn teaches_the_same_in_parts() {
        let texts = lines();
        let plan = Plan {
            shape: SMALL,
            steps: 3,
            epochs: 1,
        };
        let whole = taught(&texts, &[], &plan, &mimir_arch::Unwatched).unwrap();
        let roomy = taught(&texts, &[], &plan, &Budget(1 << 40)).unwrap();
        assert!(whole.file == roomy.file, "not the same with room");
        parts_of(3);
        let parts = taught(&texts, &[], &plan, &mimir_arch::Unwatched).unwrap();
        parts_of(usize::MAX);
        assert!(
            (whole.loss - parts.loss).abs() < 1e-4,
            "{} {}",
            whole.loss,
            parts.loss
        );
        let d = apart(&whole.file, &parts.file);
        assert!(d < 2e-4, "{d} apart");
    }

    #[test]
    fn a_taught_model_runs_as_a_converted_one_does() {
        let texts = lines();
        let (aside, learn) = texts.split_at(texts.len() / 10);
        let plan = Plan {
            shape: SMALL,
            steps: 4,
            epochs: 1,
        };
        let got = taught(learn, aside, &plan, &mimir_arch::Unwatched).unwrap();
        assert!(got.loss.is_finite() && got.held_loss > 0.0, "{}", got.loss);

        // The file is a language model of its own, with its forward pass.
        let file = mim::File::parse(&got.file).unwrap();
        let md = file.metadata().unwrap();
        assert_eq!(md.get_str("general.architecture"), Some("llama"));
        assert!(file.section(mim::SectionKind::GRAPH).is_some());
        let words = Tokenizer::new(&md).unwrap();
        let aside = stream(&words, aside).unwrap();
        let pieces = cut(&aside, SMALL.context);
        let mut model = Pretrained::from_map(Map::from_bytes(&got.file).unwrap()).unwrap();
        let learned: Vec<Vec<bool>> = pieces.iter().map(|p| vec![true; p.len()]).collect();
        let (mut sum, mut right, mut count) = (0.0, 0, 0);
        for (p, l) in pieces.iter().zip(&learned) {
            let s = model.score(&[p], &[l]).unwrap();
            sum += s.loss * s.total as f64;
            right += s.right;
            count += s.total;
        }
        let loss = sum / count as f64;
        assert!(
            (loss - got.held_loss).abs() < 1e-3,
            "{loss} {}",
            got.held_loss
        );
        assert!((right as f64 / count as f64 - got.held_right).abs() < 0.01);
    }

    #[test]
    fn chats_are_written_plainly() {
        let m = |role: &str, content: &str| Message {
            role: role.into(),
            content: content.into(),
        };
        let chat = [
            m("system", "Be brief."),
            m("user", "Hi"),
            m("assistant", "Hello"),
        ];
        assert_eq!(
            plain_chat(&chat),
            "Be brief.\n\nUser: Hi\nAssistant: Hello\n"
        );
    }

    #[test]
    fn writing_is_cut_into_pieces_one_longer_than_the_context() {
        let s: Vec<u32> = (0..10).collect();
        let pieces = cut(&s, 4);
        assert_eq!(pieces, [&s[0..5], &s[4..9], &s[8..10]]);
        assert!(cut(&s[..1], 4).is_empty());
    }
}
