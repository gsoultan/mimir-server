// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! A small Whisper taught from nothing: an encoder of the spectrogram and a
//! decoder that writes its words, with a byte-level vocabulary learned from
//! them, written as a Whisper converted from Hugging Face is.

use std::borrow::Cow;

use ferrostat::audio::{Speech, Whisper};
use ferrostat::map::Map;
use ferrostat::nn::optim::Optimizer;
use ferrostat::nn::{Conv1dLayer, LayerNorm, Module};
use ferrostat::random::Rng;
use ferrostat::tensor::{Conv1d, Tape, Tensor, Var};
use mim::{Metadata, Value};
use mimir_arch::learner::go_on;
use mimir_arch::Watch;
use mimir_data::gorand::{Pcg, Rand};

use super::layers::{rate, Act, Layer, Names, Shape};
use crate::error::{Error, Result};
use crate::parts::{Memory, ROWS};
use crate::pieces::{Spelling, CONTROL};
use crate::weights::{normal, Named};

/// What a speech to text model is, and how it is taught.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Options {
    pub embed: usize,
    pub encoder_layers: usize,
    pub decoder_layers: usize,
    pub heads: usize,
    pub hidden: usize,
    /// The most tokens of the vocabulary, its three special ones included.
    pub vocab: usize,
    /// The most tokens the decoder reads, the special ones included.
    pub text_context: usize,
    /// The window heard at once.
    pub seconds: usize,
    pub epochs: usize,
    pub batch: usize,
    pub seed: u64,
}

const LEARNING_RATE: f64 = 1e-3;
const MELS: usize = 80;
const RATE: usize = mimir_arch::media::SOUND_RATE as usize;
const FFT: usize = 400;
const HOP: usize = 160;
const EPS: f64 = 1e-5;

/// The fewest recordings with words it learns from.
const MIN_RECORDINGS: usize = 8;

/// The tokens that say what to do, after the learned ones.
const SPECIALS: [&str; 3] = ["<|endoftext|>", "<|startoftranscript|>", "<|notimestamps|>"];

const NAMES: Names = Names {
    norm: "self_attn_layer_norm",
    attention: "self_attn",
    cross_norm: "encoder_attn_layer_norm",
    cross: "encoder_attn",
    mlp_norm: "final_layer_norm",
    up: "fc1",
    down: "fc2",
};

impl Options {
    fn frames(&self) -> usize {
        self.seconds * RATE / HOP
    }

    /// The encoder's positions: the second convolution halves the frames.
    fn audio_context(&self) -> usize {
        self.frames() / 2
    }
}

/// A recording, at [`RATE`], and the words said in it.
pub(super) type Recording<'a> = (&'a [f32], &'a str);

/// Recordings and the words said in each. Their samples are asked for
/// whenever they are heard, so that a run need not hold them all.
pub(super) trait Sounds {
    /// How many recordings there are.
    fn count(&self) -> usize;
    /// The words said in recording i; nothing past the last.
    fn words(&self, i: usize) -> &str;
    /// The samples of recording i, at [`RATE`].
    fn samples(&self, i: usize) -> Result<Cow<'_, [f32]>>;
}

impl Sounds for Vec<Recording<'_>> {
    fn count(&self) -> usize {
        self.len()
    }

    fn words(&self, i: usize) -> &str {
        self.get(i).map_or("", |r| r.1)
    }

    fn samples(&self, i: usize) -> Result<Cow<'_, [f32]>> {
        Ok(Cow::Borrowed(self.get(i).map_or(&[][..], |r| r.0)))
    }
}

/// A recording ready to be heard.
struct Heard {
    /// Which of the recordings it is.
    at: usize,
    /// The tokens the decoder reads and writes: the start, no timestamps,
    /// the words and the end.
    seq: Vec<u32>,
    /// Its spectrogram, while there is room to hold it.
    mel: Option<Mel>,
}

/// A spectrogram without the frames of silence that fill its window up:
/// the first frames of each band, and what all those after them hold.
struct Mel {
    bands: usize,
    frames: usize,
    kept: Vec<f32>,
    fill: f32,
}

impl Mel {
    /// The spectrogram of a window of so many frames, band after band, kept
    /// without the frames at its end that all hold the same.
    fn trim(mel: &[f32], frames: usize) -> Mel {
        let fill = mel.get(frames.saturating_sub(1)).copied().unwrap_or(0.0);
        let same = |v: &f32| v.to_bits() == fill.to_bits();
        let bands = mel.chunks(frames.max(1));
        let used = bands
            .clone()
            .map(|band| band.iter().rposition(|v| !same(v)).map_or(0, |at| at + 1))
            .max()
            .unwrap_or(0);
        let kept = bands.clone().flat_map(|band| band.iter().take(used));
        Mel {
            bands: bands.len(),
            frames: used,
            kept: kept.copied().collect(),
            fill,
        }
    }

    /// The bytes it holds.
    fn bytes(&self) -> usize {
        self.kept.capacity() * std::mem::size_of::<f32>()
    }

    /// The whole spectrogram of a window of so many frames, after out.
    fn fill_into(&self, frames: usize, out: &mut Vec<f32>) {
        for k in 0..self.bands {
            let band = self.kept.get(k * self.frames..(k + 1) * self.frames);
            let band = band.unwrap_or_default();
            out.extend_from_slice(band);
            out.resize(out.len() + frames.saturating_sub(band.len()), self.fill);
        }
    }
}

/// Teaches a Whisper from the recordings and returns its file. Each step
/// is taken in parts that fit the memory the run may use, as [`Memory`]
/// says. Spectrograms are held while there is room for them beside a
/// step, and made again from their recording when a step hears it
/// otherwise.
pub(super) fn teach(recs: &dyn Sounds, o: &Options, watch: &dyn Watch) -> Result<Vec<u8>> {
    let texts: Vec<String> = (0..recs.count())
        .map(|i| recs.words(i).to_owned())
        .collect();
    let spelling = Spelling::learn(&texts, o.vocab.saturating_sub(SPECIALS.len()));
    drop(texts);
    let eos = spelling.tokens.len() as u32;
    let (start, no_times) = (eos + 1, eos + 2);
    let mut tokens = spelling.tokens.clone();
    tokens.extend(SPECIALS.iter().map(|s| (*s).to_owned()));
    let md = metadata(o, &tokens);
    let mut tape = Tape::new();
    let mut net = Net::new(&mut tape, o, tokens.len())?;
    // A Whisper of the fresh weights makes the spectrograms as the one
    // taught will hear them.
    let fresh = net.file(&tape, &md)?;
    let mut mem = Memory::new(watch, &tape, fresh.len())?;
    let ear = Whisper::from_map(Map::keep(fresh))?;
    let silence = vec![0.0; MELS * o.frames()];
    let longest = vec![start; o.text_context];
    mem.measure(&mut tape, ROWS, |tape| {
        net.loss(tape, &silence, &[longest.as_slice()], eos)
    })?;
    drop(silence);
    let mut ears = Ears {
        recs,
        ear,
        seconds: o.seconds,
        mel: Vec::new(),
    };
    let mut heard = Vec::new();
    for at in 0..recs.count() {
        let words = recs.words(at).trim();
        if words.is_empty() {
            continue;
        }
        go_on(watch)?;
        if !ears.make(at)? {
            continue;
        }
        let mut ids = spelling.encode(&format!(" {words}"));
        ids.truncate(o.text_context.saturating_sub(3));
        let mut seq = Vec::with_capacity(ids.len() + 3);
        seq.extend([start, no_times]);
        seq.extend(ids);
        seq.push(eos);
        let mel = Mel::trim(&ears.mel, o.frames());
        let room = mem.spare(ROWS, o.batch).unwrap_or(usize::MAX);
        let mel = (mel.bytes() <= room).then(|| {
            mem.hold(mel.bytes());
            mel
        });
        heard.push(Heard { at, seq, mel });
    }
    if heard.len() < MIN_RECORDINGS {
        return Err(Error::Other(format!(
            "whisper: too few recordings with their words to teach from: {}, want at least {MIN_RECORDINGS}",
            heard.len()
        )));
    }
    learn(
        &mut tape, &mut net, &mut mem, &heard, &mut ears, eos, o, watch,
    )?;
    drop(ears);
    net.file(&tape, &md)
}

/// What makes the spectrograms of recordings.
struct Ears<'a> {
    recs: &'a dyn Sounds,
    ear: Whisper,
    seconds: usize,
    /// The spectrogram made last.
    mel: Vec<f32>,
}

impl Ears<'_> {
    /// Makes the spectrogram of the first seconds of a recording; false
    /// when it has no samples.
    fn make(&mut self, at: usize) -> Result<bool> {
        let samples = self.recs.samples(at)?;
        if samples.is_empty() {
            return Ok(false);
        }
        let window = samples.get(..self.seconds * RATE).unwrap_or(&samples);
        self.ear.spectrogram_into(window, &mut self.mel)?;
        Ok(true)
    }

    /// The spectrograms of recordings, one after another, into out.
    fn hear(&mut self, some: &[&Heard], frames: usize, out: &mut Vec<f32>) -> Result<()> {
        out.clear();
        for h in some {
            match &h.mel {
                Some(mel) => mel.fill_into(frames, out),
                None => {
                    self.make(h.at)?;
                    out.extend_from_slice(&self.mel);
                }
            }
        }
        Ok(())
    }
}

/// The share of the recordings whose words the model taught writes down
/// exactly, but for case and spaces, at most most tokens of each.
pub(super) fn score(file: &[u8], recs: &dyn Sounds, most: usize, watch: &dyn Watch) -> Result<f64> {
    let mut whisper = Whisper::from_map(Map::from_bytes(file)?)?;
    let how = Speech {
        language: Some("en"),
        translate: false,
        max_tokens: most,
    };
    let mut right = 0;
    for i in 0..recs.count() {
        go_on(watch)?;
        let samples = recs.samples(i)?;
        let said = whisper.transcribe(&samples, &how)?.text();
        let said = said.split_whitespace().collect::<Vec<_>>().join(" ");
        if same_words(&said, recs.words(i)) {
            right += 1;
        }
    }
    Ok(f64::from(right) / recs.count().max(1) as f64)
}

/// Whether two texts are the same but for case.
fn same_words(a: &str, b: &str) -> bool {
    let fold = |s: &str| s.chars().flat_map(char::to_lowercase).collect::<String>();
    fold(a) == fold(b)
}

/// Teaches the network to write each recording's tokens: AdamW warms up,
/// then follows half a cosine down to a twentieth of its rate. The loss of
/// a batch is the mean over the tokens of its recordings, so a part of it
/// counts by the share of the tokens it has.
#[allow(clippy::too_many_arguments)]
fn learn(
    tape: &mut Tape<f32>,
    net: &mut Net,
    mem: &mut Memory,
    heard: &[Heard],
    ears: &mut Ears<'_>,
    pad: u32,
    o: &Options,
    watch: &dyn Watch,
) -> Result<()> {
    let mut opt = Optimizer::adamw(LEARNING_RATE)
        .weight_decay(0.01)
        .clip_grad_norm(1.0);
    let mut rng = Rand::new(Pcg::new(o.seed, 0x5bee));
    let batch = o.batch.max(1);
    let total = heard.len().div_ceil(batch) * o.epochs;
    let warm = (total / 10).clamp(1, 200);
    let (mut step, mut mels) = (0, Vec::new());
    for epoch in 0..o.epochs {
        let order = rng.perm(heard.len());
        for part in order.chunks(batch) {
            go_on(watch)?;
            opt.set_lr(rate(LEARNING_RATE, 0.05, step, warm, total));
            let part: Vec<&Heard> = part.iter().filter_map(|&k| heard.get(k)).collect();
            let tokens: Vec<f64> = part
                .iter()
                .map(|h| h.seq.len().saturating_sub(2) as f64)
                .collect();
            let v = mem.step(tape, &tokens, |tape, some| {
                let some = part.get(some).unwrap_or_default();
                ears.hear(some, o.frames(), &mut mels)?;
                let rows: Vec<&[u32]> = some.iter().map(|h| h.seq.as_slice()).collect();
                net.loss(tape, &mels, &rows, pad)
            })?;
            if v.is_nan() {
                return Err(Error::Other(
                    "whisper: teach: the loss became NaN; try a smaller learning rate".into(),
                ));
            }
            opt.step(tape)?;
            tape.zero_grad();
            tape.reset();
            step += 1;
        }
        watch.progress(epoch + 1, o.epochs);
    }
    Ok(())
}

/// A Whisper whose every weight learns.
struct Net {
    o: Options,
    conv1: Conv1dLayer,
    conv2: Conv1dLayer,
    audio_places: Var,
    word_places: Var,
    encoder: Vec<Layer>,
    heard: LayerNorm,
    decoder: Vec<Layer>,
    last: LayerNorm,
    words: Var,
}

impl Net {
    /// Fresh weights: the places of words and the words, the places of sounds
    /// as sines, the rest as PyTorch starts it.
    fn new(tape: &mut Tape<f32>, o: &Options, vocab: usize) -> Result<Self> {
        let d = o.embed;
        let mut draw = Rand::new(Pcg::new(o.seed, 0xa0d1));
        let word_places = normal(&mut draw, 0.01, o.text_context * d);
        let words = normal(&mut draw, 0.02, vocab * d);
        let mut rng = Rng::seed_from_u64(o.seed);
        let conv = |stride| Conv1d {
            stride,
            padding: 1,
            ..Conv1d::default()
        };
        let conv1 = Conv1dLayer::with_spec(tape, MELS, d, 3, conv(1), true, &mut rng)?;
        let conv2 = Conv1dLayer::with_spec(tape, d, d, 3, conv(2), true, &mut rng)?;
        let a = o.audio_context();
        let audio_places = tape.param(Tensor::from_vec(&[a, d], sinusoids(a, d))?)?;
        let word_places = tape.param(Tensor::from_vec(&[o.text_context, d], word_places)?)?;
        let words = tape.param(Tensor::from_vec(&[vocab, d], words)?)?;
        let norm = |tape: &mut Tape<f32>| LayerNorm::new(tape, d).map(|n| n.eps(EPS));
        let shape = |cross| Shape {
            d,
            heads: o.heads,
            hidden: o.hidden,
            eps: EPS,
            act: Act::Gelu,
            key_bias: false,
            cross,
        };
        let mut stack = |tape: &mut Tape<f32>, n: usize, cross: bool| -> Result<Vec<Layer>> {
            (0..n)
                .map(|_| Layer::new(tape, &shape(cross), &mut rng))
                .collect()
        };
        let encoder = stack(tape, o.encoder_layers, false)?;
        let decoder = stack(tape, o.decoder_layers, true)?;
        Ok(Net {
            o: *o,
            conv1,
            conv2,
            audio_places,
            word_places,
            encoder,
            heard: norm(tape)?,
            decoder,
            last: norm(tape)?,
            words,
        })
    }

    /// The encoder's features of spectrograms, [n, audio context, d].
    fn hear(&mut self, tape: &mut Tape<f32>, mels: &[f32]) -> Result<Var> {
        let frames = self.o.frames();
        let n = mels.len() / (MELS * frames).max(1);
        let x = tape.input_slice(&[n, MELS, frames], mels)?;
        let x = self.conv1.forward(tape, x)?;
        let x = tape.gelu(x)?;
        let x = self.conv2.forward(tape, x)?;
        let x = tape.gelu(x)?;
        let x = tape.transpose(x, 1, 2)?;
        let mut x = tape.add(x, self.audio_places)?;
        for l in &mut self.encoder {
            x = l.forward(tape, x, false, None)?;
        }
        Ok(self.heard.forward(tape, x)?)
    }

    /// The mean cross-entropy of each next token the decoder writes, from
    /// the first word on: the token after the start is always the same.
    fn loss(
        &mut self,
        tape: &mut Tape<f32>,
        mels: &[f32],
        rows: &[&[u32]],
        pad: u32,
    ) -> Result<Var> {
        let heard = self.hear(tape, mels)?;
        let (n, d) = (rows.len(), self.o.embed);
        let s = rows
            .iter()
            .map(|r| r.len().saturating_sub(1))
            .max()
            .unwrap_or(0)
            .max(1);
        let mut ids = vec![pad as usize; n * s];
        let (mut kept, mut next) = (Vec::new(), Vec::new());
        for (i, r) in rows.iter().enumerate() {
            for (j, pair) in r.windows(2).enumerate().take(s) {
                if let (Some(at), [a, b]) = (ids.get_mut(i * s + j), pair) {
                    *at = *a as usize;
                    if j >= 1 {
                        kept.push(i * s + j);
                        next.push(*b as usize);
                    }
                }
            }
        }
        let y = tape.index_select(self.words, &ids)?;
        let y = tape.reshape(y, &[n, s, d])?;
        let places = tape.narrow(self.word_places, 0, 0, s)?;
        let mut y = tape.add(y, places)?;
        for l in &mut self.decoder {
            y = l.forward(tape, y, true, Some(heard))?;
        }
        let y = self.last.forward(tape, y)?;
        let y = tape.reshape(y, &[n * s, d])?;
        let y = tape.index_select(y, &kept)?;
        let words = tape.transpose(self.words, 0, 1)?;
        let logits = tape.matmul(y, words)?;
        Ok(tape.cross_entropy(logits, &next)?)
    }

    /// The model's file, with the names Hugging Face's Whisper gives its
    /// weights.
    fn file(&self, tape: &Tape<f32>, md: &Metadata) -> Result<Vec<u8>> {
        let (d, e) = (self.o.embed, "model.encoder");
        let mut out = Named::default();
        for (name, c, from) in [("conv1", &self.conv1, MELS), ("conv2", &self.conv2, d)] {
            out.add(&format!("{e}.{name}.weight"), tape, c.weight, &[d, from, 3])?;
            if let Some(b) = c.bias {
                out.add(&format!("{e}.{name}.bias"), tape, b, &[d])?;
            }
        }
        let a = self.o.audio_context();
        out.add(
            &format!("{e}.embed_positions.weight"),
            tape,
            self.audio_places,
            &[a, d],
        )?;
        let vocab = tape.value(self.words)?.dims().first().copied().unwrap_or(0);
        out.add(
            "model.decoder.embed_tokens.weight",
            tape,
            self.words,
            &[vocab, d],
        )?;
        let places = [self.o.text_context, d];
        out.add(
            "model.decoder.embed_positions.weight",
            tape,
            self.word_places,
            &places,
        )?;
        for (side, layers) in [("encoder", &self.encoder), ("decoder", &self.decoder)] {
            for (i, l) in layers.iter().enumerate() {
                l.write(&mut out, tape, &format!("model.{side}.layers.{i}."), &NAMES)?;
            }
        }
        out.norm("model.encoder.layer_norm", tape, &self.heard)?;
        out.norm("model.decoder.layer_norm", tape, &self.last)?;
        out.write(md)
    }
}

/// Whisper's places of sounds: the sines of n positions over the first
/// half of d features, their cosines over the second.
fn sinusoids(n: usize, d: usize) -> Vec<f32> {
    let half = d / 2;
    let step = 10_000f64.ln() / half.saturating_sub(1).max(1) as f64;
    let mut v = vec![0.0; n * d];
    for (p, row) in v.chunks_mut(d.max(1)).enumerate() {
        let (sines, cosines) = row.split_at_mut(half.min(row.len()));
        for (i, (s, c)) in sines.iter_mut().zip(cosines.iter_mut()).enumerate() {
            let a = p as f64 * (-step * i as f64).exp();
            *s = a.sin() as f32;
            *c = a.cos() as f32;
        }
    }
    v
}

/// The metadata of a model taught here, as mim-import writes a converted
/// Whisper's.
fn metadata(o: &Options, tokens: &[String]) -> Metadata {
    let int = |n: usize| Value::Int(i64::try_from(n).unwrap_or(i64::MAX));
    let kinds = (0..tokens.len())
        .map(|i| {
            if i + SPECIALS.len() >= tokens.len() {
                CONTROL
            } else {
                1
            }
        })
        .collect();
    let mut md = Metadata::new();
    md.insert("general.architecture", Value::String("whisper".into()))
        .insert("general.name", Value::String("taught from scratch".into()))
        .insert("whisper.vocab_size", int(tokens.len()))
        .insert("whisper.embedding_length", int(o.embed))
        .insert("whisper.mel_bins", int(MELS))
        .insert("whisper.encoder.context_length", int(o.audio_context()))
        .insert("whisper.decoder.context_length", int(o.text_context))
        .insert("whisper.encoder.block_count", int(o.encoder_layers))
        .insert("whisper.encoder.head_count", int(o.heads))
        .insert("whisper.encoder.feed_forward_length", int(o.hidden))
        .insert("whisper.decoder.block_count", int(o.decoder_layers))
        .insert("whisper.decoder.head_count", int(o.heads))
        .insert("whisper.decoder.feed_forward_length", int(o.hidden))
        .insert("whisper.sample_rate", int(RATE))
        .insert("whisper.fft_length", int(FFT))
        .insert("whisper.hop_length", int(HOP))
        .insert("whisper.chunk_length", int(o.seconds))
        .insert("whisper.multilingual", Value::Bool(false))
        .insert("tokenizer.ggml.model", Value::String("gpt2".into()))
        .insert("tokenizer.ggml.tokens", Value::Strings(tokens.to_vec()))
        .insert("tokenizer.ggml.token_type", Value::Ints(kinds));
    md
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use crate::error::over;
    use crate::parts::parts_of;
    use crate::parts::tests::{apart, Budget};
    use crate::weights::golden::same_as_go;
    use mimir_arch::Unwatched;

    #[test]
    fn writes_the_file_go_writes() {
        let said = ["stop", "turn left", "go"];
        let tone = |c: usize| -> Vec<f32> {
            let f = (200 + 100 * c) as f64;
            (0..8000)
                .map(|k| {
                    (0.5 * (2.0 * std::f64::consts::PI * f * k as f64 / 16_000.0).sin()) as f32
                })
                .collect()
        };
        let sounds: Vec<Vec<f32>> = (0..9).map(|i| tone(i % 3)).collect();
        let recs: Vec<Recording<'_>> = sounds
            .iter()
            .enumerate()
            .map(|(i, s)| (s.as_slice(), said[i % 3]))
            .collect();
        let o = Options {
            embed: 32,
            encoder_layers: 1,
            decoder_layers: 1,
            heads: 2,
            hidden: 64,
            vocab: 280,
            text_context: 16,
            seconds: 1,
            epochs: 1,
            batch: 4,
            seed: 42,
        };
        let file = teach(&recs, &o, &Unwatched).unwrap();
        same_as_go(&file, "whisper");
        let accuracy = score(&file, &recs, 13, &Unwatched).unwrap();
        assert!((0.0..=1.0).contains(&accuracy));
    }

    #[test]
    fn teaches_the_same_in_parts() {
        let said = ["stop", "turn left", "go on to the next one"];
        let tone = |c: usize, n: usize| -> Vec<f32> {
            let f = (200 + 100 * c) as f64;
            (0..n)
                .map(|k| {
                    (0.5 * (2.0 * std::f64::consts::PI * f * k as f64 / 16_000.0).sin()) as f32
                })
                .collect()
        };
        // Of different lengths, so that each part is padded its own way.
        let sounds: Vec<Vec<f32>> = (0..9).map(|i| tone(i % 3, 4000 + 1000 * i)).collect();
        let recs: Vec<Recording<'_>> = sounds
            .iter()
            .enumerate()
            .map(|(i, s)| (s.as_slice(), said[i % 3]))
            .collect();
        let o = Options {
            embed: 32,
            encoder_layers: 1,
            decoder_layers: 1,
            heads: 2,
            hidden: 64,
            vocab: 280,
            text_context: 16,
            seconds: 1,
            epochs: 2,
            batch: 4,
            seed: 42,
        };
        let whole = teach(&recs, &o, &Unwatched).unwrap();
        let roomy = teach(&recs, &o, &Budget(1 << 40)).unwrap();
        assert!(whole == roomy, "not the same with room");
        parts_of(1);
        let parts = teach(&recs, &o, &Unwatched).unwrap();
        parts_of(usize::MAX);
        let d = apart(&whole, &parts);
        assert!(d < 2e-4, "{d} apart");
    }

    /// A run that may use so much, and how often it asked whether to go on.
    struct Counted(usize, AtomicUsize);

    impl Watch for Counted {
        fn budget(&self) -> Option<usize> {
            Some(self.0)
        }

        fn stopped(&self) -> bool {
            self.1.fetch_add(1, Ordering::Relaxed);
            false
        }
    }

    /// A run that one recording fits isn't refused on the way, though its
    /// parts need buffers of other sizes each: what the texts of different
    /// lengths leave on the tape isn't in the way of the next.
    #[test]
    fn a_run_is_refused_before_it_begins_or_not_at_all() {
        let said = [
            "go",
            "stop",
            "turn left",
            "turn right now",
            "go on to the next one",
            "wait for the others to come",
        ];
        let sounds: Vec<Vec<f32>> = (0..12)
            .map(|i| vec![0.1 * (i % 5) as f32; 4000 + 2000 * i])
            .collect();
        let recs: Vec<Recording<'_>> = sounds
            .iter()
            .enumerate()
            .map(|(i, s)| (s.as_slice(), said[i % 6]))
            .collect();
        let o = Options {
            embed: 32,
            encoder_layers: 2,
            decoder_layers: 2,
            heads: 2,
            hidden: 64,
            vocab: 280,
            text_context: 32,
            seconds: 2,
            epochs: 1,
            batch: 4,
            seed: 42,
        };
        // From one that is refused up, 2% more at a time.
        let (mut budget, mut went) = (4_500_000, 0);
        while went < 8 {
            let watch = Counted(budget, AtomicUsize::new(0));
            let got = teach(&recs, &o, &watch);
            let asked = watch.1.into_inner();
            if let Err(e) = got {
                assert!(over(&e) && asked == 0 && went == 0, "{budget} {asked} {e}");
            } else {
                went += 1;
            }
            budget += budget / 50;
        }
        assert!(budget < 7_000_000, "{budget}");
    }

    #[test]
    fn a_spectrogram_held_without_its_silence_is_the_same() {
        let mel = [1., 2., 0.5, 0.5, 0.5, 0.5, 3., 0.5, 4., 0.5, 0.5, 0.5];
        let held = Mel::trim(&mel, 6);
        assert_eq!((held.bands, held.frames, held.kept.len()), (2, 3, 6));
        let mut out = vec![9.0];
        held.fill_into(6, &mut out);
        assert_eq!(out[1..], mel);
        let silent = Mel::trim(&[0.25; 12], 6);
        assert_eq!(silent.frames, 0);
        out.clear();
        silent.fill_into(6, &mut out);
        assert_eq!(out, [0.25; 12]);
    }

    #[test]
    fn folds_case() {
        assert!(same_words("Turn Left", "turn left"));
        assert!(!same_words("turn", "turn left"));
    }

    #[test]
    fn sines_and_cosines_as_go() {
        let v = sinusoids(3, 4);
        // half 2, step ln(10000): position 2 gives sin 2, sin 2e-4, cos 2, cos 2e-4.
        let want = [2f64.sin(), 2e-4f64.sin(), 2f64.cos(), 2e-4f64.cos()];
        for (got, want) in v[8..].iter().zip(want) {
            assert!((f64::from(*got) - want).abs() < 1e-6, "{got} {want}");
        }
    }
}
