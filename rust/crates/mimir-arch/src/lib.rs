// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The kinds of model mimir-server knows: what each reads and answers, how
//! a saved one is opened, and how one is taught. The machine learning is
//! ferrostat's; this is what the server makes of it.
//!
//! - [`registry`]: every kind, by name.
//! - [`tensors`]: a model file's weights and notes, read and written.
//! - [`module`]: an opened model, which answers questions.
//! - [`learner`]: teaching one from a whole table.
//! - [`sheet`]: a table's rows as text.
//! - [`starting`]: networks taught elsewhere that one can start from.
//! - [`sureness`]: making one as sure as it is right.
//! - [`answer`]: what a model's numbers say.
//! - [`ask`]: from a question's fields to the numbers a model reads.
//! - [`gpu`]: which kinds learn on a GPU.

pub mod answer;
pub mod ask;
pub mod error;
pub mod gpu;
pub mod kinds;
pub mod layers;
pub mod learner;
pub mod looks;
pub mod media;
pub mod module;
pub mod picture;
pub mod registry;
pub mod room;
pub mod rules;
pub mod sheet;
pub mod shrink;
pub mod starting;
pub mod sureness;
pub mod tensors;

pub use error::{Error, Result};
pub use learner::{
    ByCells, Cells, Data, How, Inputs, Keeps, Learned, Learner, Made, Makes, Task, Unwatched, Watch,
};
pub use module::{open, Module, Spec};
pub use registry::{lookup, Architecture};
pub use sheet::Sheet;
pub use tensors::Tensors;
