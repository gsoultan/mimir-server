// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What can go wrong with work handed to a worker, in the words the workers of every version use.

use std::fmt;
use std::time::Duration;

use crate::memguard::format;

/// Why a worker's work has no result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// The worker went away while it had the task. A training run that
    /// loses its worker goes back in the queue.
    LinkLost,
    /// In a group, the member that went away.
    MemberLost(String),
    /// The console let the worker go itself: it was deleted, its machine is
    /// being removed, or the console is stopping. A training run goes back
    /// in the queue, and that isn't its fault.
    LetGo,
    /// The rented machine was up for as long as it may be, this long, before
    /// a training run that had it for most of that time was done. On another
    /// machine it would get no further.
    OutOfHours(Duration),
    /// What the worker said went wrong.
    Failed(String),
    /// The worker named is short of memory; the work can be done later.
    LowMemory(String),
    /// The server hasn't the memory free that sending it takes, this many
    /// bytes. It can be done later.
    NoRoom(u64),
    /// Sending it takes `need` bytes of the server's memory, more than the
    /// `most` it could ever spare.
    OverBudget { need: u64, most: u64 },
    /// Enough workers for the group are connected, but not free yet.
    WaitForWorkers,
    /// The model's weights couldn't be read here.
    Weights(String),
    /// The caller stopped it.
    Stopped,
    /// The caller's time ran out.
    TimedOut,
    /// None of the workers that read the database is there.
    NoReader,
    /// The workers that read the database kept dropping.
    ReadersDropped,
    /// The worker took longer than this to read.
    ReadTooLong(Duration),
    /// The database query or connection is at fault, which a person can
    /// fix: without its "dbsource: bad query: ".
    BadQuery(String),
    /// The worker's answer to a read made no sense.
    BadReply(String),
}

/// Go's `time.Duration` for the whole minutes and seconds used here.
fn go_duration(d: Duration) -> String {
    let (m, s) = (d.as_secs() / 60, d.as_secs() % 60);
    match (m, d.subsec_millis()) {
        (0, 0) => format!("{s}s"),
        (0, ms) if s == 0 => format!("{ms}ms"),
        (0, _) => format!("{}s", d.as_secs_f64()),
        _ => format!("{m}m{s}s"),
    }
}

/// A number of bytes for people.
pub(crate) fn size(bytes: u64) -> String {
    format(i64::try_from(bytes).unwrap_or(i64::MAX))
}

/// What starts Go's `dbsource.ErrBadQuery`.
const BAD_QUERY: &str = "dbsource: bad query";

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::LinkLost => f.write_str("the worker disconnected"),
            Error::MemberLost(name) => write!(f, "the worker disconnected: {name}"),
            Error::LetGo => f.write_str("the console let the worker go"),
            Error::OutOfHours(limit) => write!(f, "the rented machine reached its limit of {} hours before the run was done", limit.as_secs() / 3600),
            Error::Failed(why) => write!(f, "cluster: the worker couldn't do it: {why}"),
            Error::LowMemory(name) => write!(f, "memory is running low on {name}"),
            Error::NoRoom(need) => write!(f, "sending it takes about {} of the server's memory, which isn't free now", size(*need)),
            Error::OverBudget { need, most } => write!(f, "sending it takes about {} of the server's memory, which can spare {} at most", size(*need), size(*most)),
            Error::WaitForWorkers => f.write_str("waiting for the workers this run is split between to be free"),
            Error::Weights(why) => f.write_str(why),
            Error::Stopped => f.write_str("context canceled"),
            Error::TimedOut => f.write_str("context deadline exceeded"),
            Error::NoReader => write!(f, "{BAD_QUERY}: none of the workers that read this database is connected with reading turned on. Start one of them, or turn on Read databases on its page under Settings → Workers"),
            Error::ReadersDropped => write!(f, "{BAD_QUERY}: the workers that read this database kept dropping. Check their network under Settings → Workers"),
            Error::ReadTooLong(limit) => write!(f, "{BAD_QUERY}: the worker took longer than {} to read", go_duration(*limit)),
            Error::BadQuery(why) => write!(f, "{BAD_QUERY}: {why}"),
            Error::BadReply(why) => write!(f, "cluster: {why}"),
        }
    }
}

impl std::error::Error for Error {}

impl Error {
    /// A [`Error::BadQuery`] from a worker's words, which may already
    /// start with its prefix, more than once.
    pub(crate) fn bad_query(message: &str) -> Error {
        let mut rest = message;
        while let Some(cut) = rest
            .strip_prefix(BAD_QUERY)
            .and_then(|r| r.strip_prefix(": "))
        {
            rest = cut;
        }
        Error::BadQuery(rest.to_owned())
    }

    /// Whether a person can fix it by changing the query or connection.
    pub fn is_bad_query(&self) -> bool {
        matches!(
            self,
            Error::BadQuery(_) | Error::NoReader | Error::ReadersDropped | Error::ReadTooLong(_)
        )
    }

    /// Whether the worker went away, so that the work may be handed to
    /// another.
    pub fn is_lost(&self) -> bool {
        matches!(self, Error::LinkLost | Error::MemberLost(_) | Error::LetGo)
    }
}

/// An [`Error`] and the worker it happened on, empty when none had taken
/// the work yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failed {
    pub worker: String,
    pub error: Error,
}

impl fmt::Display for Failed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.error.fmt(f)
    }
}

impl std::error::Error for Failed {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_are_go_s() {
        assert_eq!(
            Error::bad_query("dbsource: bad query: dbsource: bad query: no such table").to_string(),
            "dbsource: bad query: no such table"
        );
        assert_eq!(
            Error::ReadTooLong(Duration::from_secs(360)).to_string(),
            "dbsource: bad query: the worker took longer than 6m0s to read"
        );
        assert_eq!(
            Error::ReadTooLong(Duration::from_millis(100)).to_string(),
            "dbsource: bad query: the worker took longer than 100ms to read"
        );
        assert_eq!(
            Error::NoRoom(3 << 29).to_string(),
            "sending it takes about 1.5 GiB of the server's memory, which isn't free now"
        );
        let (need, most) = (3 << 29, 1 << 30);
        assert_eq!(
            Error::OverBudget { need, most }.to_string(),
            "sending it takes about 1.5 GiB of the server's memory, which can spare 1.0 GiB at most"
        );
        assert!(Error::NoReader.is_bad_query());
        assert!(Error::MemberLost("w".into()).is_lost());
        assert!(Error::LetGo.is_lost());
        // Another worker wouldn't do better.
        let hours = Error::OutOfHours(Duration::from_secs(4 * 3600));
        assert!(!hours.is_lost());
        assert_eq!(
            hours.to_string(),
            "the rented machine reached its limit of 4 hours before the run was done"
        );
    }
}
