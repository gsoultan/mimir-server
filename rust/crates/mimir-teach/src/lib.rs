// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Teaching the big models: language models, fine-tuned or from nothing,
//! speech to text, photo search, document search and re-rankers, and the
//! kinds that find or outline things in photos.
//!
//! Nothing here knows the server: plain values go in, a finished `.mim`
//! file with how it did comes out, and a [`Watch`] is told every step and
//! may stop a run. A stopped run fails with [`Error::Stopped`].
//!
//! | what to teach | call | from |
//! | --- | --- | --- |
//! | find things in photos | [`boxes::find`] | [`Files`] of a ZIP with a boxes.csv |
//! | outline things in photos | [`masks::outline`] | [`Files`] with masks and a labels.csv |
//! | photo search | [`media::photo_search`] | [`Files`] and its folders of photos |
//! | speech to text | [`media::speech`] | [`Files`] and its folders of recordings |
//! | document search, re-ranker | [`search::teach`] | a table's [`Cells`] |
//! | a language model from nothing | [`language::teach`] | [`writing::parse`]d text |
//! | a fine-tune of a language model | [`lora::fine_tune`] | the same, and the model's file |
//!
//! ```no_run
//! # fn run(cells: &mimir_arch::Cells, upload: &[u8]) -> mimir_teach::Result<()> {
//! use mimir_arch::Unwatched;
//! use mimir_teach::{language, search, writing};
//!
//! // A search model, from a table of questions and passages.
//! let taught = search::teach(cells, false, &Unwatched)?;
//! println!("finds {:.0}% of {}", 100.0 * taught.accuracy, taught.held);
//!
//! // A small language model, from a text file.
//! let writing = writing::parse(upload)?;
//! let made = language::teach(&writing, 1, 0.1, &Unwatched)?;
//! std::fs::write("model.mim", &made.file).map_err(mimir_teach::Error::from)?;
//! # Ok(())
//! # }
//! ```
//!
//! What the caller brings:
//!
//! - [`Files`], the files of an uploaded ZIP by name. The crate that reads
//!   uploads implements it over its archive.
//! - [`lora::Words`], how the language model being fine-tuned spells chats
//!   and texts in tokens. The crate that runs language models knows.
//!
//! Progress comes as often as there are steps; a caller that writes it
//! down should do so once a second or so.

pub mod boxes;
pub mod boxreport;
pub mod error;
pub mod files;
mod json;
pub mod language;
pub mod lora;
pub mod masks;
pub mod media;
mod parts;
mod pieces;
pub mod proofread;
pub mod report;
pub mod search;
mod weights;
pub mod writing;

pub use error::{Error, Result};
pub use files::{Files, Folders};
pub use mimir_arch::{Cells, Watch};
pub use report::{BoxReport, ClassScore, Epoch, Scenes, Taught, TextReport, Written};
