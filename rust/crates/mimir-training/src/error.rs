// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What can go wrong while teaching, kept apart by what the queue of jobs
//! does about it.

use std::fmt;

/// An error of this crate.
#[derive(Clone, Debug, PartialEq)]
pub enum Error {
    /// What was uploaded can't be learned from. The message is for the person
    /// who uploaded it.
    Table(String),
    /// The kind of model with this title can't be studied.
    NoStudy(String),
    /// Whoever watches the run stopped it.
    Stopped,
    /// The run took longer than it was given.
    TimedOut,
    /// A person stopped the job.
    Cancelled,
    /// The run was stopped, here or on a worker, to keep the process within
    /// its memory. It can run again later.
    LowMemory(String),
    /// The run could only be taught here, where memory is short now.
    HeldBack,
    /// There is no memory now to send the run to a worker, which takes this
    /// much.
    NoRoom(String),
    /// Nobody can run the job now.
    NoWorker,
    /// The worker teaching a run went away.
    WorkerLost(String),
    /// The server let the worker teaching a run go itself, as when a person
    /// removed it. That isn't the run's fault.
    LetGo,
    /// The rented machine teaching a run was up for as long as it may be,
    /// this many hours, before the run was done.
    OutOfHours(u64),
    /// Too few of the workers a run is split between are free.
    WaitForWorkers,
    /// A job, model, dataset or file that is gone.
    NotFound,
    /// The run broke in a way it never should.
    Broke(String),
    /// Anything else, such as a fit that failed.
    Other(String),
}

pub type Result<T> = std::result::Result<T, Error>;

impl Error {
    /// An error that says only this.
    pub fn other(message: impl Into<String>) -> Error {
        Error::Other(message.into())
    }

    /// An error about what was uploaded, for the person who did.
    pub fn table(message: impl Into<String>) -> Error {
        Error::Table(message.into())
    }

    /// The same error with what was being done put before it; what kind of
    /// error it is stays.
    pub fn during(self, what: &str) -> Error {
        match self {
            Error::Other(m) => Error::Other(format!("{what}: {m}")),
            Error::NotFound => Error::Other(format!("{what}: {self}")),
            e => e,
        }
    }
}

impl fmt::Display for Error {
    /// Writes the error.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let with = |f: &mut fmt::Formatter<'_>, what: &str, more: &str| {
            if more.is_empty() {
                f.write_str(what)
            } else {
                write!(f, "{what}: {more}")
            }
        };
        match self {
            Error::Table(m) => with(f, "training: bad table", m),
            Error::NoStudy(m) => with(f, "training: this kind of model can't be studied", m),
            Error::Stopped => f.write_str("context canceled"),
            Error::TimedOut => f.write_str("context deadline exceeded"),
            Error::Cancelled => f.write_str("training: cancelled"),
            Error::LowMemory(m) => with(f, "memory is running low", m),
            Error::HeldBack => f.write_str("training: memory is short; waiting to train here"),
            Error::NoRoom(need) => write!(
                f,
                "sending it to a worker takes about {need} of the server's memory, which isn't free now"
            ),
            Error::NoWorker => {
                f.write_str("no worker is connected that can train this kind of model")
            }
            Error::WorkerLost(m) => with(f, "the worker disconnected", m),
            Error::LetGo => f.write_str("the server let the worker go"),
            Error::OutOfHours(hours) => write!(
                f,
                "the rented machine reached its limit of {hours} hours before the run was done"
            ),
            Error::WaitForWorkers => {
                f.write_str("waiting for the workers this run is split between to be free")
            }
            Error::NotFound => f.write_str("store: model not found"),
            Error::Broke(m) => with(f, "internal error", m),
            Error::Other(m) => f.write_str(m),
        }
    }
}

impl std::error::Error for Error {}

impl From<mimir_arch::Error> for Error {
    fn from(e: mimir_arch::Error) -> Error {
        match e {
            mimir_arch::Error::Stopped => Error::Stopped,
            e => Error::Other(e.to_string()),
        }
    }
}

impl From<ferrostat::StatError> for Error {
    fn from(e: ferrostat::StatError) -> Error {
        match e {
            ferrostat::StatError::Stopped => Error::Stopped,
            e => Error::Other(e.to_string()),
        }
    }
}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Error {
        Error::Other(e.to_string())
    }
}
