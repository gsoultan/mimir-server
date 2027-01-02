// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The neural networks: for a table's row, a handwritten digit, a photo, a
//! photo beside a row, and a second of sound. A [`Net`] is built fresh to be
//! taught, by ferrostat's trainer, and opened from its weights to answer.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use ferrostat::nn::{Dropout, LayerState, Module as Layered};
use ferrostat::random::Rng;
use ferrostat::tensor::{Pool2d, Tape, Tensor, Var};
use mimir_data::schema::{PHOTO_PIXELS, PHOTO_SIZE};

use super::chain::{
    answer, each, each_mut, named, plain, through, Chain, Layout, Step, Told, Window,
};
use crate::error::{Error, Result};
use crate::layers::{self, Layer};
use crate::media::SOUND_SAMPLES;
use crate::module::{questions, Module, Spec};
use crate::registry::{output, Architecture};
use crate::starting;
use crate::tensors::{Tensors, LAYERS};

/// The length of a side of the photos the networks read, and how many
/// numbers one is.
const SIDE: usize = PHOTO_SIZE as usize;
const PIXELS: usize = PHOTO_PIXELS as usize;

/// The share of numbers a photo or sound network forgets at random before
/// its last layer, so that it doesn't lean on any one of them.
const FORGET: f64 = 0.2;

impl Layout<'_> {
    /// The network for a row of numbers, answering with `to` of them.
    fn table(&mut self, s: &Spec, to: usize) -> Result<Vec<Step>> {
        let from = s.size();
        let old = [Layer::Dense((4 * from).clamp(16, 256)); 2];
        let design: &[Layer] = if s.layers.is_empty() { &old } else { &s.layers };
        let mut out = vec![Self::even(from, &s.mean, &s.std)];
        let mut width = from;
        for (i, l) in design.iter().enumerate() {
            match *l {
                Layer::Dense(units) => {
                    out.push(self.full(width, units)?);
                    out.push(Step::Relu);
                    width = units;
                }
                Layer::Dropout(rate) => out.push(Step::Forget(Dropout::new(rate, i as u64 + 1)?)),
            }
        }
        out.push(self.full(width, to)?);
        Ok(out)
    }

    /// Rounds of looking for patterns and halving the size, each from one
    /// number of channels to the next.
    fn rounds(&mut self, channels: &[usize]) -> Result<Vec<Step>> {
        let mut out = Vec::new();
        for pair in channels.windows(2) {
            if let [from, to] = *pair {
                out.push(self.look(from, to, Window::of(3), true)?);
                out.push(Step::Relu);
                out.push(Step::Largest(Pool2d::new(2)));
            }
        }
        Ok(out)
    }

    /// The picture network the small photo kinds share: three rounds of
    /// looking for patterns and halving the size.
    fn photo(&mut self) -> Result<Vec<Step>> {
        let side = SIDE / 8;
        let mut out = vec![Step::Photo(SIDE)];
        out.extend(self.rounds(&[3, 16, 32, 64])?);
        out.push(Step::Flatten);
        out.push(self.full(64 * side * side, 128)?);
        out.push(Step::Relu);
        Ok(out)
    }

    /// The network for a photo beside a row of numbers.
    fn photo_beside_row(&mut self, s: &Spec) -> Result<Net> {
        let f = s
            .size()
            .checked_sub(PIXELS)
            .ok_or_else(|| Error::Input("a photo model without a photo".into()))?;
        let side = self.photo()?;
        let mut table = Vec::new();
        let mut width = 128;
        if f > 0 {
            let hidden = (4 * f).clamp(16, 128);
            table = vec![
                Layout::even(f, &s.mean, &s.std),
                self.full(f, hidden)?,
                Step::Relu,
            ];
            width += hidden;
        }
        let labels = s.labels.len();
        let head = vec![self.full(width, 64)?, Step::Relu, self.full(64, labels)?];
        Ok(Net {
            photo: Some((named("Photo.", side), named("Table.", table))),
            head: named("Head.", head),
            width: PIXELS + f,
            answers: labels,
            training: true,
        })
    }

    /// The last layer of a photo or sound network, called name: the average
    /// of each of `from` channels, weighed into an answer of `to` numbers.
    fn head(&mut self, name: &str, from: usize, to: usize, forget: bool) -> Result<Chain> {
        let mut out = vec![plain(Step::Average)];
        if forget {
            let seed = self.rng.next_u64();
            out.push(plain(Step::Forget(Dropout::new(FORGET, seed)?)));
        }
        out.push((name.to_owned(), self.full(from, to)?));
        Ok(out)
    }

    /// An 18-layer residual network called name, up to its last pictures,
    /// and how many channels those have. `small` keeps small photos their
    /// size at first; `width` scales the channels.
    pub(super) fn resnet(&mut self, name: &str, width: f64, small: bool) -> Result<(Chain, usize)> {
        let wide = |i: usize| (((64 << i) as f64 * width) as usize).max(8);
        let mut from = wide(0);
        let mut out = self.stem(name, from, small)?;
        for i in 0..4 {
            out.extend(self.stage(name, i, (from, wide(i)))?);
            from = wide(i);
        }
        Ok((out, from))
    }

    /// What a residual network called name does first: a look at `to`
    /// channels, at a quarter of the photo's size unless it is small.
    pub(super) fn stem(&mut self, name: &str, to: usize, small: bool) -> Result<Chain> {
        let stem = match small {
            true => Window::of(3),
            false => Window::of(7).every(2),
        };
        let first = format!("{name}.Stem.Layers.0");
        let mut out = self.filter(&first, (3, to), stem, Some(Step::Relu))?;
        if !small {
            out.push(plain(Step::Largest(Pool2d {
                kernel: (3, 3),
                stride: (2, 2),
                padding: (1, 1),
            })));
        }
        Ok(out)
    }

    /// The i-th of its four stages, each after the first at half the size of
    /// the one before.
    pub(super) fn stage(
        &mut self,
        name: &str,
        i: usize,
        (mut from, to): (usize, usize),
    ) -> Result<Chain> {
        let mut out = Chain::new();
        for j in 0..2 {
            let step = if i > 0 && j == 0 { 2 } else { 1 };
            let block = format!("{name}.Stages.{i}.Layers.{j}");
            out.extend(self.residual(&block, (from, to), step)?);
            from = to;
        }
        Ok(out)
    }

    /// A block of a residual network: what two filters find, added to what
    /// it was given.
    fn residual(&mut self, name: &str, (from, to): (usize, usize), step: usize) -> Result<Chain> {
        let part = |p: &str| format!("{name}.{p}");
        let over = Window::of(3);
        let mut inner = self.filter(&part("A"), (from, to), over.every(step), Some(Step::Relu))?;
        inner.extend(self.filter(&part("B"), (to, to), over, None)?);
        let mut short = Chain::new();
        if step != 1 || from != to {
            let w = Window::of(1).every(step);
            short = self.filter(&part("Down"), (from, to), w, None)?;
        }
        Ok(vec![
            plain(Step::Sum(vec![inner, short])),
            plain(Step::Relu),
        ])
    }

    /// A MobileNetV2 called name for small photos, up to its last pictures,
    /// and how many channels those have.
    fn mobilenet(&mut self, name: &str, width: f64) -> Result<(Chain, usize)> {
        /// How many times wider each block works than what it is given, the
        /// channels it hands on, how many such blocks, and how far apart
        /// the first of them looks.
        const ROWS: [(usize, usize, usize, usize); 7] = [
            (1, 16, 1, 1),
            (6, 24, 2, 2),
            (6, 32, 3, 2),
            (6, 64, 4, 2),
            (6, 96, 3, 1),
            (6, 160, 3, 2),
            (6, 320, 1, 1),
        ];
        let layer = |i: usize| format!("{name}.Body.Layers.{i}");
        let mut from = eighths(32.0 * width);
        let mut out = self.filter(&layer(0), (3, from), Window::of(3), Some(Step::Relu6))?;
        let mut at = 1;
        // Small photos keep their size a while longer: through the row of 24
        // channels, and any that comes out as narrow.
        let kept = eighths(24.0 * width);
        for (times, to, blocks, first) in ROWS {
            let to = eighths(to as f64 * width);
            let first = if to == kept { 1 } else { first };
            for j in 0..blocks {
                let step = if j == 0 { first } else { 1 };
                out.extend(self.inverted(&layer(at), (from, to), times, step)?);
                from = to;
                at += 1;
            }
        }
        let last = eighths(1280.0 * width.max(1.0));
        out.extend(self.filter(&layer(at), (from, last), Window::of(1), Some(Step::Relu6))?);
        Ok((out, last))
    }

    /// A block of a MobileNet: it widens what it is given, looks at each
    /// channel on its own, and narrows what it finds.
    fn inverted(
        &mut self,
        name: &str,
        (from, to): (usize, usize),
        times: usize,
        step: usize,
    ) -> Result<Chain> {
        let part = |p: &str| format!("{name}.{p}");
        let (one, mid) = (Window::of(1), from * times);
        let mut inner = Chain::new();
        if times != 1 {
            inner = self.filter(&part("Expand"), (from, mid), one, Some(Step::Relu6))?;
        }
        let alone = Window::of(3).every(step).in_groups(mid);
        inner.extend(self.filter(&part("Depth"), (mid, mid), alone, Some(Step::Relu6))?);
        inner.extend(self.filter(&part("Project"), (mid, to), one, None)?);
        if step == 1 && from == to {
            inner = vec![plain(Step::Sum(vec![inner, Chain::new()]))];
        }
        Ok(inner)
    }

    /// The network that tells sounds apart: four rounds of looking twice
    /// for patterns, over the pitches of a sound and time.
    fn sound(&mut self, width: f64, to: usize) -> Result<Chain> {
        let mut out = vec![("Mel.Filters".to_owned(), Self::ear()?)];
        let mut from = 1;
        for i in 0..4 {
            let wide = (((64 << i) as f64 * width) as usize).max(4);
            for part in ["A", "B"] {
                let look = self.look(from, wide, Window::of(3), false)?;
                out.push((format!("Blocks.{i}.{part}"), look));
                out.push((format!("Blocks.{i}.N{part}"), self.norm(wide)?));
                out.push(plain(Step::Relu));
                from = wide;
            }
            out.push(plain(Step::Halve));
        }
        out.extend(self.head("Head", from, to, true)?);
        Ok(out)
    }
}

/// A number of channels near c, in eighths and never a tenth below it.
fn eighths(c: f64) -> usize {
    let near = ((c + 4.0) as usize / 8 * 8).max(8);
    if (near as f64) < 0.9 * c {
        near + 8
    } else {
        near
    }
}

/// Whether the last layer of kind a's networks can be replaced, so that a new
/// one learns other answers from what an earlier model learned to see or hear.
pub fn headed(a: &Architecture) -> bool {
    matches!(
        a.name.as_str(),
        "photo-pretrained" | "photo-resnet" | "photo-mobilenet" | "sound"
    )
}

/// A model to start another from, and what it answers and reads.
#[derive(Clone, Copy)]
pub struct Base<'a> {
    pub weights: &'a Tensors,
    pub labels: &'a [String],
    pub features: &'a [String],
}

/// A network on a tape.
pub struct Net {
    /// The parts that read the first and the rest of a question's numbers,
    /// for a photo beside a row; both feed the head.
    photo: Option<(Chain, Chain)>,
    head: Chain,
    width: usize,
    answers: usize,
    training: bool,
}

impl Net {
    /// A network of one chain, whose questions have width numbers and
    /// whose answers have as many as given.
    pub(super) fn of(chain: Chain, width: usize, answers: usize) -> Net {
        Net {
            photo: None,
            head: chain,
            width,
            answers,
            training: true,
        }
    }

    /// Lays out a fresh network of kind a for spec s on an empty tape.
    pub fn fresh(tape: &mut Tape<f32>, a: &Architecture, s: &Spec, rng: &mut Rng) -> Result<Net> {
        let mut on = Layout { tape, rng };
        let labels = s.labels.len();
        let answers = if a.answers == output::NUMBER {
            1
        } else {
            labels
        };
        if answers == 0 || s.size() == 0 {
            return Err(Error::Input("a model of no numbers or no answers".into()));
        }
        Ok(match a.name.as_str() {
            "mnist-mlp" => {
                let steps = vec![
                    Step::Flatten,
                    on.full(28 * 28, 256)?,
                    Step::Relu,
                    on.full(256, 10)?,
                ];
                Net::of(named("", steps), 28 * 28, answers)
            }
            "mnist-cnn" => {
                let mut steps = on.rounds(&[1, 16, 32])?;
                steps.push(Step::Flatten);
                steps.push(on.full(32 * 7 * 7, 10)?);
                // Go's list has no step for laying the numbers out, so its
                // name is no one's.
                let mut head = vec![plain(Step::Digit)];
                head.extend(named("", steps));
                Net::of(head, 28 * 28, answers)
            }
            "photo-cnn" => {
                let mut steps = on.photo()?;
                steps.push(on.full(128, labels)?);
                Net::of(named("", steps), PIXELS, answers)
            }
            "photo-table" => on.photo_beside_row(s)?,
            "photo-pretrained" => {
                let (body, wide) = on.resnet("Net", 1.0, false)?;
                let head = on.head("Net.Head.Linear", wide, labels, false)?;
                let side = a.photo_size();
                let mut all = vec![plain(Step::Picture(side))];
                all.extend(body);
                all.extend(head);
                Net::of(all, 3 * side * side, answers)
            }
            "photo-resnet" => {
                let (body, wide) = on.resnet("Net", 1.0, true)?;
                let head = on.head("Net.Head.Linear", wide, labels, false)?;
                Net::of(photo_of(SIDE, [body, head]), PIXELS, answers)
            }
            "photo-mobilenet" => {
                let (body, wide) = on.mobilenet("Net", 0.5)?;
                let head = on.head("Net.Head.Linear", wide, labels, true)?;
                Net::of(photo_of(SIDE, [body, head]), PIXELS, answers)
            }
            "sound" => Net::of(on.sound(0.25, labels)?, SOUND_SAMPLES, answers),
            _ if a.designable || a.rival => {
                let mut steps = on.table(s, answers)?;
                if a.answers == output::NUMBER {
                    steps.push(Step::Unscale {
                        mean: s.target_mean,
                        std: if s.target_std == 0.0 {
                            1.0
                        } else {
                            s.target_std
                        },
                    });
                }
                if a.name == "number-either" {
                    steps.push(Step::Floor);
                }
                Net::of(named("", steps), s.size(), answers)
            }
            name => return Err(Error::Other(format!("{name} isn't a network"))),
        })
    }

    /// Lays out a network of kind a for spec s, whose questions are made of
    /// features, on an empty tape. It goes on from base when the two read
    /// the same: whole when they also answer the same, and else, for a
    /// kind whose last layer can be replaced, with a new one of those.
    /// Says whether it goes on from base; one that doesn't is fresh.
    pub fn starting(
        tape: &mut Tape<f32>,
        a: &Architecture,
        s: &Spec,
        features: &[String],
        base: Option<Base<'_>>,
        rng: &mut Rng,
    ) -> Result<(Net, bool)> {
        let mut net = Net::fresh(tape, a, s, rng)?;
        let Some(base) = base.filter(|b| b.features == features) else {
            return Ok((net, false));
        };
        let fits = if base.labels == s.labels {
            net.load(tape, base.weights)
        } else if headed(a) && (!base.labels.is_empty() || starting::of(&a.name).is_some()) {
            net.load_body(tape, base.weights)
        } else {
            return Ok((net, false));
        };
        if fits.is_ok() {
            return Ok((net, true));
        }
        // What was taken before the misfit showed must not stay.
        *tape = Tape::new();
        Ok((Net::fresh(tape, a, s, rng)?, false))
    }

    /// How many numbers a question has, and an answer.
    pub fn width(&self) -> usize {
        self.width
    }

    pub fn answers(&self) -> usize {
        self.answers
    }

    /// Answers the questions laid end to end in rows with what it knows, on an
    /// otherwise empty tape. Nothing is learned from them, so of all it works
    /// out on the way it holds no more than the next step reads.
    pub fn answer(&mut self, tape: &mut Tape<f32>, rows: &[f32]) -> Result<Var> {
        let (n, width) = (questions(self.width, rows)?, self.width);
        tape.reset();
        let x = match &mut self.photo {
            None => tape.input_slice(&[n, width], rows)?,
            Some((photo, table)) => {
                let of = |i, from| rows.get(i + from).copied().unwrap_or_default();
                let dots = |i| of(i / PIXELS * width + i % PIXELS, 0);
                let px = tape.input_fn(&[n, PIXELS], dots)?;
                let seen = answer(photo, tape, px)?;
                if table.is_empty() {
                    seen
                } else {
                    let rest = width - PIXELS;
                    let numbers = |i| of(i / rest * width + i % rest, PIXELS);
                    let x = tape.input_fn(&[n, rest], numbers)?;
                    let read = through(table, tape, x, false)?;
                    let both = tape.cat(&[seen, read], 1)?;
                    tape.keep(both)?
                }
            }
        };
        Ok(answer(&mut self.head, tape, x)?)
    }

    fn chains(&self) -> impl Iterator<Item = &Chain> {
        let sides = self.photo.iter().flat_map(|(a, b)| [a, b]);
        sides.chain(std::iter::once(&self.head))
    }

    fn chains_mut(&mut self) -> impl Iterator<Item = &mut Chain> {
        let sides = self.photo.iter_mut().flat_map(|(a, b)| [a, b]);
        sides.chain(std::iter::once(&mut self.head))
    }

    /// Changes every step; f says when one fails.
    pub(super) fn every(&mut self, f: &mut dyn FnMut(&str, &mut Step) -> Result<()>) -> Result<()> {
        self.chains_mut().try_for_each(|chain| each_mut(chain, f))
    }

    /// Takes the weights t holds.
    pub fn load(&mut self, tape: &mut Tape<f32>, t: &Tensors) -> Result<()> {
        self.every(&mut |name, step| step.load(name, tape, t))
    }

    /// Takes the weights t holds but the last layer's, which stays as it
    /// is.
    fn load_body(&mut self, tape: &mut Tape<f32>, t: &Tensors) -> Result<()> {
        let last = self.head.pop();
        let done = self.load(tape, t);
        self.head.extend(last);
        done
    }

    /// The weights, by the names and in the shapes Go keeps them.
    pub fn save(&self, tape: &Tape<f32>) -> Result<Tensors> {
        let mut t = Tensors::new();
        let mut done = Ok(());
        for chain in self.chains() {
            each(chain, &mut |name, step| {
                if done.is_ok() {
                    done = step.save(name, tape, &mut t);
                }
            });
        }
        done.map(|()| t)
    }
}

/// A photo of so long a side laid out, and the parts that read it.
pub(super) fn photo_of(side: usize, parts: [Chain; 2]) -> Chain {
    let mut out = vec![plain(Step::Photo(side))];
    out.extend(parts.into_iter().flatten());
    out
}

/// A network as ferrostat teaches one: x is [questions, numbers].
impl Layered<f32> for Net {
    fn forward(&mut self, tape: &mut Tape<f32>, x: Var) -> Told<Var> {
        let on = self.training;
        let mut x = x;
        if let Some((photo, table)) = &mut self.photo {
            let px = tape.narrow(x, 1, 0, PIXELS)?;
            let seen = through(photo, tape, px, on)?;
            x = if table.is_empty() {
                seen
            } else {
                let rest = tape.narrow(x, 1, PIXELS, self.width - PIXELS)?;
                let read = through(table, tape, rest, on)?;
                tape.cat(&[seen, read], 1)?
            };
        }
        through(&mut self.head, tape, x, on)
    }

    fn params(&self) -> Vec<Var> {
        let mut out = Vec::new();
        for chain in self.chains() {
            each(chain, &mut |_, step| out.extend(step.params()));
        }
        out
    }

    fn set_training(&mut self, on: bool) {
        self.training = on;
        // This can't fail.
        let _ = self.every(&mut |_, step| {
            step.set_training(on);
            Ok(())
        });
    }

    fn states(&mut self, f: &mut dyn FnMut(LayerState<'_>)) {
        // Nor can this.
        let _ = self.every(&mut |_, step| {
            step.states(f);
            Ok(())
        });
    }
}

/// A network ready to answer, on a tape of its own.
type Ready = (Tape<f32>, Net);

/// Lays a network out on an empty tape.
type Lay = dyn Fn(&mut Tape<f32>, &mut Rng) -> Result<Net> + Send + Sync;

/// The most numbers a network reads at a time: 32 photos' worth. More
/// questions are answered in turns, so a long list takes no more memory.
const AT_A_TIME: usize = 32 * PIXELS;

/// The most memory the copies of one network's weights take together, in
/// bytes. Beside its own a copy takes so much for several questions at a time,
/// one alone always being answered, and keeps so much for the next.
const COPIES: usize = 256 << 20;
const ROOM: usize = 32 << 20;
const SPARE: usize = 16 << 20;

/// How long a question waits for a copy to come free.
const PATIENCE: Duration = Duration::from_secs(300);

/// An opened network. A tape is used by one question at a time, so there
/// are a few copies, laid out when first needed and kept for the next
/// question. One that comes while all of them are answering waits.
pub(super) struct Network {
    lay: Box<Lay>,
    weights: Tensors,
    width: usize,
    answers: usize,
    copies: Mutex<Copies>,
    back: Condvar,
    most: usize,
    /// How many questions it answers at a time.
    some: AtomicUsize,
}

/// The copies waiting, and how many are answering.
#[derive(Default)]
struct Copies {
    idle: Vec<Ready>,
    out: usize,
}

impl Network {
    /// Opens the network that lay lays out with the weights t holds.
    pub fn open(lay: Box<Lay>, t: &Tensors) -> Result<Network> {
        // No core opens one, so this says how many CPUs there are.
        #[allow(clippy::disallowed_methods)]
        let cores = std::thread::available_parallelism().map_or(1, usize::from);
        let mut n = Network {
            lay,
            weights: t.clone(),
            width: 0,
            answers: 0,
            copies: Mutex::default(),
            back: Condvar::new(),
            most: (COPIES / t.bytes().max(1)).clamp(1, cores),
            some: AtomicUsize::new(1),
        };
        let first = n.ready()?;
        (n.width, n.answers) = (first.1.width, first.1.answers);
        n.some = (AT_A_TIME / n.width.max(1)).max(1).into();
        n.copies().idle.push(first);
        Ok(n)
    }

    fn ready(&self) -> Result<Ready> {
        let mut tape = Tape::new();
        let mut net = (self.lay)(&mut tape, &mut Rng::seed_from_u64(1))?;
        net.load(&mut tape, &self.weights)?;
        net.set_training(false);
        // Nothing is learned here, so no gradients are kept.
        for p in net.params() {
            tape.set_trainable(p, false)?;
        }
        Ok((tape, net))
    }

    fn copies(&self) -> MutexGuard<'_, Copies> {
        self.copies.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A copy to answer with, which goes back when dropped.
    fn lend(&self) -> Result<Lent<'_>> {
        let busy = |c: &mut Copies| c.idle.is_empty() && c.out >= self.most;
        let mut copies = self.copies();
        // Looked at first, since waiting reads the clock, and in a browser,
        // where nothing is ever busy, there is none to read.
        if busy(&mut copies) {
            let waited;
            (copies, waited) = self
                .back
                .wait_timeout_while(copies, PATIENCE, busy)
                .unwrap_or_else(PoisonError::into_inner);
            if waited.timed_out() {
                return Err(Error::Other("the model is busy; try again".into()));
            }
        }
        copies.out += 1;
        let copy = copies.idle.pop();
        drop(copies);
        let mut lent = Lent { of: self, copy };
        if lent.copy.is_none() {
            lent.copy = Some(self.ready()?);
        }
        Ok(lent)
    }

    /// Answers the questions laid end to end in rows, a few at a time: take
    /// gets each few's answers as the network gives them, in order.
    pub fn each(
        &self,
        rows: &[f32],
        take: &mut dyn FnMut(&Tensor<f32>) -> Result<()>,
    ) -> Result<()> {
        if questions(self.width, rows)? == 0 {
            return Ok(());
        }
        let mut lent = self.lend()?;
        let Some((tape, net)) = &mut lent.copy else {
            return Ok(());
        };
        let mut rest = rows;
        while !rest.is_empty() {
            let most = self.some.load(Ordering::Relaxed).max(1);
            let some = most.min(rest.len() / self.width);
            let (part, after) = rest.split_at(some * self.width);
            let room = (some > 1).then(|| self.weights.bytes() + ROOM);
            tape.set_memory_budget(room);
            match net.answer(tape, part) {
                // So many at a time take too much, now and from here on.
                Err(Error::Memory) if some > 1 => {
                    self.some.fetch_min(some.div_ceil(2), Ordering::Relaxed);
                    tape.reset();
                    tape.trim();
                }
                y => {
                    take(tape.value(y?)?)?;
                    rest = after;
                }
            }
        }
        Ok(())
    }
}

/// A copy of a network lent to one question.
struct Lent<'a> {
    of: &'a Network,
    copy: Option<Ready>,
}

impl Drop for Lent<'_> {
    fn drop(&mut self) {
        // One a panic went through may be half done, so it isn't kept.
        let copy = self.copy.take().filter(|_| !std::thread::panicking());
        let copy = copy.map(|(mut tape, net)| {
            tape.reset();
            if tape.memory() > self.of.weights.bytes() + SPARE {
                tape.trim();
            }
            (tape, net)
        });
        let mut copies = self.of.copies();
        copies.out = copies.out.saturating_sub(1);
        copies.idle.extend(copy);
        drop(copies);
        self.of.back.notify_one();
    }
}

impl Module for Network {
    fn width(&self) -> usize {
        self.width
    }

    fn answers(&self) -> usize {
        self.answers
    }

    fn run(&self, rows: &[f32], out: &mut [f32]) -> Result<()> {
        let wrong = || Error::Input("answers of another size".into());
        if out.len() != questions(self.width, rows)? * self.answers {
            return Err(wrong());
        }
        let mut rest = out;
        self.each(rows, &mut |y| {
            let y = y.data();
            let (to, after) = std::mem::take(&mut rest)
                .split_at_mut_checked(y.len())
                .ok_or_else(wrong)?;
            to.copy_from_slice(y);
            rest = after;
            Ok(())
        })
    }
}

/// Opens the network of kind a that t holds.
pub fn build(a: &Architecture, spec: &Spec, t: &Tensors) -> Result<Arc<dyn Module>> {
    let (a, spec) = (a.clone(), spec.clone());
    let lay = move |tape: &mut Tape<f32>, rng: &mut Rng| Net::fresh(tape, &a, &spec, rng);
    Ok(Arc::new(Network::open(Box::new(lay), t)?))
}

/// The design a fresh network of spec s gets when nobody made one, and
/// how its file notes it.
pub fn note_design(t: &mut Tensors, ls: &[Layer]) {
    if !ls.is_empty() {
        t.notes.insert(LAYERS.to_owned(), layers::format(ls));
    }
}
