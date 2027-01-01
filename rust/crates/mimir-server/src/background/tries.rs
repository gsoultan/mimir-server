// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! How many times the server went down during a piece of work: a scoring, a
//! visit plan, the run of a solution, a document being read. The number is
//! kept in a small file beside the work's own, which is written before the
//! work starts and deleted once it is over, however it ended.
//!
//! What brings the server down, by needing far more memory than there is,
//! would do so again at every start, and nobody could use the server any
//! more. It is tried again, since something else may have been the reason,
//! and then left alone.

use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use mimir_training::runner::MAX_SERVER_STOPS;

use crate::datasets::fixes::write_file_atomic;
use crate::files::{self, aside};
use crate::log;

/// How many times the server may go down with a piece of work: once more than
/// with a training run. All of it starts again together, so what only ran
/// beside a run that needs too much would be given up with it. The run goes
/// first, and the rest is done without it.
pub const MOST: u32 = MAX_SERVER_STOPS + 1;

/// Said of work it went down with so often.
const TOO_OFTEN: &str = "The server stopped three times during this, so it wasn't tried again. It may need more memory than there is: try it with fewer rows. If something else stopped the server, run it again.";

/// The most bytes read of a number.
const DIGITS: usize = 10;

/// Counts one more try, before the work starts. The error, for people, says
/// that there were too many before it: those are forgotten with [`end`], so
/// that who runs the work again has it tried.
///
/// It is quick, and isn't to be cut short when it is time to stop: another
/// thread would still write the number down, after [`end`] forgot it.
pub async fn another(at: &Path) -> Result<(), String> {
    if so_far(at).await >= MOST {
        return Err(TOO_OFTEN.to_owned());
    }
    if let Some(folder) = at.parent().map(Path::to_owned) {
        warn_of(aside(move || std::fs::create_dir_all(folder)).await);
    }
    begin(at.to_owned()).await;
    Ok(())
}

/// The number kept at a path: 0 without one, 1 when it can't be made out.
pub async fn so_far(at: &Path) -> u32 {
    match files::start(at, DIGITS).await {
        Ok(b) => {
            let n = std::str::from_utf8(&b).ok().and_then(|n| n.parse().ok());
            n.unwrap_or(1)
        }
        Err(e) if e.kind() == ErrorKind::NotFound => 0,
        Err(_) => 1,
    }
}

/// Counts one more, and gives how many there were before. When that can't be
/// written down, as on a full disk, the work is done all the same.
pub async fn begin(at: PathBuf) -> u32 {
    let before = so_far(&at).await;
    note(at, before.saturating_add(1)).await;
    before
}

/// Takes the last one back, so that there are as many as `before`: the work
/// has to wait for something, which says nothing about it.
pub async fn take_back(at: PathBuf, before: u32) {
    match before {
        0 => end(at).await,
        n => note(at, n).await,
    }
}

/// Writes the number down. Nothing is written without the folder, which goes
/// with what the work was for.
async fn note(at: PathBuf, n: u32) {
    warn_of(aside(move || write_file_atomic(&at, n.to_string().as_bytes())).await);
}

/// Forgets them all: the server is still there after the work, or was
/// stopped the normal way.
pub async fn end(at: PathBuf) {
    warn_of(files::remove([at]).await);
}

fn warn_of(done: std::io::Result<()>) {
    match done {
        Err(e) if e.kind() != ErrorKind::NotFound => {
            log::warn("background: tries", &[("error", e.to_string().into())]);
        }
        _ => {}
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn each_try_counts_until_one_ends() {
        let data = std::env::temp_dir().join(format!("mimir-tries-{}", std::process::id()));
        let at = data.join("scorings").join("s.tries");
        kinetio::block_on(async {
            assert_eq!(so_far(&at).await, 0);
            // The folder comes with the first of them.
            for n in 1..=MOST {
                assert_eq!(another(&at).await, Ok(()));
                assert_eq!(so_far(&at).await, n);
            }
            assert_eq!(another(&at).await, Err(TOO_OFTEN.to_owned()));
            // One that says nothing about the work doesn't count, and those
            // before it stay.
            assert_eq!(begin(at.clone()).await, MOST);
            assert_eq!(so_far(&at).await, MOST + 1);
            take_back(at.clone(), MOST).await;
            assert_eq!(so_far(&at).await, MOST);
            end(at.clone()).await;
            assert_eq!(so_far(&at).await, 0);
            let before = begin(at.clone()).await;
            take_back(at.clone(), before).await;
            assert!(!at.exists());
            end(at.clone()).await;
            assert_eq!(another(&at).await, Ok(()));
            // Whatever it says, there was a try.
            for odd in ["", "x", "-1", "99999999999"] {
                std::fs::write(&at, odd).unwrap();
                assert_eq!(so_far(&at).await, 1, "{odd}");
            }
            // What it belongs to may be deleted meanwhile.
            std::fs::remove_dir_all(&data).unwrap();
            begin(at.clone()).await;
            end(at.clone()).await;
            assert_eq!(so_far(&at).await, 0);
        });
        assert!(!data.exists());
    }
}
