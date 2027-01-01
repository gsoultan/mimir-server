// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! An opened model.

use std::sync::Arc;

use crate::error::{Error, Result};
use crate::kinds;
use crate::layers::{self, Layer};
use crate::learner::Learner;
use crate::registry::Architecture;
use crate::sureness;
use crate::tensors::{Tensors, LAYERS};

/// What a model reads and answers: built in for some kinds, and else from the
/// dataset it learns from.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Spec {
    /// The shape of one question's numbers.
    pub input_shape: Vec<usize>,
    /// Names of the answers, in order.
    pub labels: Vec<String>,
    /// Each input number's average and spread in the examples, which a
    /// network evens them out by. Only needed to build a new one.
    pub mean: Vec<f32>,
    pub std: Vec<f32>,
    /// Those of the answers, for a network that answers with a number.
    pub target_mean: f32,
    pub target_std: f32,
    /// The hidden layers someone designed; none for the usual ones.
    pub layers: Vec<Layer>,
}

impl Spec {
    /// How many numbers one question has.
    pub fn size(&self) -> usize {
        self.input_shape.iter().product()
    }
}

/// A model in memory, which many threads may ask at once.
///
/// A model that picks a category answers with logits, whose softmax gives
/// the chances; a `Several` or `Number` one with the numbers themselves,
/// as each kind says.
pub trait Module: Send + Sync {
    /// How many numbers one question has.
    fn width(&self) -> usize;

    /// How many numbers one answer has.
    fn answers(&self) -> usize;

    /// Answers the questions laid end to end in rows, one after another in
    /// out. Both hold whole rows, as many of one as of the other.
    fn run(&self, rows: &[f32], out: &mut [f32]) -> Result<()>;

    /// The answers to the questions laid end to end in rows.
    fn ask(&self, rows: &[f32]) -> Result<Vec<f32>> {
        let n = questions(self.width(), rows)?;
        let mut out = vec![0.0; n * self.answers()];
        self.run(rows, &mut out)?;
        Ok(out)
    }
}

/// How many questions of width numbers rows holds.
pub fn questions(width: usize, rows: &[f32]) -> Result<usize> {
    if width == 0 || !rows.len().is_multiple_of(width) {
        return Err(Error::Input(format!(
            "{} numbers for questions of {width}",
            rows.len()
        )));
    }
    Ok(rows.len() / width)
}

/// Opens a saved model of kind a.
pub fn open(a: &Architecture, spec: &Spec, file: &[u8]) -> Result<Arc<dyn Module>> {
    build(a, spec, &Tensors::read(file)?).map_err(Error::of_weights)
}

/// Opens the model of kind a that t holds, as sure of itself as t notes.
pub fn build(a: &Architecture, spec: &Spec, t: &Tensors) -> Result<Arc<dyn Module>> {
    Ok(sureness::evened(plain(a, spec, t)?, t))
}

/// Opens it as it was taught.
fn plain(a: &Architecture, spec: &Spec, t: &Tensors) -> Result<Arc<dyn Module>> {
    if let Some(l) = Learner::of(&a.name) {
        match t.shape() {
            Some(shape) => return (l.build)(shape, t),
            // The network did better than what the learner made.
            None if a.rival => {}
            None => return Err(Error::Weights("the file doesn't say its shape".into())),
        }
    }
    let mut spec = spec.clone();
    if a.designable || a.rival {
        // A designed model carries its layers in the file.
        spec.layers = layers::parse(t.notes.get(LAYERS).map_or("", String::as_str))?;
    }
    kinds::network::build(a, &spec, t)
}
