// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Files and long work, kept from holding up the other calls. A core
//! answers many calls at once on one thread, so nothing on it may wait for
//! a disk or work through a big table: files are read by the kernel while
//! the core goes on, and work on more than [`SMALL`] bytes is done on
//! another thread.

use std::io;
use std::path::{Path, PathBuf};

use mimir_os::cpus;

/// The most bytes worked through on the core itself: a fraction of a
/// millisecond, about what handing the work over and back costs others.
pub const SMALL: usize = 64 << 10;

/// Reads a file whole.
pub async fn read(path: impl AsRef<Path>) -> io::Result<Vec<u8>> {
    kinetio::fs::read(path).await
}

/// At most the first `most` bytes of a file.
pub async fn start(path: impl AsRef<Path>, most: usize) -> io::Result<Vec<u8>> {
    let file = kinetio::fs::File::open(path).await?;
    let mut out = Vec::new();
    while out.len() < most {
        let pos = u64::try_from(out.len()).unwrap_or(u64::MAX);
        let (n, piece) = file
            .read_at(Vec::with_capacity(most - out.len()), pos)
            .await;
        if n? == 0 {
            break;
        }
        out.extend_from_slice(&piece);
    }
    Ok(out)
}

/// A table's CSV, else a photo ZIP.
pub async fn dataset(data: &str, id: &str) -> io::Result<Vec<u8>> {
    let dir = Path::new(data).join("datasets");
    match read(dir.join(format!("{id}.csv"))).await {
        Ok(b) => Ok(b),
        Err(_) => read(dir.join(format!("{id}.zip"))).await,
    }
}

/// Does `work` on `size` bytes, aside when that would hold up the core.
pub async fn work<T: Send + 'static>(size: usize, work: impl FnOnce() -> T + Send + 'static) -> T {
    if size <= SMALL {
        work()
    } else {
        aside(work).await
    }
}

/// Does `work` on another thread, such as writing a file to the disk for
/// good.
pub async fn aside<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> T {
    cpus::aside(work).await
}

/// Frees `what` on another thread. A million small pieces take tens of
/// milliseconds, so a core that lets go of a whole table or index shouldn't do
/// it by itself.
pub fn let_go<T: Send + 'static>(what: T) {
    drop(cpus::aside(move || drop(what)));
}

/// `b` and a copy of it.
pub async fn twice(b: Vec<u8>) -> (Vec<u8>, Vec<u8>) {
    work(b.len(), move || (b.clone(), b)).await
}

/// Deletes files, and folders with all they hold, on another thread: the
/// disk takes its time over a big one. One that is gone already is fine.
pub async fn remove(all: impl IntoIterator<Item = PathBuf>) -> io::Result<()> {
    let all: Vec<PathBuf> = all.into_iter().collect();
    aside(move || all.iter().try_for_each(|path| remove_one(path))).await
}

fn remove_one(path: &Path) -> io::Result<()> {
    let done = std::fs::symlink_metadata(path).and_then(|m| {
        if m.is_dir() {
            std::fs::remove_dir_all(path)
        } else {
            std::fs::remove_file(path)
        }
    });
    done.or_else(|e| match e.kind() {
        io::ErrorKind::NotFound => Ok(()),
        _ => Err(e),
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn big_work_leaves_the_core() {
        kinetio::block_on(async {
            let here = std::thread::current().id();
            let at = || std::thread::current().id();
            assert_eq!(work(SMALL, at).await, here);
            assert_ne!(work(SMALL + 1, at).await, here);
        });
    }

    #[test]
    fn reads_a_table_or_a_zip() {
        let dir = std::env::temp_dir().join(format!("mimir-files-{}", std::process::id()));
        let data = dir.to_str().unwrap().to_owned();
        std::fs::create_dir_all(dir.join("datasets")).unwrap();
        std::fs::write(dir.join("datasets/a.csv"), "table").unwrap();
        std::fs::write(dir.join("datasets/b.zip"), "photos").unwrap();
        kinetio::block_on(async {
            assert_eq!(dataset(&data, "a").await.unwrap(), b"table");
            assert_eq!(dataset(&data, "b").await.unwrap(), b"photos");
            let gone = dataset(&data, "c").await.unwrap_err();
            assert_eq!(gone.kind(), io::ErrorKind::NotFound);
            // A file, one that isn't there and a folder with a file in it.
            let all = ["datasets/a.csv", "datasets/a.zip", "datasets", "gone/a"];
            remove(all.map(|p| dir.join(p))).await.unwrap();
            assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
            // What is in the way is said.
            #[cfg(unix)]
            {
                std::fs::write(dir.join("a"), "").unwrap();
                assert!(remove([dir.join("a/b")]).await.is_err());
            }
        });
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
