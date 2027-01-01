// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! How many examples of a batch a network takes at a time, so that its steps
//! keep to the memory a run may use.
//!
//! Beside its weights a step takes about the same for each of its examples. So
//! that is measured once, on a few of them: with a fresh network on a tape of
//! its own, so that the one that learns stays as it was, and a run whose
//! batches all fit gives the same weights to the bit as it would with no limit.

use ferrostat::tensor::{Tape, Var};

use crate::error::Result;

/// The share of the room a step plans to fill: what its computations take
/// beside the tape's numbers, and buffers that are larger than what is in them,
/// have the rest.
const FILL: f64 = 0.85;

/// The most bytes there is room for, when now there may be less.
pub fn smaller(most: usize, now: Option<usize>) -> usize {
    now.map_or(most, |now| now.min(most))
}

/// What the steps of a network take on its tape, in bytes.
#[derive(Clone, Copy, Debug)]
pub struct Steps {
    /// Its weights and their gradients.
    weights: usize,
    /// What an example takes beside them.
    each: usize,
    /// How many were measured, the fewest it is taught with at a time.
    least: usize,
}

impl Steps {
    /// Takes a step with n examples on a tape that holds nothing but the
    /// weights of a fresh network: loss asks it about them, and says how far
    /// off it is. Fails with [`Error::Memory`](crate::Error::Memory) when that
    /// takes more than most bytes.
    pub fn measure(
        tape: &mut Tape<f32>,
        n: usize,
        most: Option<usize>,
        loss: impl FnOnce(&mut Tape<f32>) -> Result<Var>,
    ) -> Result<Steps> {
        let weights = 2 * tape.memory();
        tape.set_memory_budget(most);
        let off = loss(tape)?;
        tape.backward(off)?;
        let least = n.max(1);
        Ok(Steps {
            weights,
            each: tape.memory().saturating_sub(weights).div_ceil(least),
            least,
        })
    }

    /// How many examples of a batch to take at a time in so many bytes: all of
    /// them where they fit, and else parts of about the same size, though
    /// never of fewer than were measured.
    pub fn part(&self, batch: usize, bytes: usize) -> usize {
        let free = ((bytes as f64 * FILL) as usize).saturating_sub(self.weights);
        let fit = (free / self.each.max(1)).max(self.least);
        batch.div_ceil(batch.div_ceil(fit).max(1))
    }

    /// The bytes that parts of so many examples plan to have.
    pub fn takes(&self, part: usize) -> usize {
        let all = self.weights.saturating_add(self.each.saturating_mul(part));
        (all as f64 / FILL).ceil() as usize + 1
    }

    /// The bytes without which it can't be taught at all.
    pub fn least(&self) -> usize {
        self.takes(self.least)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::error::Error;
    use ferrostat::tensor::Tensor;

    const MB: usize = 1 << 20;

    #[test]
    fn a_batch_is_taken_whole_or_in_parts_of_about_one_size() {
        let s = Steps {
            weights: 10 * MB,
            each: MB,
            least: 4,
        };
        // 85 MB of 100 are filled, 10 of them by the weights.
        assert_eq!(s.part(75, 100 * MB), 75);
        assert_eq!(s.part(76, 100 * MB), 38);
        assert_eq!(s.part(160, 100 * MB), 54);
        assert_eq!(s.part(32, usize::MAX), 32);
        // However little there is, it learns from a few at a time.
        assert_eq!(s.part(32, 0), 4);
        assert_eq!(s.part(3, 0), 3);
        assert_eq!(s.part(0, 0), 0);
        assert!(s.part(75, s.takes(75)) == 75 && s.part(75, s.takes(70)) < 75);
        assert_eq!(s.least(), s.takes(4));
    }

    /// What is measured is what steps take: a network of one layer keeps its
    /// examples, its answers and the gradients of both the layer and those.
    #[test]
    fn a_step_takes_what_was_measured() {
        let net = |tape: &mut Tape<f32>| tape.param(Tensor::zeros(&[1000, 50]).unwrap()).unwrap();
        let step = |tape: &mut Tape<f32>, w: Var, n: usize| {
            let x = tape.input_fn(&[n, 1000], |i| i as f32)?;
            let y = tape.matmul(x, w)?;
            let y = tape.square(y)?;
            Ok(tape.mean_all(y)?)
        };
        let mut aside = Tape::new();
        let w = net(&mut aside);
        let s = Steps::measure(&mut aside, 4, None, |t| step(t, w, 4)).unwrap();
        assert_eq!(s.weights, 2 * 4 * 50_000);

        let mut tape = Tape::new();
        let w = net(&mut tape);
        tape.set_memory_budget(Some(s.takes(64)));
        for _ in 0..3 {
            let off = step(&mut tape, w, 64).unwrap();
            tape.backward(off).unwrap();
            tape.reset();
            tape.clear_grads();
        }
        assert!(tape.memory() > s.takes(64) / 2, "{}", tape.memory());

        // Where there isn't even enough for the few, it says so.
        let mut aside = Tape::new();
        let w = net(&mut aside);
        let little = Steps::measure(&mut aside, 4, Some(s.weights), |t| step(t, w, 4));
        assert_eq!(little.unwrap_err(), Error::Memory);
    }
}
