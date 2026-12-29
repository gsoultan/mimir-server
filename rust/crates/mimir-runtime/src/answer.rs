// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What a model answers a question of numbers with.

use mimir_arch::answer::{softmax, top, top_with};

pub use mimir_arch::answer::{found, Cutoff, Found, Guess};

/// A model's answer for one input (Go's `runtime.Result`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Answer {
    /// The raw output, one value per label.
    pub output: Vec<f32>,
    /// The softmax of the output.
    pub probability: Vec<f32>,
}

impl Answer {
    /// The answer whose raw output is output.
    pub fn new(output: Vec<f32>) -> Answer {
        Answer {
            probability: softmax(&output),
            output,
        }
    }

    /// The k most likely labels, most likely first.
    pub fn top(&self, labels: &[String], k: usize) -> Vec<Guess> {
        top(&self.probability, labels, k)
    }

    /// As [`Answer::top`], for a model answering by cut-off c.
    pub fn top_with(&self, labels: &[String], k: usize, c: &Cutoff) -> Vec<Guess> {
        top_with(&self.probability, labels, k, c)
    }
}
