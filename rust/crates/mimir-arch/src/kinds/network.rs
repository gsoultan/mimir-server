// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The neural networks: for a table's row, a handwritten digit, a photo,
//! and a photo beside a row (Go's internal/arch/arch.go). A [`Net`] is
//! built fresh to be taught, by ferrostat's trainer, and opened from its
//! weights to answer.

use std::sync::{Arc, Mutex, PoisonError};

use ferrostat::nn::{Dropout, LayerState, Module as Layered};
use ferrostat::random::Rng;
use ferrostat::tensor::{Conv2d, Pool2d, Tape, Tensor, Var};
use ferrostat::StatError;
use mimir_data::schema::{PHOTO_PIXELS, PHOTO_SIZE};

use crate::error::{Error, Result};
use crate::layers::{self, Layer};
use crate::module::{questions, Module, Spec};
use crate::registry::{output, Architecture};
use crate::tensors::{Tensors, LAYERS};

/// The length of a side of the photos the networks read, and how many
/// numbers one is.
const SIDE: usize = PHOTO_SIZE as usize;
const PIXELS: usize = PHOTO_PIXELS as usize;

/// One step of a network. Weights are parameters on a tape.
enum Step {
    /// Evens numbers out: less a mean, over a spread.
    Even {
        mean: Vec<f32>,
        std: Vec<f32>,
    },
    /// Every number out weighs every number in; the weight is [in, out],
    /// turned from the file's [out, in].
    Full {
        weight: Var,
        bias: Var,
    },
    /// Looks for patterns 3 by 3, keeping the size.
    Look {
        weight: Var,
        bias: Var,
    },
    Relu,
    /// Halves both sides, keeping the largest of each four.
    Halve,
    Flatten,
    /// A photo's numbers as channels of rows, from 0..1 to -2..2.
    Photo,
    /// A digit's numbers as one channel of rows.
    Digit,
    Forget(Dropout),
    /// Back into the answer's own units.
    Unscale {
        mean: f32,
        std: f32,
    },
    /// Nothing below 0, once it is done learning.
    Floor,
}

/// Steps in order, with the name each one's weights have in the file.
type Chain = Vec<(String, Step)>;

/// Lays the steps of a network out on a tape, with fresh weights.
struct Layout<'a> {
    tape: &'a mut Tape<f32>,
    rng: &'a mut Rng,
}

impl Layout<'_> {
    /// A parameter of fresh values between plus and minus one over the
    /// root of how many numbers feed each output.
    fn fresh(&mut self, dims: &[usize], fan_in: usize) -> Result<Var> {
        let bound = 1.0 / (fan_in.max(1) as f64).sqrt();
        let mut t = Tensor::zeros(dims)?;
        for v in t.data_mut() {
            *v = (bound * (2.0 * self.rng.next_f64() - 1.0)) as f32;
        }
        Ok(self.tape.param(t)?)
    }

    fn full(&mut self, from: usize, to: usize) -> Result<Step> {
        Ok(Step::Full {
            weight: self.fresh(&[from, to], from)?,
            bias: self.fresh(&[to], from)?,
        })
    }

    fn look(&mut self, from: usize, to: usize) -> Result<Step> {
        let fan_in = from * 9;
        Ok(Step::Look {
            weight: self.fresh(&[to, from, 3, 3], fan_in)?,
            bias: self.fresh(&[to, 1, 1], fan_in)?,
        })
    }

    /// Evens in numbers out by the averages and spreads given; leaves them
    /// as they are when those are missing.
    fn even(from: usize, mean: &[f32], std: &[f32]) -> Step {
        if mean.len() == from && std.len() == from {
            Step::Even {
                mean: mean.to_vec(),
                std: std.to_vec(),
            }
        } else {
            Step::Even {
                mean: vec![0.0; from],
                std: vec![1.0; from],
            }
        }
    }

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

    /// The picture network the photo kinds share: three rounds of looking
    /// for patterns and halving the size.
    fn photo(&mut self) -> Result<Vec<Step>> {
        let side = SIDE / 8;
        Ok(vec![
            Step::Photo,
            self.look(3, 16)?,
            Step::Relu,
            Step::Halve,
            self.look(16, 32)?,
            Step::Relu,
            Step::Halve,
            self.look(32, 64)?,
            Step::Relu,
            Step::Halve,
            Step::Flatten,
            self.full(64 * side * side, 128)?,
            Step::Relu,
        ])
    }
}

/// Names steps as Go's nn.Sequential does its layers.
fn named(under: &str, steps: Vec<Step>) -> Chain {
    steps
        .into_iter()
        .enumerate()
        .map(|(i, s)| (format!("{under}Layers.{i}"), s))
        .collect()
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
        let mut photo = None;
        let (head, width) = match a.name.as_str() {
            "mnist-mlp" => (
                vec![
                    Step::Flatten,
                    on.full(28 * 28, 256)?,
                    Step::Relu,
                    on.full(256, 10)?,
                ],
                28 * 28,
            ),
            // Go's list has no step for laying the numbers out, so its
            // name is no one's.
            "mnist-cnn" => (
                vec![
                    on.look(1, 16)?,
                    Step::Relu,
                    Step::Halve,
                    on.look(16, 32)?,
                    Step::Relu,
                    Step::Halve,
                    Step::Flatten,
                    on.full(32 * 7 * 7, 10)?,
                ],
                28 * 28,
            ),
            "photo-cnn" => {
                let mut steps = on.photo()?;
                steps.push(on.full(128, labels)?);
                (steps, PIXELS)
            }
            "photo-table" => {
                let f = s
                    .size()
                    .checked_sub(PIXELS)
                    .ok_or_else(|| Error::Input("a photo model without a photo".into()))?;
                let side = on.photo()?;
                let mut table = Vec::new();
                let mut width = 128;
                if f > 0 {
                    let hidden = (4 * f).clamp(16, 128);
                    table = vec![
                        Layout::even(f, &s.mean, &s.std),
                        on.full(f, hidden)?,
                        Step::Relu,
                    ];
                    width += hidden;
                }
                photo = Some((named("Photo.", side), named("Table.", table)));
                (
                    vec![on.full(width, 64)?, Step::Relu, on.full(64, labels)?],
                    PIXELS + f,
                )
            }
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
                (steps, s.size())
            }
            name => return Err(Error::Other(format!("{name} isn't a network"))),
        };
        let mut head = named(if photo.is_some() { "Head." } else { "" }, head);
        if a.name == "mnist-cnn" {
            head.insert(0, (String::new(), Step::Digit));
        }
        Ok(Net {
            photo,
            head,
            width,
            answers,
            training: true,
        })
    }

    /// How many numbers a question has, and an answer.
    pub fn width(&self) -> usize {
        self.width
    }

    pub fn answers(&self) -> usize {
        self.answers
    }

    /// Every step, with the name of its weights.
    fn steps(&self) -> impl Iterator<Item = &(String, Step)> {
        let (a, b): (&[_], &[_]) = match &self.photo {
            Some((a, b)) => (a, b),
            None => (&[], &[]),
        };
        a.iter().chain(b).chain(&self.head)
    }

    fn steps_mut(&mut self) -> impl Iterator<Item = &mut (String, Step)> {
        let (a, b): (&mut [_], &mut [_]) = match &mut self.photo {
            Some((a, b)) => (a, b),
            None => (&mut [], &mut []),
        };
        a.iter_mut().chain(b).chain(&mut self.head)
    }

    /// Takes the weights t holds.
    pub fn load(&mut self, tape: &mut Tape<f32>, t: &Tensors) -> Result<()> {
        for (name, step) in self.steps_mut() {
            let of = |what: &str| format!("{name}.{what}");
            match step {
                Step::Even { mean, std } => {
                    *mean = t.floats_of(&of("Mean"), mean.len())?;
                    *std = t.floats_of(&of("Std"), std.len())?;
                }
                Step::Unscale { mean, std } => {
                    let one = |what: &str| -> Result<f32> {
                        let v = t.floats_of(&of(what), 1)?;
                        Ok(v.first().copied().unwrap_or_default())
                    };
                    (*mean, *std) = (one("Mean")?, one("Std")?);
                }
                Step::Full { weight, bias } => {
                    let dims = tape.value(*weight)?.dims().to_vec();
                    let (from, to) = match dims.as_slice() {
                        [from, to] => (*from, *to),
                        _ => continue,
                    };
                    let w = t.floats_of(&of("Weight"), from * to)?;
                    put(tape, *weight, &turned(&w, to, from))?;
                    put(tape, *bias, &t.floats_of(&of("Bias"), to)?)?;
                }
                Step::Look { weight, bias } => {
                    for (v, what) in [(*weight, "Weight"), (*bias, "Bias")] {
                        let len = tape.value(v)?.data().len();
                        put(tape, v, &t.floats_of(&of(what), len)?)?;
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// The weights, by the names and in the shapes Go keeps them.
    pub fn save(&self, tape: &Tape<f32>) -> Result<Tensors> {
        let mut t = Tensors::new();
        for (name, step) in self.steps() {
            let of = |what: &str| format!("{name}.{what}");
            match step {
                Step::Even { mean, std } => {
                    t.put_floats(&of("Mean"), &[1, mean.len()], mean);
                    t.put_floats(&of("Std"), &[1, std.len()], std);
                }
                Step::Unscale { mean, std } => {
                    t.put_floats(&of("Mean"), &[1, 1], &[*mean]);
                    t.put_floats(&of("Std"), &[1, 1], &[*std]);
                }
                Step::Full { weight, bias } => {
                    let w = tape.value(*weight)?;
                    if let [from, to] = *w.dims() {
                        t.put_floats(&of("Weight"), &[to, from], &turned(w.data(), from, to));
                    }
                    let b = tape.value(*bias)?;
                    t.put_floats(&of("Bias"), &[b.data().len()], b.data());
                }
                Step::Look { weight, bias } => {
                    let w = tape.value(*weight)?;
                    t.put_floats(&of("Weight"), w.dims(), w.data());
                    let b = tape.value(*bias)?;
                    t.put_floats(&of("Bias"), &[b.data().len()], b.data());
                }
                _ => {}
            }
        }
        Ok(t)
    }
}

/// Rows by cols numbers with the two swapped.
fn turned(v: &[f32], rows: usize, cols: usize) -> Vec<f32> {
    let mut out = Vec::with_capacity(v.len());
    for c in 0..cols {
        out.extend(v.iter().skip(c).step_by(cols.max(1)).take(rows));
    }
    out
}

fn put(tape: &mut Tape<f32>, p: Var, v: &[f32]) -> Result<()> {
    let (to, _) = tape.param_mut(p)?;
    if to.len() != v.len() {
        return Err(Error::Weights("weights of another size".into()));
    }
    to.copy_from_slice(v);
    Ok(())
}

type Told<T> = std::result::Result<T, StatError>;

/// Runs x through the steps.
fn through(chain: &mut Chain, tape: &mut Tape<f32>, mut x: Var, training: bool) -> Told<Var> {
    for (_, step) in chain {
        x = match step {
            Step::Even { mean, std } => {
                let m = tape.input_slice(&[1, mean.len()], mean)?;
                let s = tape.input_slice(&[1, std.len()], std)?;
                let x = tape.sub(x, m)?;
                tape.div(x, s)?
            }
            Step::Full { weight, bias } => {
                let y = tape.matmul(x, *weight)?;
                tape.add(y, *bias)?
            }
            Step::Look { weight, bias } => {
                let y = tape.conv2d(x, *weight, Conv2d::new(1, 1))?;
                tape.add(y, *bias)?
            }
            Step::Relu => tape.relu(x)?,
            Step::Halve => tape.max_pool2d(x, Pool2d::new(2))?,
            Step::Flatten => {
                let dims = tape.value(x)?.dims();
                let n = dims.first().copied().unwrap_or(1).max(1);
                let rest = dims.iter().product::<usize>() / n;
                tape.reshape(x, &[n, rest])?
            }
            Step::Photo => {
                let n = tape.value(x)?.data().len() / PIXELS;
                let x = tape.shift(x, -0.5)?;
                let x = tape.scale(x, 4.0)?;
                tape.reshape(x, &[n, 3, SIDE, SIDE])?
            }
            Step::Digit => {
                let n = tape.value(x)?.data().len() / (28 * 28);
                tape.reshape(x, &[n, 1, 28, 28])?
            }
            Step::Forget(d) => d.forward(tape, x)?,
            Step::Unscale { mean, std } => {
                let x = tape.scale(x, *std)?;
                tape.shift(x, *mean)?
            }
            // While it learns it lets answers through, so one below 0 is
            // still pulled up.
            Step::Floor if training => x,
            Step::Floor => tape.relu(x)?,
        };
    }
    Ok(x)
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
        self.steps()
            .filter_map(|(_, s)| match s {
                Step::Full { weight, bias } | Step::Look { weight, bias } => Some([*weight, *bias]),
                _ => None,
            })
            .flatten()
            .collect()
    }

    fn set_training(&mut self, on: bool) {
        self.training = on;
        for (_, s) in self.steps_mut() {
            if let Step::Forget(d) = s {
                Layered::<f32>::set_training(d, on);
            }
        }
    }

    fn states(&mut self, f: &mut dyn FnMut(LayerState<'_>)) {
        for (_, s) in self.steps_mut() {
            if let Step::Forget(d) = s {
                Layered::<f32>::states(d, f);
            }
        }
    }
}

/// An opened network. A tape is used by one question at a time, so each
/// that comes while others are answered gets one of its own, kept for the
/// next.
struct Network {
    a: Architecture,
    spec: Spec,
    weights: Tensors,
    width: usize,
    answers: usize,
    idle: Mutex<Vec<(Tape<f32>, Net)>>,
    keep: usize,
}

impl Network {
    fn ready(a: &Architecture, spec: &Spec, t: &Tensors) -> Result<(Tape<f32>, Net)> {
        let mut tape = Tape::new();
        let mut net = Net::fresh(&mut tape, a, spec, &mut Rng::seed_from_u64(1))?;
        net.load(&mut tape, t)?;
        net.set_training(false);
        // Nothing is learned here, so no gradients are kept.
        for p in net.params() {
            tape.set_trainable(p, false)?;
        }
        Ok((tape, net))
    }

    fn idle(&self) -> std::sync::MutexGuard<'_, Vec<(Tape<f32>, Net)>> {
        self.idle.lock().unwrap_or_else(PoisonError::into_inner)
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
        let n = questions(self.width, rows)?;
        if n == 0 {
            return Ok(());
        }
        let waiting = self.idle().pop();
        let (mut tape, mut net) = match waiting {
            Some(ready) => ready,
            None => Self::ready(&self.a, &self.spec, &self.weights)?,
        };
        tape.reset();
        let x = tape.input_slice(&[n, self.width], rows)?;
        let y = net.forward(&mut tape, x)?;
        let y = tape.value(y)?.data();
        if y.len() != out.len() {
            return Err(Error::Input("answers of another size".into()));
        }
        out.copy_from_slice(y);
        let mut idle = self.idle();
        if idle.len() < self.keep {
            idle.push((tape, net));
        }
        Ok(())
    }
}

/// Opens the network of kind a that t holds.
pub fn build(a: &Architecture, spec: &Spec, t: &Tensors) -> Result<Arc<dyn Module>> {
    let first = Network::ready(a, spec, t)?;
    Ok(Arc::new(Network {
        a: a.clone(),
        spec: spec.clone(),
        weights: t.clone(),
        width: first.1.width,
        answers: first.1.answers,
        idle: Mutex::new(vec![first]),
        keep: std::thread::available_parallelism().map_or(1, usize::from),
    }))
}

/// The design a fresh network of spec s gets when nobody made one, and
/// how its file notes it.
pub fn note_design(t: &mut Tensors, ls: &[Layer]) {
    if !ls.is_empty() {
        t.notes.insert(LAYERS.to_owned(), layers::format(ls));
    }
}
