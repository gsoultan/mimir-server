// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What the networks are made of: steps in order, each with its weights on
//! a tape and the names those have in a model file. A chain of them is laid
//! out fresh, run, and saved and loaded the same way whatever network it is
//! part of.

use ferrostat::audio::{filterbank, Mel, MelSpectrogram};
use ferrostat::nn::{Activation, BatchNorm, Dropout, LayerState, Module as Layered};
use ferrostat::random::Rng;
use ferrostat::tensor::{Conv2d, Pool2d, Tape, Tensor, Var};
use ferrostat::StatError;

use crate::error::{Error, Result};
use crate::media::{Shown, SOUND_RATE, SOUND_SAMPLES};
use crate::starting;
use crate::tensors::{Tensors, SHOWN};

/// One step of a network. Weights are parameters on a tape.
pub(super) enum Step {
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
    /// Looks for patterns in a picture.
    Look {
        weight: Var,
        bias: Option<Var>,
        how: Conv2d,
    },
    /// Grows a picture, the other way round.
    Grow {
        weight: Var,
        bias: Option<Var>,
        how: Conv2d,
    },
    /// Evens channels out by their averages: the batch's own while it
    /// learns, and then the ones it kept.
    Norm(BatchNorm),
    Relu,
    /// The same, and nothing above 6.
    Relu6,
    /// Keeps the largest of each window.
    Largest(Pool2d),
    /// Halves both sides, keeping each window's average, while both have
    /// something to halve.
    Halve,
    /// The average of each channel.
    Average,
    Flatten,
    /// A photo's numbers as channels of rows this long, from 0..1 to -2..2.
    Photo(usize),
    /// The same as networks taught on ImageNet read them: each colour less
    /// its average there, over its spread.
    Picture(usize),
    /// A digit's numbers as one channel of rows.
    Digit,
    /// A second of sound as a picture of its pitches over time, evened out
    /// so that loudness and microphone matter less.
    Hear(Box<Ear>),
    Forget(Dropout),
    /// Back into the answer's own units.
    Unscale {
        mean: f32,
        std: f32,
    },
    /// Nothing below 0, once it is done learning.
    Floor,
    /// What a few chains each make of the same numbers, added up. An empty
    /// chain passes them on as they are.
    Sum(Vec<Chain>),
    /// The same, as channels one after another.
    Beside(Vec<Chain>),
}

/// Steps in order, with the name each one's weights have in the file.
pub(super) type Chain = Vec<(String, Step)>;

/// Turns sound into a spectrogram; keeps its buffer for the next.
pub(super) struct Ear {
    mel: MelSpectrogram,
    out: Vec<f32>,
}

impl Ear {
    fn new() -> Result<Self> {
        Ok(Ear {
            mel: MelSpectrogram::new(Mel::new(SOUND_RATE))?,
            out: Vec::new(),
        })
    }

    /// The spectrograms of the sounds x holds, one after another.
    fn hear(&mut self, tape: &mut Tape<f32>, x: Var) -> Told<Var> {
        let sounds = tape.value(x)?.data();
        let n = sounds.len() / SOUND_SAMPLES;
        let how = self.mel.config();
        let (pitches, times) = (how.mels, how.frames(SOUND_SAMPLES));
        let one = pitches * times;
        self.out.resize(n * one, 0.0);
        self.mel.forward_into(sounds, n, &mut self.out)?;
        for sound in self.out.chunks_mut(one.max(1)) {
            let of = |f: &dyn Fn(f64) -> f64| {
                sound.iter().map(|&v| f(f64::from(v))).sum::<f64>() / one as f64
            };
            let mean = of(&|v| v);
            let spread = (of(&|v| (v - mean) * (v - mean)) + 1e-5).sqrt();
            for v in sound {
                *v = ((f64::from(*v) - mean) / spread) as f32;
            }
        }
        tape.input_slice(&[n, 1, pitches, times], &self.out)
    }
}

/// Lays the steps of a network out on a tape, with fresh weights.
pub(super) struct Layout<'a> {
    pub tape: &'a mut Tape<f32>,
    pub rng: &'a mut Rng,
}

/// How a picture is looked over: the size of the pattern, how far apart it
/// looks, what is added around the picture, and in how many groups of
/// channels.
#[derive(Clone, Copy)]
pub(super) struct Window {
    pub size: usize,
    pub step: usize,
    pub around: usize,
    pub groups: usize,
}

impl Window {
    /// Patterns size by size, looked for everywhere, keeping the picture's
    /// size.
    pub fn of(size: usize) -> Self {
        Window {
            size,
            step: 1,
            around: (size.max(1) - 1) / 2,
            groups: 1,
        }
    }

    /// Looked for step apart.
    pub fn every(self, step: usize) -> Self {
        Window { step, ..self }
    }

    pub fn in_groups(self, groups: usize) -> Self {
        Window { groups, ..self }
    }

    fn how(self) -> Conv2d {
        Conv2d::new(self.step, self.around).groups(self.groups)
    }
}

impl Layout<'_> {
    /// A parameter of fresh values between plus and minus one over the
    /// root of how many numbers feed each output.
    pub fn fresh(&mut self, dims: &[usize], fan_in: usize) -> Result<Var> {
        let bound = 1.0 / (fan_in.max(1) as f64).sqrt();
        let mut t = Tensor::zeros(dims)?;
        for v in t.data_mut() {
            *v = (bound * (2.0 * self.rng.next_f64() - 1.0)) as f32;
        }
        Ok(self.tape.param(t)?)
    }

    pub fn full(&mut self, from: usize, to: usize) -> Result<Step> {
        Ok(Step::Full {
            weight: self.fresh(&[from, to], from)?,
            bias: self.fresh(&[to], from)?,
        })
    }

    /// Looks for `to` patterns in a picture of `from` channels, each with a
    /// shift of its own when `shift`.
    pub fn look(&mut self, from: usize, to: usize, w: Window, shift: bool) -> Result<Step> {
        let per = from / w.groups.max(1);
        let fan_in = per * w.size * w.size;
        let weight = self.fresh(&[to, per, w.size, w.size], fan_in)?;
        let bias = match shift {
            true => Some(self.fresh(&[to, 1, 1], fan_in)?),
            false => None,
        };
        Ok(Step::Look {
            weight,
            bias,
            how: w.how(),
        })
    }

    /// Grows a picture by w.step.
    pub fn grow(&mut self, from: usize, to: usize, w: Window, shift: bool) -> Result<Step> {
        let fan_in = to * w.size * w.size;
        let weight = self.fresh(&[from, to, w.size, w.size], fan_in)?;
        let bias = match shift {
            true => Some(self.fresh(&[to, 1, 1], fan_in)?),
            false => None,
        };
        Ok(Step::Grow {
            weight,
            bias,
            how: w.how(),
        })
    }

    /// Evens `channels` channels out.
    pub fn norm(&mut self, channels: usize) -> Result<Step> {
        Ok(Step::Norm(BatchNorm::new_2d(self.tape, channels)?))
    }

    /// Looks for patterns and evens out what it finds, as Go's ConvBN
    /// called name, and then does what `then` says.
    pub fn filter(
        &mut self,
        name: &str,
        (from, to): (usize, usize),
        w: Window,
        then: Option<Step>,
    ) -> Result<Chain> {
        let mut out = vec![
            (format!("{name}.Conv"), self.look(from, to, w, false)?),
            (format!("{name}.BN"), self.norm(to)?),
        ];
        out.extend(then.map(|s| (String::new(), s)));
        Ok(out)
    }

    /// Evens in numbers out by the averages and spreads given; leaves them
    /// as they are when those are missing.
    pub fn even(from: usize, mean: &[f32], std: &[f32]) -> Step {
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

    /// Hears sounds.
    pub fn ear() -> Result<Step> {
        Ok(Step::Hear(Box::new(Ear::new()?)))
    }
}

/// Names steps as Go's nn.Sequential does its layers.
pub(super) fn named(under: &str, steps: Vec<Step>) -> Chain {
    steps
        .into_iter()
        .enumerate()
        .map(|(i, s)| (format!("{under}Layers.{i}"), s))
        .collect()
}

/// A step without weights, which needs no name.
pub(super) fn plain(s: Step) -> (String, Step) {
    (String::new(), s)
}

/// Calls f with every step of a chain that isn't chains itself.
pub(super) fn each<'a>(chain: &'a Chain, f: &mut dyn FnMut(&'a str, &'a Step)) {
    for (name, step) in chain {
        match step {
            Step::Sum(parts) | Step::Beside(parts) => {
                for part in parts {
                    each(part, f);
                }
            }
            step => f(name, step),
        }
    }
}

/// The same, to change them; stops at the first that fails.
pub(super) fn each_mut(
    chain: &mut Chain,
    f: &mut dyn FnMut(&str, &mut Step) -> Result<()>,
) -> Result<()> {
    for (name, step) in chain {
        match step {
            Step::Sum(parts) | Step::Beside(parts) => {
                for part in parts {
                    each_mut(part, f)?;
                }
            }
            step => f(name, step)?,
        }
    }
    Ok(())
}

impl Step {
    /// The parameters it learns.
    pub fn params(&self) -> Vec<Var> {
        match self {
            Step::Full { weight, bias } => vec![*weight, *bias],
            Step::Look { weight, bias, .. } | Step::Grow { weight, bias, .. } => {
                std::iter::once(*weight).chain(*bias).collect()
            }
            Step::Norm(n) => vec![n.gamma, n.beta],
            _ => Vec::new(),
        }
    }

    pub fn set_training(&mut self, on: bool) {
        match self {
            Step::Forget(d) => Layered::<f32>::set_training(d, on),
            Step::Norm(n) => Layered::<f32>::set_training(n, on),
            _ => {}
        }
    }

    /// What it keeps besides parameters while it learns.
    pub fn states(&mut self, f: &mut dyn FnMut(LayerState<'_>)) {
        match self {
            Step::Forget(d) => Layered::<f32>::states(d, f),
            Step::Norm(n) => Layered::<f32>::states(n, f),
            _ => {}
        }
    }

    /// Takes the weights t holds under name.
    pub fn load(&mut self, name: &str, tape: &mut Tape<f32>, t: &Tensors) -> Result<()> {
        let of = |what: &str| format!("{name}.{what}");
        let mut take = |p: Var, what: &str| -> Result<()> {
            let len = tape.value(p)?.data().len();
            put(tape, p, &t.floats_of(&of(what), len)?)
        };
        match self {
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
                take(*bias, "Bias")?;
                let (from, to) = match *tape.value(*weight)?.dims() {
                    [from, to] => (from, to),
                    _ => return Ok(()),
                };
                let w = t.floats_of(&of("Weight"), from * to)?;
                put(tape, *weight, &turned(&w, to, from))?;
            }
            Step::Look { weight, bias, .. } | Step::Grow { weight, bias, .. } => {
                take(*weight, "Weight")?;
                if let Some(b) = bias {
                    take(*b, "Bias")?;
                }
            }
            Step::Norm(n) => {
                take(n.gamma, "Weight")?;
                take(n.beta, "Bias")?;
                let (mean, var) = n.running_mut();
                for (kept, what) in [(mean, "RunningMean"), (var, "RunningVar")] {
                    let v = t.floats_of(&of(what), kept.len())?;
                    for (k, v) in kept.iter_mut().zip(v) {
                        *k = f64::from(v);
                    }
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// Puts its weights in t, by the names and in the shapes Go keeps them, and how
    /// the photos are shown that it learned from.
    pub fn save(&self, name: &str, tape: &Tape<f32>, t: &mut Tensors) -> Result<()> {
        let of = |what: &str| format!("{name}.{what}");
        let flat = |t: &mut Tensors, p: Var, what: &str| -> Result<()> {
            let v = tape.value(p)?.data();
            t.put_floats(&of(what), &[v.len()], v);
            Ok(())
        };
        match self {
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
                flat(t, *bias, "Bias")?;
            }
            Step::Look { weight, bias, .. } | Step::Grow { weight, bias, .. } => {
                let w = tape.value(*weight)?;
                t.put_floats(&of("Weight"), w.dims(), w.data());
                if let Some(b) = bias {
                    flat(t, *b, "Bias")?;
                }
            }
            Step::Norm(n) => {
                flat(t, n.gamma, "Weight")?;
                flat(t, n.beta, "Bias")?;
                let (mean, var) = n.running();
                for (kept, what) in [(mean, "RunningMean"), (var, "RunningVar")] {
                    let v: Vec<f32> = kept.iter().map(|&v| v as f32).collect();
                    t.put_floats(&of(what), &[v.len()], &v);
                }
            }
            Step::Hear(ear) => {
                let how = ear.mel.config();
                let filters: Vec<f32> = filterbank(how)?.iter().map(|&v| v as f32).collect();
                t.put_floats(name, &[how.bins(), how.mels], &filters);
            }
            Step::Photo(_) | Step::Picture(_) => {
                let shown = Shown::Upright.number().to_string();
                t.notes.insert(SHOWN.to_owned(), shown);
            }
            _ => {}
        }
        Ok(())
    }
}

/// Rows by cols numbers with the two swapped.
pub(super) fn turned(v: &[f32], rows: usize, cols: usize) -> Vec<f32> {
    let mut out = Vec::with_capacity(v.len());
    for c in 0..cols {
        out.extend(v.iter().skip(c).step_by(cols.max(1)).take(rows));
    }
    out
}

/// Sets a parameter's values.
pub(super) fn put(tape: &mut Tape<f32>, p: Var, v: &[f32]) -> Result<()> {
    let (to, _) = tape.param_mut(p)?;
    if to.len() != v.len() {
        return Err(Error::Weights("weights of another size".into()));
    }
    to.copy_from_slice(v);
    Ok(())
}

pub(super) type Told<T> = std::result::Result<T, StatError>;

/// Runs x through the steps.
pub(super) fn through(
    chain: &mut Chain,
    tape: &mut Tape<f32>,
    x: Var,
    training: bool,
) -> Told<Var> {
    Ok(run(chain, tape, x, training)?.0)
}

/// Runs x through the steps and says whether they made something of it that
/// nobody else has read, whose place the next step may then take.
fn run(chain: &mut Chain, tape: &mut Tape<f32>, x: Var, training: bool) -> Told<(Var, bool)> {
    let (mut x, mut own) = (x, false);
    for (_, step) in chain {
        let y = step.run(tape, x, own, training)?;
        // Some steps hand on what they were given.
        own |= y != x;
        x = y;
    }
    Ok((x, own))
}

/// The same for questions that are only answered: of what the steps make on the
/// way, nothing is kept but what the next one reads.
pub(super) fn answer(chain: &mut Chain, tape: &mut Tape<f32>, mut x: Var) -> Told<Var> {
    for (_, step) in chain {
        let y = step.run(tape, x, false, false)?;
        x = tape.keep(y)?;
    }
    Ok(x)
}

/// How many questions x holds.
fn rows(tape: &Tape<f32>, x: Var) -> Told<usize> {
    let dims = tape.value(x)?.dims();
    Ok(dims.first().copied().unwrap_or(1).max(1))
}

impl Step {
    /// What it makes of x. Where x is its own it may take the place of that in
    /// memory.
    fn run(&mut self, tape: &mut Tape<f32>, x: Var, own: bool, training: bool) -> Told<Var> {
        match self {
            Step::Even { mean, std } => {
                let m = tape.input_slice(&[1, mean.len()], mean)?;
                let s = tape.input_slice(&[1, std.len()], std)?;
                let x = tape.sub(x, m)?;
                tape.div(x, s)
            }
            Step::Full { weight, bias } => {
                let y = tape.matmul(x, *weight)?;
                tape.add(y, *bias)
            }
            Step::Look { weight, bias, how } => {
                let y = tape.conv2d(x, *weight, *how)?;
                match bias {
                    Some(b) => tape.add(y, *b),
                    None => Ok(y),
                }
            }
            Step::Grow { weight, bias, how } => {
                let y = tape.conv_transpose2d(x, *weight, *how, (0, 0))?;
                match bias {
                    Some(b) => tape.add(y, *b),
                    None => Ok(y),
                }
            }
            Step::Norm(n) => n.forward(tape, x),
            Step::Relu if own => Activation::Relu.forward_own(tape, x),
            Step::Relu => tape.relu(x),
            Step::Relu6 if own => Activation::Relu6.forward_own(tape, x),
            Step::Relu6 => tape.relu6(x),
            Step::Largest(window) => tape.max_pool2d(x, *window),
            Step::Halve => match *tape.value(x)?.dims() {
                [_, _, h, w] if h >= 2 && w >= 2 => tape.avg_pool2d(x, Pool2d::new(2)),
                _ => Ok(x),
            },
            Step::Average => {
                let x = tape.mean(x, 3, false)?;
                tape.mean(x, 2, false)
            }
            Step::Flatten => {
                let n = rows(tape, x)?;
                let rest = tape.value(x)?.dims().iter().product::<usize>() / n;
                tape.reshape(x, &[n, rest])
            }
            Step::Photo(side) => {
                let n = rows(tape, x)?;
                let x = tape.shift(x, -0.5)?;
                let x = tape.scale(x, 4.0)?;
                tape.reshape(x, &[n, 3, *side, *side])
            }
            Step::Picture(side) => {
                let n = rows(tape, x)?;
                let x = tape.reshape(x, &[n, 3, *side, *side])?;
                let mean = tape.input_slice(&[1, 3, 1, 1], &starting::MEAN)?;
                let over = starting::SPREAD.map(|v| 1.0 / v);
                let over = tape.input_slice(&[1, 3, 1, 1], &over)?;
                let x = tape.sub(x, mean)?;
                tape.mul(x, over)
            }
            Step::Digit => {
                let n = rows(tape, x)?;
                tape.reshape(x, &[n, 1, 28, 28])
            }
            Step::Hear(ear) => ear.hear(tape, x),
            Step::Forget(d) => d.forward(tape, x),
            Step::Unscale { mean, std } => {
                let x = tape.scale(x, *std)?;
                tape.shift(x, *mean)
            }
            // While it learns it lets answers through, so one below 0 is
            // still pulled up.
            Step::Floor if training => Ok(x),
            Step::Floor => tape.relu(x),
            Step::Sum(parts) => {
                let mut sum = None;
                for part in parts {
                    let (y, own) = run(part, tape, x, training)?;
                    sum = Some(match sum {
                        Some((s, true)) => (tape.add_own(s, y)?, true),
                        Some((s, false)) => (tape.add(s, y)?, true),
                        None => (y, own),
                    });
                }
                Ok(sum.map_or(x, |(s, _)| s))
            }
            Step::Beside(parts) => {
                let all = parts
                    .iter_mut()
                    .map(|part| through(part, tape, x, training))
                    .collect::<Told<Vec<Var>>>()?;
                tape.cat(&all, 1)
            }
        }
    }
}
