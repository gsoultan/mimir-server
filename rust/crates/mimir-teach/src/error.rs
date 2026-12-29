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
    /// What was uploaded can't be learned from. The message is for the
    /// person who uploaded it (Go's `ErrBadTable`).
    Table(String),
    /// A model's file doesn't fit what it is used for (Go's
    /// `runtime.ErrBadWeights`).
    Weights(String),
    /// Whoever watches the run stopped it.
    Stopped,
    /// Anything else, such as a fit that failed.
    Other(String),
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

/// Fails with [`Error::Table`], saying this.
pub(crate) fn bad_table<T>(message: impl Into<String>) -> Result<T> {
    Err(Error::Table(message.into()))
}

impl fmt::Display for Error {
    /// Writes the error as the Go server does.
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
            mimir_arch::Error::Weights(m) => Error::Weights(m),
            e => Error::Other(e.to_string()),
        }
    }
}

impl From<ferrostat::StatError> for Error {
    fn from(e: ferrostat::StatError) -> Error {
        Error::Other(e.to_string())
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
