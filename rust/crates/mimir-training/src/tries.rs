// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! How many times the server went down during a run. The number is kept in a
//! small file in the run's folder, written before the run starts and deleted
//! once it is over, however it ended.
//!
//! A run that brings the server down, by needing far more memory than there
//! is, would do so again at every start, and nobody could use the server any
//! more. It is run once more, since something else may have been the reason,
//! and then fails.
//!
//! Only what a run does here is counted. While it waits for its turn, or a
//! worker teaches it, something else brings the server down, and it would be
//! failed for what another run did.

use std::fs::File;
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};

/// How many times the server may go down during a run.
pub const MAX_SERVER_STOPS: u32 = 2;

/// The file in a run's folder.
const FILE: &str = "tries";

/// The most bytes read of it.
const LENGTH: u64 = 64;

/// One try of a run, which is over when this is dropped.
#[derive(Debug)]
pub(crate) struct Try {
    /// None when nothing is counted.
    at: Option<PathBuf>,
    /// How many there were before it, and how many epochs the run had behind
    /// it when it began.
    before: u32,
    epochs: usize,
}

impl Try {
    /// Counts one more try of a run that keeps its files in this folder and
    /// has these many epochs behind it. None when the server went down in too
    /// many of those before.
    ///
    /// A run that got further than where the last try began is counted anew:
    /// it comes to its end some day, and a long one lives through more than
    /// one power cut. Without a folder nothing is counted, and what can't be
    /// written down, as on a full disk, is not held against the run.
    pub(crate) fn begin(folder: Option<&Path>, epochs: usize) -> Option<Try> {
        let at = folder.map(|f| f.join(FILE));
        let before = at.as_deref().map_or(0, |at| so_far(at, epochs));
        // Dropped on the way out, this one forgets them: whoever has the run
        // start again after it failed wants it tried.
        let tried = Try { at, before, epochs };
        if before >= MAX_SERVER_STOPS {
            return None;
        }
        tried.go_on();
        Some(tried)
    }

    /// Leaves this one out for as long as the run only waits: for its turn,
    /// or for the worker that teaches it.
    pub(crate) fn rest(&self) {
        self.note(self.before);
    }

    /// Counts it, from the start and again after a rest.
    pub(crate) fn go_on(&self) {
        self.note(self.before + 1);
    }

    /// Not waited for until it is on the disk: that would only be lost when
    /// the power goes, which is no fault of the run.
    fn note(&self, tries: u32) {
        let Some(at) = &self.at else { return };
        let _ = match tries {
            0 => std::fs::remove_file(at),
            n => std::fs::write(at, format!("{n} {}", self.epochs)),
        };
    }
}

impl Drop for Try {
    fn drop(&mut self) {
        self.note(0);
    }
}

/// How many tries the file counts since the run last got further: 0 without
/// one, and 1 when it can't be made out.
fn so_far(at: &Path, epochs: usize) -> u32 {
    let mut text = String::new();
    let read = File::open(at).and_then(|f| f.take(LENGTH).read_to_string(&mut text));
    match read {
        Err(e) if e.kind() == ErrorKind::NotFound => return 0,
        Err(_) => return 1,
        Ok(_) => {}
    }
    let mut parts = text.split(' ');
    let tries = parts.next().and_then(|n| n.parse().ok());
    let began = parts.next().and_then(|n| n.parse().ok());
    match (tries, began) {
        (Some(_), Some(began)) if epochs > began => 0,
        (Some(tries), Some(_)) => tries,
        _ => 1,
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn tries_count_until_one_is_over_or_got_further() {
        let folder = std::env::temp_dir().join(format!("mimir-tries-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        // The server goes down with each of these: they are never dropped.
        let goes_down = |epochs| Try::begin(Some(&folder), epochs).map(std::mem::forget);
        let noted = || std::fs::read_to_string(folder.join(FILE)).ok();

        assert!(goes_down(0).is_some());
        assert_eq!(noted().as_deref(), Some("1 0"));
        assert!(goes_down(0).is_some());
        assert_eq!(noted().as_deref(), Some("2 0"));
        assert!(goes_down(0).is_none());
        // It was told so, and is tried again when somebody asks.
        assert_eq!(noted(), None);

        // One that moves on is never given up, one that no longer does is.
        for epochs in 0..5 {
            assert!(goes_down(epochs).is_some());
            assert_eq!(noted().unwrap(), format!("1 {epochs}"));
        }
        assert!(goes_down(4).is_some());
        assert!(goes_down(4).is_none());

        drop(Try::begin(Some(&folder), 0).unwrap());
        assert_eq!(noted(), None);

        // What happens while it waits says nothing about it.
        for before in [None, Some("1 3")] {
            if let Some(before) = before {
                std::fs::write(folder.join(FILE), before).unwrap();
            }
            let tried = Try::begin(Some(&folder), 3).unwrap();
            let counted = noted();
            tried.rest();
            assert_eq!(noted().as_deref(), before);
            tried.go_on();
            assert_eq!(noted(), counted);
            drop(tried);
            assert_eq!(noted(), None);
        }
        // Whatever it says, there was a try.
        for odd in ["", "x", "1", "-1 0", "99999999999 0", "1  0"] {
            std::fs::write(folder.join(FILE), odd).unwrap();
            assert_eq!(so_far(&folder.join(FILE), 9), 1, "{odd:?}");
        }
        std::fs::remove_dir_all(&folder).unwrap();
        // A run is not held up by a folder that is gone, or by having none.
        assert!(Try::begin(Some(&folder), 0).is_some());
        assert!(Try::begin(None, 0).is_some());
        assert!(!folder.exists());
    }
}
