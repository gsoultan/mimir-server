// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What can go wrong while teaching.

use std::fmt;

/// An error of this crate.
#[derive(Clone, Debug, PartialEq)]
pub enum Error {
    /// What was uploaded can't be learned from. The message is for the person
    /// who uploaded it.
    Table(String),
    /// A model's file doesn't fit what it is used for.
    Weights(String),
    /// Whoever watches the run stopped it.
    Stopped,
    /// Anything else, such as a fit that failed.
    Other(String),
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

/// What a run is told when what it learns from needs more memory than it
/// may use, even a step at a time.
pub(crate) const TOO_BIG: &str = "there isn't enough memory on this server to teach this model \
     from what was uploaded; use fewer or shorter examples, or teach it on a worker with more \
     memory";

/// The error of a run that needs more memory than it may use.
pub(crate) fn too_big() -> Error {
    Error::Table(TOO_BIG.into())
}

/// Whether e says that the memory a run may use ran out.
pub(crate) fn over(e: &Error) -> bool {
    matches!(e, Error::Table(m) if m == TOO_BIG)
}

/// Fails with [`Error::Table`], saying this.
pub(crate) fn bad_table<T>(message: impl Into<String>) -> Result<T> {
    Err(Error::Table(message.into()))
}

impl fmt::Display for Error {
    /// Writes the error.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Table(m) => write!(f, "training: bad table: {m}"),
            Error::Weights(m) => write!(f, "runtime: weights do not fit the model: {m}"),
            Error::Stopped => f.write_str("context canceled"),
            Error::Other(m) => f.write_str(m),
        }
    }
}

impl std::error::Error for Error {}

impl From<mimir_arch::Error> for Error {
    fn from(e: mimir_arch::Error) -> Error {
        match e {
            mimir_arch::Error::Stopped => Error::Stopped,
            mimir_arch::Error::Memory => too_big(),
            mimir_arch::Error::Weights(m) => Error::Weights(m),
            e => Error::Other(e.to_string()),
        }
    }
}

impl From<ferrostat::StatError> for Error {
    fn from(e: ferrostat::StatError) -> Error {
        match e {
            ferrostat::StatError::MemoryBudget => too_big(),
            e => Error::Other(e.to_string()),
        }
    }
}

impl From<mim::Error> for Error {
    fn from(e: mim::Error) -> Error {
        Error::Other(e.to_string())
    }
}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Error {
        Error::Other(e.to_string())
    }
}
