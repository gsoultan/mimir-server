// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What can go wrong while a model is loaded, asked or converted.
//!
//! The texts are those of the versions before, which people and programs have come to know. The kinds are what the server answers by: a question the model
//! can't read is the caller's to mend, a model that takes too much memory
//! is the owner's, and the rest is the server's.

use std::fmt;

use ferrostat::StatError;

/// An error of this crate. It is cheap enough to copy to everyone who
/// waited for the same load or batch.
#[derive(Clone, Debug, PartialEq)]
pub enum Error {
    /// The question doesn't fit the model. The text is for the person who
    /// asked; see [`Error::reason`].
    BadInput(String),
    /// A prompt longer than the model reads, which is a question that doesn't
    /// fit too.
    TooLong { tokens: usize, max: usize },
    /// One so much longer that its tokens weren't counted.
    FarTooLong { max: usize },
    /// A file that doesn't hold the model it should.
    BadWeights(String),
    /// The work would take more memory than the compute budget; see
    /// [`crate::set_compute_budget`]. The text says more, or is empty.
    MemoryBudget(String),
    /// Work refused because the machine is short of memory. The text is the
    /// rest of the sentence, such as " (7.1 GiB of 8.0 GiB in use)", or empty.
    LowMemory(String),
    /// The caller stopped waiting.
    Cancelled,
    /// The time the caller gave ran out.
    DeadlineExceeded,
    /// Code panicked while doing `what`. The panic ended only that piece of
    /// work.
    Panicked { what: String, message: String },
    /// A run of model `model` failed.
    Run { model: String, cause: Box<Error> },
    /// A file that is not a model the server converts. The text is for the
    /// person who uploaded it.
    Unsupported(String),
    /// Anything else, such as a file that can't be read.
    Other(String),
}

pub type Result<T> = std::result::Result<T, Error>;

impl Error {
    /// The error under those that only say where it happened.
    pub fn root(&self) -> &Error {
        match self {
            Error::Run { cause, .. } => cause.root(),
            e => e,
        }
    }

    /// Whether the question was at fault, not the model or the server.
    pub fn is_bad_input(&self) -> bool {
        matches!(
            self.root(),
            Error::BadInput(_) | Error::TooLong { .. } | Error::FarTooLong { .. }
        )
    }

    /// Whether the caller went away or ran out of time.
    pub fn is_cancelled(&self) -> bool {
        matches!(self.root(), Error::Cancelled | Error::DeadlineExceeded)
    }

    /// Whether the model needs more memory than it may have.
    pub fn is_too_big(&self) -> bool {
        matches!(self.root(), Error::MemoryBudget(_))
    }

    /// What is wrong, without what kind of error it is: the sentence a
    /// person is shown.
    pub fn reason(&self) -> String {
        match self.root() {
            Error::BadInput(m) | Error::BadWeights(m) | Error::Unsupported(m) | Error::Other(m) => {
                m.clone()
            }
            Error::TooLong { tokens, max } => {
                format!("the prompt is {tokens} tokens; this model reads at most {max}")
            }
            Error::FarTooLong { max } => {
                format!("the prompt is far too long; this model reads at most {max} tokens")
            }
            e => e.to_string(),
        }
    }

    /// The same error about a file that was read, unless it is about
    /// memory or a caller who left.
    pub(crate) fn of_weights(self) -> Error {
        match self {
            Error::Other(m) | Error::BadInput(m) => Error::BadWeights(m),
            e => e,
        }
    }
}

impl fmt::Display for Error {
    /// Writes the error.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::BadInput(_) | Error::TooLong { .. } | Error::FarTooLong { .. } => {
                let reason = self.reason();
                write!(f, "runtime: input does not fit the model: {reason}")
            }
            Error::BadWeights(m) => {
                write!(f, "runtime: weights do not fit the architecture: {m}")
            }
            Error::MemoryBudget(m) if m.is_empty() => f.write_str("memory budget exceeded"),
            Error::MemoryBudget(m) => write!(f, "memory budget exceeded: {m}"),
            Error::LowMemory(m) => write!(f, "memory is running low{m}"),
            Error::Cancelled => f.write_str("context canceled"),
            Error::DeadlineExceeded => f.write_str("context deadline exceeded"),
            Error::Panicked { what, message } => write!(f, "internal error in {what}: {message}"),
            Error::Run { model, cause } => write!(f, "runtime: run model {model}: {cause}"),
            Error::Unsupported(m) => write!(f, "convert: unsupported model: {m}"),
            Error::Other(m) => f.write_str(m),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Run { cause, .. } => Some(cause),
            _ => None,
        }
    }
}

/// What ferrostat's engine says of a run past its memory limit, for which
/// it has no kind of its own.
const OVER_LIMIT: &str = "the memory limit of the engine is reached";

impl From<StatError> for Error {
    fn from(e: StatError) -> Error {
        match e {
            StatError::MemoryBudget | StatError::InvalidParameter(OVER_LIMIT) => {
                Error::MemoryBudget(String::new())
            }
            e => Error::Other(e.to_string()),
        }
    }
}

impl From<mim::Error> for Error {
    fn from(e: mim::Error) -> Error {
        match e.code() {
            mim::Code::OverBudget => Error::MemoryBudget(e.to_string()),
            mim::Code::Stopped => Error::Cancelled,
            _ => Error::Other(e.to_string()),
        }
    }
}

impl From<mimir_arch::Error> for Error {
    fn from(e: mimir_arch::Error) -> Error {
        match e {
            mimir_arch::Error::Weights(m) => Error::BadWeights(m),
            mimir_arch::Error::Input(m) => Error::BadInput(m),
            mimir_arch::Error::Stopped => Error::Cancelled,
            e => Error::Other(e.to_string()),
        }
    }
}

/// The error for a question the model can't read.
pub(crate) fn bad_input<T>(m: impl Into<String>) -> Result<T> {
    Err(Error::BadInput(m.into()))
}

/// The error for a file that doesn't hold what it should.
pub(crate) fn bad_weights<T>(m: impl fmt::Display) -> Result<T> {
    Err(Error::BadWeights(m.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_read() {
        let long = Error::TooLong { tokens: 9, max: 4 };
        let text = "the prompt is 9 tokens; this model reads at most 4";
        let whole = format!("runtime: input does not fit the model: {text}");
        assert_eq!((long.to_string(), long.reason()), (whole, text.into()));
        let run = Error::Run {
            model: "m".into(),
            cause: Box::new(long),
        };
        assert!(run.is_bad_input() && !run.is_too_big());
        assert_eq!(run.reason(), text);
        assert!(run
            .to_string()
            .starts_with("runtime: run model m: runtime: input"));
        let far = Error::FarTooLong { max: 4 };
        assert!(far.is_bad_input());
        assert_eq!(
            far.reason(),
            "the prompt is far too long; this model reads at most 4 tokens"
        );
        let low = Error::LowMemory(" (1 B of 2 B in use)".into());
        assert_eq!(low.to_string(), "memory is running low (1 B of 2 B in use)");
    }
}
