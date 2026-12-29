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
use std::path::Path;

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

/// Go's `ReadDataset`: a table's CSV, else a photo ZIP.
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
    kinetio::spawn_blocking(work).await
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
        });
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
