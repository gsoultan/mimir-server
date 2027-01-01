// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What can go wrong, kept apart by who it is for.

use std::fmt;

use ferrostat::StatError;

/// An error of this crate.
#[derive(Clone, Debug, PartialEq)]
pub enum Error {
    /// The table can't be learned from. The message is for people, and says
    /// why.
    Table(String),
    /// A rule that can't be kept. For people.
    Rules(String),
    /// Hidden layers that can't be built. For people.
    Layers(String),
    /// A question the model can't read. For people.
    Question(String),
    /// A file that doesn't hold the model it should.
    Weights(String),
    /// Numbers of the wrong shape were given to a model.
    Input(String),
    /// Teaching a model takes more memory than there is for it.
    Memory,
    /// Someone stopped the work.
    Stopped,
    /// Anything else, such as a fit that failed.
    Other(String),
}

pub type Result<T> = std::result::Result<T, Error>;

/// What [`Error::Memory`] says to whoever started a run.
const TOO_LARGE: &str = "this kind of model takes more memory to teach than there is here; \
     pick a smaller kind, or teach it on a worker with more memory";

impl Error {
    /// The message alone, without what kind of error it is.
    pub fn message(&self) -> &str {
        match self {
            Error::Table(m)
            | Error::Rules(m)
            | Error::Layers(m)
            | Error::Question(m)
            | Error::Weights(m)
            | Error::Input(m)
            | Error::Other(m) => m,
            Error::Memory => TOO_LARGE,
            Error::Stopped => "stopped",
        }
    }

    /// The same error about a file's weights, for reading one.
    pub fn of_weights(self) -> Error {
        match self {
            Error::Weights(_) | Error::Stopped => self,
            e => Error::Weights(e.message().to_owned()),
        }
    }
}

impl fmt::Display for Error {
    /// Writes the error.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Table(m) => write!(f, "this table doesn't fit: {m}"),
            Error::Rules(m) => write!(f, "arch: bad rules: {m}"),
            Error::Layers(m) => write!(f, "arch: bad layers: {m}"),
            Error::Question(m) => write!(f, "ask: bad question: {m}"),
            Error::Weights(m) => write!(f, "runtime: weights do not fit the model: {m}"),
            Error::Input(m) => write!(f, "runtime: input does not fit the model: {m}"),
            Error::Memory => f.write_str(TOO_LARGE),
            Error::Stopped => f.write_str("context canceled"),
            Error::Other(m) => f.write_str(m),
        }
    }
}

impl std::error::Error for Error {}

impl From<StatError> for Error {
    fn from(e: StatError) -> Error {
        match e {
            StatError::Stopped => Error::Stopped,
            StatError::MemoryBudget => Error::Memory,
            e => Error::Other(e.to_string()),
        }
    }
}

impl From<mim::Error> for Error {
    fn from(e: mim::Error) -> Error {
        Error::Weights(e.to_string())
    }
}

impl From<serde_json::Error> for Error {
    fn from(e: serde_json::Error) -> Error {
        Error::Weights(e.to_string())
    }
}
