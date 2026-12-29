// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! How many times the server went down while it read a document. The number
//! is kept in a small file beside the document's own, `<document>.tries`,
//! which is written before it is read and deleted after.
//!
//! A document that brings the server down would do so again at every start.
//! It is read once more, since something else may have been the reason, and
//! then left out.

use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use super::store::{document_dir, missing_is_fine};
use crate::datasets::fixes::write_file_atomic;
use crate::files::{self, aside};
use crate::log;

/// How many times the server may go down with a document.
pub const MOST: u32 = 2;

/// Said of a document it went down with so often.
pub const LEFT_OUT: &str = "The server stopped twice while reading it. Make it smaller or save it in another format, then add it again.";

/// The most bytes read of a number.
const DIGITS: usize = 10;

/// Where a document's number is kept.
pub fn path(data: &str, collection: &str, id: &str) -> PathBuf {
    document_dir(data, collection).join(format!("{id}.tries"))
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

/// Counts one more, before the document is read. When that can't be written
/// down, as on a full disk, it is read all the same. There is no folder to
/// write it in when its collection was deleted just now.
pub async fn begin(at: PathBuf) {
    let n = so_far(&at).await.saturating_add(1);
    let kept = move || write_file_atomic(&at, n.to_string().as_bytes());
    warn_of(aside(move || missing_is_fine(kept())).await);
}

/// Forgets them all: the server is still there after reading the document,
/// or was stopped the normal way.
pub async fn end(at: PathBuf) {
    warn_of(aside(move || missing_is_fine(std::fs::remove_file(at))).await);
}

fn warn_of(done: std::io::Result<()>) {
    if let Err(e) = done {
        log::warn("documents: tries", &[("error", e.to_string().into())]);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn each_try_counts_until_one_ends() {
        let data = std::env::temp_dir().join(format!("mimir-tries-{}", std::process::id()));
        let at = path(data.to_str().unwrap(), "c", "d");
        std::fs::create_dir_all(at.parent().unwrap()).unwrap();
        kinetio::block_on(async {
            assert_eq!(so_far(&at).await, 0);
            for n in 1..=3 {
                begin(at.clone()).await;
                assert_eq!(so_far(&at).await, n);
            }
            end(at.clone()).await;
            assert_eq!(so_far(&at).await, 0);
            end(at.clone()).await;
            // Whatever it says, there was a try.
            for odd in ["", "x", "-1", "99999999999"] {
                std::fs::write(&at, odd).unwrap();
                assert_eq!(so_far(&at).await, 1, "{odd}");
            }
            // A collection may be deleted meanwhile.
            std::fs::remove_dir_all(&data).unwrap();
            begin(at.clone()).await;
            end(at.clone()).await;
            assert_eq!(so_far(&at).await, 0);
        });
        assert!(!data.exists());
    }
}
