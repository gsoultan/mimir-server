// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What a finished run hands back: the model's file, and how it did.

/// A model made as a whole file.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Taught {
    /// The model, a `.mim` file.
    pub file: Vec<u8>,
    /// How many examples it learned from.
    pub examples: usize,
    /// How many were kept aside to score it on.
    pub held: usize,
    /// The share of those it got right; 0 with none kept aside.
    pub accuracy: f64,
}

/// One pass over the examples. A caller adds how long it took.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Epoch {
    /// Its number, from 1.
    pub epoch: usize,
    pub loss: f64,
    pub accuracy: f64,
    /// The loss on the examples kept aside; 0 without any.
    pub val_loss: f64,
    pub millis: i64,
}

/// A language model that was taught, or a fine-tune of one.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Written {
    /// The model, or the fine-tune's adapter, a `.mim` file.
    pub file: Vec<u8>,
    pub history: Vec<Epoch>,
    pub report: TextReport,
}

/// How a language model did, for a report of kind "text".
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TextReport {
    /// How many examples it was scored on.
    pub examples: usize,
    /// It was scored on the examples it learned from, as none were kept
    /// aside.
    pub on_training: bool,
    /// The loss per word piece of the answers.
    pub log_loss: f64,
    /// How many word pieces were scored.
    pub tokens: i64,
    /// The share of them it guessed right first.
    pub accuracy: f64,
    /// The same before the run; 0 when it isn't known.
    pub before_loss: f64,
    pub before_accuracy: f64,
    pub size_bytes: i64,
}

/// A model that finds or outlines things in photos.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Scenes {
    /// The model, a `.mim` file.
    pub file: Vec<u8>,
    /// Every kind of thing it knows.
    pub labels: Vec<String>,
    /// How well it found the things in the photos kept aside, from 0 to 1:
    /// the average precision, or for outlines how well they lie on the
    /// real ones.
    pub accuracy: f64,
    /// How it did on each kind of thing. None without photos kept aside,
    /// and for outlines.
    pub report: Option<BoxReport>,
    /// How many photos couldn't be used, and how many there was no memory for.
    pub skipped: usize,
    pub left: usize,
}

/// How well a model finds things, for a report of kind "boxes".
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BoxReport {
    /// How many photos it was scored on.
    pub examples: usize,
    /// The average precision, a box counting right when it overlaps the
    /// real one by half, or by three quarters.
    pub ap50: f64,
    pub ap75: f64,
    /// Each kind of thing that is in the photos or was found in them.
    pub classes: Vec<ClassScore>,
    pub size_bytes: i64,
}

/// How a model did on one kind of thing.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ClassScore {
    pub label: String,
    pub precision: f64,
    pub recall: f64,
    pub f1: f64,
    /// Its average precision, a box counting right when it overlaps the
    /// real one by half.
    pub ap: f64,
    /// How many of them there really were.
    pub support: i64,
}
