// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! A small CLIP taught from nothing: an encoder of photos and one of words,
//! taught to put each photo near its own words and away from the others of its
//! batch, and written as a CLIP converted from Hugging Face is.

use std::ops::Range;

use ferrostat::map::Map;
use ferrostat::nn::optim::Optimizer;
use ferrostat::nn::{LayerNorm, Linear, Module};
use ferrostat::random::Rng;
use ferrostat::tensor::{Conv2d, Tape, Tensor, Var};
use ferrostat::vision::{Clip, Image};
use mim::{Metadata, Value};
use mimir_arch::learner::go_on;
use mimir_arch::Watch;
use mimir_data::gorand::{Pcg, Rand};

use super::layers::{rate, unit, Act, Layer, Names, Shape};
use crate::error::{Error, Result};
use crate::parts::{Memory, Paired, FIRST, SECOND};
use crate::pieces::learn_photo_words;
use crate::weights::{normal, Named};

/// The shape of one of the two encoders.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Tower {
    pub embed: usize,
    pub layers: usize,
    pub heads: usize,
    pub hidden: usize,
}

/// What a photo search model is, and how it is taught.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Options {
    /// Both encoders have this shape.
    pub tower: Tower,
    /// The features of the space both share.
    pub projection: usize,
    /// The most tokens of the vocabulary learned from the words.
    pub vocab: usize,
    pub epochs: usize,
    pub seed: u64,
}

/// The side of a photo, in pixels, as the server keeps photos, and of each
/// patch the encoder reads.
const IMAGE_SIZE: usize = mimir_arch::media::PHOTO_SIZE;
const PATCH_SIZE: usize = 8;
/// The most tokens of a text, with the start and the end.
const CONTEXT: usize = 32;
pub(super) const BATCH: usize = 64;
const LEARNING_RATE: f64 = 5e-4;
const EPS: f64 = 1e-5;
const MEAN: [f64; 3] = [0.481_454_66, 0.457_827_5, 0.408_210_73];
const STD: [f64; 3] = [0.268_629_54, 0.261_302_58, 0.275_777_11];

/// The fewest photos with words it learns from.
const MIN_PAIRS: usize = 8;

const NAMES: Names = Names {
    norm: "layer_norm1",
    attention: "self_attn",
    cross_norm: "",
    cross: "",
    mlp_norm: "layer_norm2",
    up: "mlp.fc1",
    down: "mlp.fc2",
};

/// A photo, red, green and blue planes of [`IMAGE_SIZE`] square, and the
/// words for it.
pub(super) type Pair<'a> = (&'a [u8], &'a str);

/// Teaches a CLIP from the pairs and returns its file. Each step is taken
/// in parts that fit the memory the run may use, as [`Memory`] says, and
/// a photo is prepared for the encoder only when a step sees it.
pub(super) fn teach(pairs: &[Pair<'_>], o: &Options, watch: &dyn Watch) -> Result<Vec<u8>> {
    let texts: Vec<String> = pairs.iter().map(|(_, t)| (*t).to_owned()).collect();
    let (tokens, merges) = learn_photo_words(&texts, o.vocab);
    drop(texts);
    let md = metadata(o, &tokens, &merges);
    let mut tape = Tape::new();
    let mut net = Net::new(&mut tape, o, tokens.len())?;
    // A CLIP of the fresh weights prepares the photos and reads the words
    // as the one taught will.
    let fresh = net.file(&tape, &md)?;
    let held = fresh.len() + pairs.iter().map(|(px, _)| px.len()).sum::<usize>();
    let mut fresh = Clip::from_map(Map::keep(fresh))?;
    let mut photos = Vec::with_capacity(pairs.len());
    let mut prepared = Vec::new();
    for (px, words) in pairs {
        if words.trim().is_empty() {
            continue;
        }
        if prepare(&mut fresh, px, &mut prepared).is_ok() {
            photos.push((*px, fresh.tokens(words)));
        }
    }
    if photos.len() < MIN_PAIRS {
        return Err(Error::Other(format!(
            "clip: too few photos with words to teach from: {}, want at least {MIN_PAIRS}",
            photos.len()
        )));
    }
    let mut mem = Memory::new(watch, &tape, held)?;
    let one = vec![0.0; prepared.len()];
    mem.measure(&mut tape, FIRST, |tape| net.see_unit(tape, &one))?;
    let longest = vec![0; CONTEXT];
    mem.measure(&mut tape, SECOND, |tape| net.read_unit(tape, &[&longest]))?;
    let mut how = Seeing {
        net: &mut net,
        fresh: &mut fresh,
        part: Vec::new(),
        pixels: Vec::new(),
        one: prepared,
    };
    learn(&mut tape, &mut how, &mut mem, &photos, o, watch)?;
    net.file(&tape, &md)
}

/// A photo prepared for the encoder, [3, s, s], into out.
fn prepare(fresh: &mut Clip, px: &[u8], out: &mut Vec<f32>) -> Result<()> {
    let rgb = interleaved(px);
    let image = Image::new(&rgb, IMAGE_SIZE, IMAGE_SIZE)?;
    Ok(fresh.prepare_into(&[image], out)?)
}

/// The share of the photos, each with the number of its words, whose own
/// words fit them best of all words, as the model taught scores them.
pub(super) fn score(file: &[u8], words: &[String], photos: &[(&[u8], usize)]) -> Result<f64> {
    let mut clip = Clip::from_map(Map::from_bytes(file)?)?;
    let texts = clip.embed_texts(words)?;
    let rgb: Vec<Vec<u8>> = photos.iter().map(|(px, _)| interleaved(px)).collect();
    let images = rgb
        .iter()
        .map(|v| Image::new(v, IMAGE_SIZE, IMAGE_SIZE))
        .collect::<Result<Vec<_>, _>>()?;
    let seen = clip.embed_images(&images)?;
    let mut scores = Vec::new();
    clip.scores_into(&seen, &texts, &mut scores)?;
    let best = |s: &[f64]| {
        let mut at = None;
        let mut top = f64::NEG_INFINITY;
        for (c, &v) in s.iter().enumerate() {
            if v > top {
                (top, at) = (v, Some(c));
            }
        }
        at
    };
    let rows = scores.chunks(words.len().max(1));
    let right = rows
        .zip(photos)
        .filter(|(s, (_, c))| best(s) == Some(*c))
        .count();
    Ok(right as f64 / photos.len().max(1) as f64)
}

/// Red, green and blue planes as the pixels of an image, one after another.
pub(super) fn interleaved(planes: &[u8]) -> Vec<u8> {
    let n = planes.len() / 3;
    let mut out = vec![0; 3 * n];
    for (c, plane) in planes.chunks(n.max(1)).take(3).enumerate() {
        for (i, &v) in plane.iter().enumerate() {
            if let Some(o) = out.get_mut(3 * i + c) {
                *o = v;
            }
        }
    }
    out
}

/// A photo and the tokens of its words.
type Pictured<'a> = (&'a [u8], Vec<u32>);

/// Teaches the network by CLIP's loss over each batch: AdamW warms up,
/// then follows half a cosine to 0. Photos are mirrored at random.
fn learn<'p>(
    tape: &mut Tape<f32>,
    how: &mut Seeing<'_, 'p>,
    mem: &mut Memory,
    photos: &'p [Pictured<'p>],
    o: &Options,
    watch: &dyn Watch,
) -> Result<()> {
    let mut opt = Optimizer::adamw(LEARNING_RATE)
        .weight_decay(0.1)
        .clip_grad_norm(1.0);
    let mut rng = Rand::new(Pcg::new(o.seed, 0xc11b));
    let total = photos.len().div_ceil(BATCH) * o.epochs;
    let warm = (total / 10).clamp(1, 200);
    let mut step = 0;
    for epoch in 0..o.epochs {
        let order = rng.perm(photos.len());
        for part in order.chunks(BATCH) {
            if part.len() < 2 {
                break;
            }
            go_on(watch)?;
            opt.set_lr(rate(LEARNING_RATE, 0.0, step, warm, total));
            how.part.clear();
            for (px, ids) in part.iter().filter_map(|&k| photos.get(k)) {
                let mirrored = rng.int_n(2) == 0;
                how.part.push((*px, ids.as_slice(), mirrored));
            }
            let v = mem.step_paired(tape, [how.part.len(); 2], how)?;
            if v.is_nan() {
                return Err(Error::Other(
                    "clip: teach: the loss became NaN; try a smaller learning rate".into(),
                ));
            }
            opt.step(tape)?;
            tape.zero_grad();
            tape.reset();
            how.net.hold_scale(tape)?;
            step += 1;
        }
        watch.progress(epoch + 1, o.epochs);
    }
    Ok(())
}

/// What a step sees: the photos of a batch, the tokens of their words and
/// whether each is mirrored, and the network and what prepares them.
struct Seeing<'n, 'p> {
    net: &'n mut Net,
    fresh: &'n mut Clip,
    part: Vec<(&'p [u8], &'p [u32], bool)>,
    /// The prepared pixels of the photos a step sees at once.
    pixels: Vec<f32>,
    /// One photo prepared.
    one: Vec<f32>,
}

impl<'p> Seeing<'_, 'p> {
    /// Prepares the photos of the part in a range, mirrored where they are.
    fn pixels(&mut self, some: Range<usize>) -> Result<()> {
        self.pixels.clear();
        for (px, _, mirrored) in self.part.get(some).unwrap_or_default() {
            prepare(self.fresh, px, &mut self.one)?;
            if *mirrored {
                self.pixels.extend(flipped(&self.one, IMAGE_SIZE));
            } else {
                self.pixels.extend_from_slice(&self.one);
            }
        }
        Ok(())
    }

    /// The tokens of the words of the part in a range.
    fn rows(&self, some: Range<usize>) -> Vec<&'p [u32]> {
        let some = self.part.get(some).unwrap_or_default();
        some.iter().map(|(_, ids, _)| *ids).collect()
    }
}

impl Paired for Seeing<'_, '_> {
    fn whole(&mut self, tape: &mut Tape<f32>) -> Result<Var> {
        let all = 0..self.part.len();
        self.pixels(all.clone())?;
        let rows = self.rows(all);
        self.net.loss(tape, &self.pixels, &rows)
    }

    fn embed(&mut self, tape: &mut Tape<f32>, side: usize, some: Range<usize>) -> Result<Var> {
        if side == 0 {
            self.pixels(some)?;
            return self.net.see_unit(tape, &self.pixels);
        }
        let rows = self.rows(some);
        self.net.read_unit(tape, &rows)
    }

    fn loss(&mut self, tape: &mut Tape<f32>, a: Var, b: Var) -> Result<Var> {
        self.net.pair_loss(tape, a, b, self.part.len())
    }
}

/// Prepared pixels, [3, s, s], mirrored left to right.
fn flipped(px: &[f32], s: usize) -> impl Iterator<Item = f32> + '_ {
    px.chunks(s.max(1))
        .flat_map(|row| row.iter().rev().copied())
}

/// A CLIP whose every weight learns.
struct Net {
    tower: Tower,
    patch: Var,
    class: Var,
    places: Var,
    before: LayerNorm,
    vision: Vec<Layer>,
    after: LayerNorm,
    to_shared: Linear,
    words: Var,
    word_places: Var,
    text: Vec<Layer>,
    last: LayerNorm,
    text_to_shared: Linear,
    scale: Var,
}

impl Net {
    /// Fresh weights: the patches, places and words, the layers as PyTorch
    /// starts them.
    fn new(tape: &mut Tape<f32>, o: &Options, vocab: usize) -> Result<Self> {
        let t = o.tower;
        let mut draw = Rand::new(Pcg::new(o.seed, 0xc0de));
        let mut rng = Rng::seed_from_u64(o.seed);
        let grid = IMAGE_SIZE / PATCH_SIZE;
        let mut drawn = |tape: &mut Tape<f32>, std: f64, dims: &[usize]| -> Result<Var> {
            let values = normal(&mut draw, std, dims.iter().product());
            Ok(tape.param(Tensor::from_vec(dims, values)?)?)
        };
        let patch = drawn(tape, 0.02, &[t.embed, 3, PATCH_SIZE, PATCH_SIZE])?;
        let class = drawn(tape, 0.02, &[t.embed])?;
        let places = drawn(tape, 0.01, &[1 + grid * grid, t.embed])?;
        let words = drawn(tape, 0.02, &[vocab, t.embed])?;
        let word_places = drawn(tape, 0.01, &[CONTEXT, t.embed])?;
        let shape = Shape {
            d: t.embed,
            heads: t.heads,
            hidden: t.hidden,
            eps: EPS,
            act: Act::QuickGelu,
            key_bias: true,
            cross: false,
        };
        let norm = |tape: &mut Tape<f32>| LayerNorm::new(tape, t.embed).map(|n| n.eps(EPS));
        let mut stack = |tape: &mut Tape<f32>| -> Result<Vec<Layer>> {
            (0..t.layers)
                .map(|_| Layer::new(tape, &shape, &mut rng))
                .collect()
        };
        let (before, vision, after) = (norm(tape)?, stack(tape)?, norm(tape)?);
        let (text, last) = (stack(tape)?, norm(tape)?);
        let mut rng = Rng::seed_from_u64(o.seed.wrapping_add(1));
        let to_shared = Linear::with_bias(tape, t.embed, o.projection, false, &mut rng)?;
        let text_to_shared = Linear::with_bias(tape, t.embed, o.projection, false, &mut rng)?;
        // CLIP starts its scale at 1/0.07.
        let scale = tape.param(Tensor::from_vec(&[1], vec![(1.0f32 / 0.07).ln()])?)?;
        Ok(Net {
            tower: t,
            patch,
            class,
            places,
            before,
            vision,
            after,
            to_shared,
            words,
            word_places,
            text,
            last,
            text_to_shared,
            scale,
        })
    }

    /// The embeddings of prepared photos, [n, projection].
    fn see(&mut self, tape: &mut Tape<f32>, pixels: &[f32]) -> Result<Var> {
        let (e, grid) = (self.tower.embed, IMAGE_SIZE / PATCH_SIZE);
        let n = pixels.len() / (3 * IMAGE_SIZE * IMAGE_SIZE);
        let x = tape.input_slice(&[n, 3, IMAGE_SIZE, IMAGE_SIZE], pixels)?;
        let x = tape.conv2d(x, self.patch, Conv2d::new(PATCH_SIZE, 0))?;
        let x = tape.reshape(x, &[n, e, grid * grid])?;
        let x = tape.permute(x, &[0, 2, 1])?;
        let class = tape.reshape(self.class, &[1, 1, e])?;
        let class = tape.expand(class, &[n, 1, e])?;
        let x = tape.cat(&[class, x], 1)?;
        let x = tape.add(x, self.places)?;
        let mut x = self.before.forward(tape, x)?;
        for l in &mut self.vision {
            x = l.forward(tape, x, false, None)?;
        }
        let first = tape.narrow(x, 1, 0, 1)?;
        let first = tape.reshape(first, &[n, e])?;
        let first = self.after.forward(tape, first)?;
        Ok(self.to_shared.forward(tape, first)?)
    }

    /// The embeddings of texts' tokens, [n, projection]: the features of
    /// each one's last token.
    fn read(&mut self, tape: &mut Tape<f32>, rows: &[&[u32]]) -> Result<Var> {
        let (n, e) = (rows.len(), self.tower.embed);
        let s = rows.iter().map(|r| r.len()).max().unwrap_or(1).max(1);
        let pad = rows.iter().find_map(|r| r.last()).copied().unwrap_or(0);
        let mut ids = Vec::with_capacity(n * s);
        let mut ends = Vec::with_capacity(n);
        for (i, r) in rows.iter().enumerate() {
            ids.extend(r.iter().map(|&t| t as usize));
            ids.resize((i + 1) * s, pad as usize);
            ends.push(i * s + r.len().max(1) - 1);
        }
        let y = tape.index_select(self.words, &ids)?;
        let y = tape.reshape(y, &[n, s, e])?;
        let places = tape.narrow(self.word_places, 0, 0, s)?;
        let mut y = tape.add(y, places)?;
        for l in &mut self.text {
            y = l.forward(tape, y, true, None)?;
        }
        let y = self.last.forward(tape, y)?;
        let y = tape.reshape(y, &[n * s, e])?;
        let y = tape.index_select(y, &ends)?;
        Ok(self.text_to_shared.forward(tape, y)?)
    }

    /// The unit embeddings of prepared photos, [n, projection].
    fn see_unit(&mut self, tape: &mut Tape<f32>, pixels: &[f32]) -> Result<Var> {
        let photos = self.see(tape, pixels)?;
        unit(tape, photos)
    }

    /// The unit embeddings of texts' tokens, [n, projection].
    fn read_unit(&mut self, tape: &mut Tape<f32>, rows: &[&[u32]]) -> Result<Var> {
        let texts = self.read(tape, rows)?;
        unit(tape, texts)
    }

    /// CLIP's loss: the cross-entropy of each photo's softmax over the
    /// batch's texts, and of each text's over its photos, averaged.
    fn loss(&mut self, tape: &mut Tape<f32>, pixels: &[f32], rows: &[&[u32]]) -> Result<Var> {
        let photos = self.see_unit(tape, pixels)?;
        let texts = self.read_unit(tape, rows)?;
        self.pair_loss(tape, photos, texts, rows.len())
    }

    /// CLIP's loss over the unit embeddings of n photos and of their
    /// texts.
    fn pair_loss(&self, tape: &mut Tape<f32>, photos: Var, texts: Var, n: usize) -> Result<Var> {
        let texts = tape.transpose(texts, 0, 1)?;
        let logits = tape.matmul(photos, texts)?;
        let scale = tape.exp(self.scale)?;
        let logits = tape.mul(logits, scale)?;
        let each: Vec<usize> = (0..n).collect();
        let a = tape.cross_entropy(logits, &each)?;
        let turned = tape.transpose(logits, 0, 1)?;
        let b = tape.cross_entropy(turned, &each)?;
        let both = tape.add(a, b)?;
        Ok(tape.scale(both, 0.5)?)
    }

    /// Keeps the scale at most 100, as CLIP does.
    fn hold_scale(&self, tape: &mut Tape<f32>) -> Result<()> {
        let top = 100f32.ln();
        let (v, _) = tape.param_mut(self.scale)?;
        v.iter_mut().for_each(|v| *v = v.min(top));
        Ok(())
    }

    /// The model's file, with the names Hugging Face's CLIPModel gives its
    /// weights.
    fn file(&self, tape: &Tape<f32>, md: &Metadata) -> Result<Vec<u8>> {
        let (t, grid) = (self.tower, IMAGE_SIZE / PATCH_SIZE);
        let (e, v) = ("vision_model.embeddings", "text_model.embeddings");
        let vocab = tape.value(self.words)?.dims().first().copied().unwrap_or(0);
        let mut out = Named::default();
        let patch = [t.embed, 3, PATCH_SIZE, PATCH_SIZE];
        out.add(
            &format!("{e}.patch_embedding.weight"),
            tape,
            self.patch,
            &patch,
        )?;
        out.add(
            &format!("{e}.class_embedding"),
            tape,
            self.class,
            &[t.embed],
        )?;
        let places = [1 + grid * grid, t.embed];
        out.add(
            &format!("{e}.position_embedding.weight"),
            tape,
            self.places,
            &places,
        )?;
        out.norm("vision_model.pre_layrnorm", tape, &self.before)?;
        out.norm("vision_model.post_layernorm", tape, &self.after)?;
        out.linear("visual_projection", tape, &self.to_shared)?;
        out.add(
            &format!("{v}.token_embedding.weight"),
            tape,
            self.words,
            &[vocab, t.embed],
        )?;
        let places = [CONTEXT, t.embed];
        out.add(
            &format!("{v}.position_embedding.weight"),
            tape,
            self.word_places,
            &places,
        )?;
        out.norm("text_model.final_layer_norm", tape, &self.last)?;
        out.linear("text_projection", tape, &self.text_to_shared)?;
        out.add("logit_scale", tape, self.scale, &[])?;
        for (tower, layers) in [("vision_model", &self.vision), ("text_model", &self.text)] {
            for (i, l) in layers.iter().enumerate() {
                l.write(
                    &mut out,
                    tape,
                    &format!("{tower}.encoder.layers.{i}."),
                    &NAMES,
                )?;
            }
        }
        out.write(md)
    }
}

/// The metadata of a model taught here, as mim-import writes a converted
/// CLIP's.
fn metadata(o: &Options, tokens: &[String], merges: &[(String, String)]) -> Metadata {
    let int = |n: usize| Value::Int(i64::try_from(n).unwrap_or(i64::MAX));
    let text = |s: &str| Value::String(s.into());
    let n = tokens.len();
    let mut md = Metadata::new();
    md.insert("general.architecture", text("clip"))
        .insert("general.name", text("taught from scratch"))
        .insert("clip.projection_dim", int(o.projection))
        .insert("clip.text.vocab_size", int(n))
        .insert("clip.text.context_length", int(CONTEXT))
        .insert("clip.vision.image_size", int(IMAGE_SIZE))
        .insert("clip.vision.patch_size", int(PATCH_SIZE))
        .insert("clip.image.resize", int(IMAGE_SIZE))
        .insert("clip.image.mean", Value::Floats(MEAN.to_vec()))
        .insert("clip.image.std", Value::Floats(STD.to_vec()))
        .insert("tokenizer.ggml.model", text("clip"))
        .insert("tokenizer.ggml.tokens", Value::Strings(tokens.to_vec()))
        .insert(
            "tokenizer.ggml.merges",
            Value::Strings(merges.iter().map(|(a, b)| format!("{a} {b}")).collect()),
        )
        .insert("tokenizer.ggml.bos_token_id", int(n.saturating_sub(2)))
        .insert("tokenizer.ggml.eos_token_id", int(n.saturating_sub(1)));
    for tower in ["text", "vision"] {
        let key = |k: &str| format!("clip.{tower}.{k}");
        md.insert(key("embedding_length"), int(o.tower.embed))
            .insert(key("block_count"), int(o.tower.layers))
            .insert(key("head_count"), int(o.tower.heads))
            .insert(key("feed_forward_length"), int(o.tower.hidden))
            .insert(key("layer_norm_epsilon"), Value::Float(EPS))
            .insert(key("activation"), text("quick_gelu"));
    }
    md
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::parts::parts_of;
    use crate::parts::tests::{apart, Budget};
    use crate::pieces::PhotoWords;
    use crate::weights::golden::same_as_go;
    use mimir_arch::media::PHOTO_PIXELS;
    use mimir_arch::Unwatched;

    /// The photo Go's test makes too: class c, number i.
    fn planes(c: usize, i: usize) -> Vec<u8> {
        (0..PHOTO_PIXELS)
            .map(|k| ((c * 80 + i * 3 + k * 7) % 256) as u8)
            .collect()
    }

    #[test]
    fn writes_the_file_go_writes() {
        let words = ["red dress", "blue shoe", "green hat"];
        let photos: Vec<(Vec<u8>, usize)> = (0..16).map(|i| (planes(i % 3, i), i % 3)).collect();
        let pairs: Vec<Pair<'_>> = photos
            .iter()
            .map(|(p, c)| (p.as_slice(), words[*c]))
            .collect();
        let small = Tower {
            embed: 32,
            layers: 1,
            heads: 2,
            hidden: 64,
        };
        let o = Options {
            tower: small,
            projection: 16,
            vocab: 600,
            epochs: 1,
            seed: 42,
        };
        let file = teach(&pairs, &o, &Unwatched).unwrap();
        same_as_go(&file, "clip");

        // ferrostat reads words as Go's tokenizer does.
        let texts: Vec<String> = pairs.iter().map(|(_, t)| (*t).to_owned()).collect();
        let (tokens, merges) = learn_photo_words(&texts, 600);
        let go = PhotoWords::new(&tokens, &merges, CONTEXT);
        let clip = Clip::from_map(Map::from_bytes(&file).unwrap()).unwrap();
        for w in words
            .iter()
            .chain(&["A red SHOE!", "unseen words, 42 of them"])
        {
            assert_eq!(clip.tokens(w), go.encode(w), "{w}");
        }

        let words: Vec<String> = words.iter().map(|w| (*w).to_owned()).collect();
        let held: Vec<(&[u8], usize)> = photos.iter().map(|(p, c)| (p.as_slice(), *c)).collect();
        let accuracy = score(&file, &words, &held).unwrap();
        assert!((0.0..=1.0).contains(&accuracy));
    }

    #[test]
    fn teaches_the_same_in_parts() {
        let words = ["red dress", "blue shoe", "green hat and a long scarf"];
        let photos: Vec<Vec<u8>> = (0..16).map(|i| planes(i % 3, i)).collect();
        let pairs: Vec<Pair<'_>> = photos
            .iter()
            .enumerate()
            .map(|(i, p)| (p.as_slice(), words[i % 3]))
            .collect();
        let o = Options {
            tower: Tower {
                embed: 32,
                layers: 1,
                heads: 2,
                hidden: 64,
            },
            projection: 16,
            vocab: 600,
            epochs: 3,
            seed: 42,
        };
        let whole = teach(&pairs, &o, &Unwatched).unwrap();
        let roomy = teach(&pairs, &o, &Budget(1 << 40)).unwrap();
        assert!(whole == roomy, "not the same with room");
        parts_of(3);
        let parts = teach(&pairs, &o, &Unwatched).unwrap();
        parts_of(usize::MAX);
        let d = apart(&whole, &parts);
        assert!(d < 2e-4, "{d} apart");
    }

    #[test]
    fn too_few_photos() {
        let px = planes(0, 0);
        let pairs = vec![(px.as_slice(), "red dress"); 7];
        let small = Tower {
            embed: 32,
            layers: 1,
            heads: 2,
            hidden: 64,
        };
        let o = Options {
            tower: small,
            projection: 16,
            vocab: 600,
            epochs: 1,
            seed: 42,
        };
        let e = teach(&pairs, &o, &Unwatched).unwrap_err();
        assert_eq!(
            e.to_string(),
            "clip: too few photos with words to teach from: 7, want at least 8"
        );
    }

    #[test]
    fn mirrors_rows() {
        let px: Vec<f32> = (0..12).map(|v| v as f32).collect();
        let got: Vec<f32> = flipped(&px, 2).collect();
        assert_eq!(got, [1., 0., 3., 2., 5., 4., 7., 6., 9., 8., 11., 10.]);
    }
}
