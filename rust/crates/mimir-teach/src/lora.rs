// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Fine-tuning a language model with LoRA: small trainable pairs next to
//! its attention projections learn, and its own weights stay as they are,
//! quantized or not.

use std::path::Path;

use ferrostat::map::Map;
use mimir_arch::Watch;

use crate::error::{Error, Result};
use crate::report::{Epoch, Written};
use crate::writing::{Message, Writing};

/// The tokens of an example, and which of them the fine-tune learns to
/// write.
pub type Lesson = (Vec<u32>, Vec<bool>);

/// How the language model being fine-tuned spells what it reads, which the
/// crate that runs language models knows.
pub trait Words {
    /// The most tokens it reads and writes at once.
    fn context(&self) -> usize;
    /// A chat in the model's own format; the assistant's answers are
    /// learned.
    fn chat(&self, messages: &[Message]) -> Result<Lesson>;
    /// A prompt, its completion and the end-of-text token; the completion
    /// is learned, or without one the whole prompt.
    fn completion(&self, prompt: &str, completion: &str) -> Result<Lesson>;
}

/// The language model to fine-tune and what earlier runs did.
#[derive(Clone, Copy)]
pub struct Base<'a> {
    /// The model's file.
    pub model: &'a Map,
    /// The fine-tune to go on from, an adapter file.
    pub adapter: Option<&'a [u8]>,
    /// The epochs done before this attempt.
    pub history: &'a [Epoch],
    /// Where the pairs are saved after every epoch and picked up from.
    /// None for no checkpoints.
    pub checkpoints: Option<&'a Path>,
}

/// How to fine-tune.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Settings {
    pub epochs: usize,
    pub batch: usize,
    pub learning_rate: f64,
    /// The share of the examples kept aside to score on.
    pub hold_out: f64,
}

/// Is told how far a fine-tune is: this many epochs done and, of the next,
/// this many of its steps, with every epoch so far. It is called after
/// each step.
pub type Told<'a> = &'a mut dyn FnMut(usize, usize, usize, &[Epoch]);

/// Fine-tunes a language model on writing (Go's `fitLoRA`). The file it
/// makes holds the pairs alone, as an adapter of the base.
pub fn fine_tune(
    _base: &Base<'_>,
    _words: &dyn Words,
    _writing: &Writing,
    _settings: &Settings,
    _told: Told<'_>,
    _watch: &dyn Watch,
) -> Result<Written> {
    Err(Error::Other("not written yet".into()))
}
