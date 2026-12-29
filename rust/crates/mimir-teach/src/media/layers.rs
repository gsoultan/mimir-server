// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The transformer layers of CLIP and Whisper, on a tape, named as Hugging
//! Face names them.

use ferrostat::nn::{LayerNorm, Linear, Module};
use ferrostat::random::Rng;
use ferrostat::tensor::{Tape, Var};

use crate::error::Result;
use crate::weights::Named;

/// What follows a layer's first feed-forward step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Act {
    /// `x σ(1.702 x)`, CLIP's.
    QuickGelu,
    /// The exact GELU, Whisper's.
    Gelu,
}

/// Attention over heads, with its four projections.
pub(super) struct Heads {
    q: Linear,
    k: Linear,
    v: Linear,
    out: Linear,
    count: usize,
}

impl Heads {
    /// count heads over d features; Whisper's keys have no bias.
    fn new(
        tape: &mut Tape<f32>,
        d: usize,
        count: usize,
        key_bias: bool,
        rng: &mut Rng,
    ) -> Result<Self> {
        Ok(Heads {
            q: Linear::new(tape, d, d, rng)?,
            k: Linear::with_bias(tape, d, d, key_bias, rng)?,
            v: Linear::new(tape, d, d, rng)?,
            out: Linear::new(tape, d, d, rng)?,
            count,
        })
    }

    /// The attention of x, [b, tq, d], over ctx, [b, tk, d]; with causal,
    /// each position sees only those up to it.
    fn attend(&mut self, tape: &mut Tape<f32>, x: Var, ctx: Var, causal: bool) -> Result<Var> {
        let [b, tq, d] = dims(tape, x)?;
        let [_, tk, _] = dims(tape, ctx)?;
        let (h, size) = (self.count, d / self.count.max(1));
        let q = self.q.forward(tape, x)?;
        let q = tape.reshape(q, &[b, tq, h, size])?;
        let q = tape.permute(q, &[0, 2, 1, 3])?;
        let k = self.k.forward(tape, ctx)?;
        let k = tape.reshape(k, &[b, tk, h, size])?;
        let k = tape.permute(k, &[0, 2, 3, 1])?;
        let v = self.v.forward(tape, ctx)?;
        let v = tape.reshape(v, &[b, tk, h, size])?;
        let v = tape.permute(v, &[0, 2, 1, 3])?;
        let s = tape.matmul(q, k)?;
        let mut s = tape.scale(s, 1.0 / (size as f32).sqrt())?;
        if causal {
            let hidden = tape.input_fn(&[tq, tk], |i| {
                if i % tk > i / tk {
                    f32::NEG_INFINITY
                } else {
                    0.0
                }
            })?;
            s = tape.add(s, hidden)?;
        }
        let a = tape.softmax(s, 3)?;
        let c = tape.matmul(a, v)?;
        let c = tape.permute(c, &[0, 2, 1, 3])?;
        let c = tape.reshape(c, &[b, tq, d])?;
        Ok(self.out.forward(tape, c)?)
    }

    fn write(&self, out: &mut Named, tape: &Tape<f32>, name: &str) -> Result<()> {
        for (l, part) in [
            (&self.q, "q"),
            (&self.k, "k"),
            (&self.v, "v"),
            (&self.out, "out"),
        ] {
            out.linear(&format!("{name}.{part}_proj"), tape, l)?;
        }
        Ok(())
    }
}

fn dims(tape: &Tape<f32>, x: Var) -> Result<[usize; 3]> {
    match *tape.value(x)?.dims() {
        [b, t, d] => Ok([b, t, d]),
        _ => Err(crate::error::Error::Other(
            "attention needs [batch, time, features]".into(),
        )),
    }
}

/// The names of a layer's parts in a family's files.
pub(super) struct Names {
    pub norm: &'static str,
    pub attention: &'static str,
    pub cross_norm: &'static str,
    pub cross: &'static str,
    pub mlp_norm: &'static str,
    pub up: &'static str,
    pub down: &'static str,
}

/// The shape of a layer.
#[derive(Clone, Copy, Debug)]
pub(super) struct Shape {
    pub d: usize,
    pub heads: usize,
    pub hidden: usize,
    pub eps: f64,
    pub act: Act,
    /// Whisper's keys have no bias, CLIP's do.
    pub key_bias: bool,
    /// The decoder's layers look at the sound too.
    pub cross: bool,
}

/// A layer that normalizes before each of its parts: attention, attention
/// to what was heard if it has that, and a feed-forward network.
pub(super) struct Layer {
    norm: LayerNorm,
    heads: Heads,
    cross: Option<(LayerNorm, Heads)>,
    mlp_norm: LayerNorm,
    up: Linear,
    down: Linear,
    act: Act,
}

impl Layer {
    pub fn new(tape: &mut Tape<f32>, s: &Shape, rng: &mut Rng) -> Result<Self> {
        let norm = |tape: &mut Tape<f32>| LayerNorm::new(tape, s.d).map(|n| n.eps(s.eps));
        let mut heads = |tape: &mut Tape<f32>| Heads::new(tape, s.d, s.heads, s.key_bias, rng);
        let first = (norm(tape)?, heads(tape)?);
        let cross = if s.cross {
            Some((norm(tape)?, heads(tape)?))
        } else {
            None
        };
        let mlp_norm = norm(tape)?;
        Ok(Layer {
            norm: first.0,
            heads: first.1,
            cross,
            mlp_norm,
            up: Linear::new(tape, s.d, s.hidden, rng)?,
            down: Linear::new(tape, s.hidden, s.d, rng)?,
            act: s.act,
        })
    }

    /// The layer over x, [b, t, d], with the features heard, [b, t', d],
    /// for a layer that looks at them.
    pub fn forward(
        &mut self,
        tape: &mut Tape<f32>,
        x: Var,
        causal: bool,
        heard: Option<Var>,
    ) -> Result<Var> {
        let h = self.norm.forward(tape, x)?;
        let h = self.heads.attend(tape, h, h, causal)?;
        let mut x = tape.add(x, h)?;
        if let (Some((norm, heads)), Some(heard)) = (&mut self.cross, heard) {
            let h = norm.forward(tape, x)?;
            let h = heads.attend(tape, h, heard, false)?;
            x = tape.add(x, h)?;
        }
        let h = self.mlp_norm.forward(tape, x)?;
        let h = self.up.forward(tape, h)?;
        let h = match self.act {
            Act::Gelu => tape.gelu(h)?,
            Act::QuickGelu => {
                let s = tape.scale(h, 1.702)?;
                let s = tape.sigmoid(s)?;
                tape.mul(h, s)?
            }
        };
        let h = self.down.forward(tape, h)?;
        Ok(tape.add(x, h)?)
    }

    /// Its weights under prefix, by the family's names.
    pub fn write(&self, out: &mut Named, tape: &Tape<f32>, prefix: &str, n: &Names) -> Result<()> {
        out.norm(&format!("{prefix}{}", n.norm), tape, &self.norm)?;
        self.heads
            .write(out, tape, &format!("{prefix}{}", n.attention))?;
        if let Some((norm, heads)) = &self.cross {
            out.norm(&format!("{prefix}{}", n.cross_norm), tape, norm)?;
            heads.write(out, tape, &format!("{prefix}{}", n.cross))?;
        }
        out.norm(&format!("{prefix}{}", n.mlp_norm), tape, &self.mlp_norm)?;
        out.linear(&format!("{prefix}{}", n.up), tape, &self.up)?;
        out.linear(&format!("{prefix}{}", n.down), tape, &self.down)
    }
}

/// x / ‖x‖ for each row of x, [n, d].
pub(crate) fn unit(tape: &mut Tape<f32>, x: Var) -> Result<Var> {
    let sq = tape.mul(x, x)?;
    let sum = tape.sum(sq, 1, true)?;
    let sum = tape.shift(sum, 1e-12)?;
    let norm = tape.sqrt(sum)?;
    Ok(tape.div(x, norm)?)
}

/// The learning rate of a step of total: rising to its peak over the warm
/// steps, then along half a cosine down to floor times the peak.
pub(super) fn rate(peak: f64, floor: f64, step: usize, warm: usize, total: usize) -> f64 {
    if step < warm {
        return peak * (step + 1) as f64 / warm as f64;
    }
    let f = (step - warm) as f64 / total.saturating_sub(warm).max(1) as f64;
    peak * (floor + (1.0 - floor) * 0.5 * (1.0 + (std::f64::consts::PI * f).cos()))
}
