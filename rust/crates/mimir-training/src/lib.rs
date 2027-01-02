// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Teaching mimir-server's models: from what someone uploaded to a model and
//! its report, and the queue of jobs that asks for it.
//!
//! [`fit`] does one run. A [`Task`] says what kind of model, from which
//! [`Source`], with which [`Settings`]; it reads and splits the examples,
//! teaches a network step by step or a kind that learns from the whole
//! table, judges what came out on the rows kept aside, and gives an
//! [`Outcome`]: the file that is stored, what the model reads and answers,
//! and the [`Report`] the web app shows. [`Follow`] hears how far it is
//! and may stop it. A [`Group`] lets several workers do one run together.
//!
//! [`Runner`] works the queue. It takes jobs from a store, has each taught
//! here or by a worker, makes a model or a new version of one from what
//! came out, and prepares the next pass of jobs that keep learning. The
//! store, the server around it and the workers are traits (see [`jobs`]).
//!
//! Beside these, [`advise`] and [`recommend`] say which kind of model
//! suits a table, [`study`] what more examples or passes would do,
//! [`renew`] and [`refresh`] deal with newer rows, [`holdout`] with rows
//! nothing may learn from, and [`baseline`] with what the examples looked
//! like when the model was taught.
//!
//! Everything blocks, runs on the processor and can be stopped. Language
//! models, those made from folders and those that find things in photos
//! are mimir-teach's: `elsewhere.rs` is the one place that hands runs to
//! it.

pub mod advise;
pub mod alike;
pub mod archive;
pub mod balance;
pub mod baseline;
mod cells;
pub mod closely;
pub mod digits;
mod either;
mod elsewhere;
pub mod error;
pub mod exam;
pub mod examples;
pub mod foresee;
pub mod frozen;
pub mod group;
mod held;
pub mod holdout;
pub mod jobs;
pub mod json;
mod learn;
pub mod load;
pub mod memory;
pub mod misplaced;
pub mod narrow;
mod network;
mod pass;
mod past;
mod paths;
pub mod recommend;
pub mod refresh;
pub mod renew;
pub mod report;
mod room;
pub mod runner;
pub mod score;
pub mod settings;
pub mod sorting;
mod story;
pub mod study;
pub mod task;
mod tickets;
mod tries;
mod zip;

pub use error::{Error, Result};
pub use group::Group;
pub use held::{memory_of, Held};
pub use jobs::{Datasets, Host, Jobs, Models, Workers};
pub use load::Source;
pub use network::{counts_rarer, PLATEAU_AFTER, STOP_AFTER};
pub use pass::leave_benchmarks_out;
pub use past::goes_on;
pub use report::Report;
pub use runner::{Places, Runner};
pub use settings::{DatasetKind, Epoch, Settings};
pub use task::{fit, Base, Follow, Nobody, Outcome, Task};
pub use zip::{listed, Bad as BadZip, Entry as ZipEntry, Listed};
