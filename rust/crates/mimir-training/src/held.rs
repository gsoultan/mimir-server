// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The file a run learns from and the photos and sounds in it: held in memory,
//! or read from the disk as they are needed.

use std::collections::hash_map::RandomState;
use std::fs::File;
use std::hash::BuildHasher;
use std::io::{self, BufWriter, Write};
use std::ops::Deref;
use std::path::{Path, PathBuf};

use mimir_os::{files, machine};
use mimir_runtime::{mapped, open_weights, Map};

/// A file's bytes, and what they take in memory. A large file on the disk takes
/// none: its pages are read as they are used, and the system takes them back
/// when memory runs short.
#[derive(Clone, Debug)]
pub struct Held {
    bytes: Map,
    memory: usize,
}

impl Held {
    /// The file at `path`, which nobody may write to while it is used here
    /// (see [`open_weights`]).
    pub fn open(path: &Path) -> io::Result<Held> {
        // Says that there is none in the words of the system.
        let size = std::fs::metadata(path)?.len();
        let bytes = open_weights(path).map_err(io::Error::other)?;
        let memory = memory_of(size);
        Ok(Held { bytes, memory })
    }

    /// How many bytes it takes in memory.
    pub fn memory(&self) -> usize {
        self.memory
    }
}

/// How many bytes a file of `size` takes in memory once it is open.
pub fn memory_of(size: u64) -> usize {
    match mapped(size) {
        true => 0,
        false => usize::try_from(size).unwrap_or(usize::MAX),
    }
}

/// Whether so many bytes can be read from the disk `folder` is on in place of
/// memory: half of what is free there stays so.
pub(crate) fn fits_on(folder: &Path, bytes: usize) -> bool {
    let (bytes, disk) = (bytes as u64, machine::disk(folder));
    mapped(bytes) && disk.is_some_and(|disk| bytes <= disk.free / 2)
}

/// Bytes that are put one after the other, in memory or in a file on the disk.
#[derive(Debug)]
pub(crate) enum Filling {
    Memory(Vec<u8>),
    Disk(BufWriter<File>, Gone),
}

impl Default for Filling {
    fn default() -> Filling {
        Filling::Memory(Vec::new())
    }
}

impl Filling {
    /// In a new file in `folder`.
    pub fn on(folder: &Path) -> io::Result<Filling> {
        // Several servers may have one folder. What one that was killed leaves
        // is cleared away by this name, as an upload that was never finished.
        let name = RandomState::new().hash_one("dots");
        let path = folder.join(format!(".upload-dots-{name:016x}"));
        let file = files::new_private(&path)?;
        Ok(Filling::Disk(
            BufWriter::with_capacity(1 << 20, file),
            Gone(path),
        ))
    }

    pub fn add(&mut self, more: &[u8]) -> io::Result<()> {
        match self {
            Filling::Memory(all) => all.extend_from_slice(more),
            Filling::Disk(file, _) => file.write_all(more)?,
        }
        Ok(())
    }

    /// All of them. A file has no name any more by then, so that the system
    /// takes it back once it isn't used, whatever becomes of this program.
    pub fn done(self) -> io::Result<Held> {
        match self {
            Filling::Memory(all) => Ok(Held::from(all)),
            Filling::Disk(mut file, named) => {
                file.flush()?;
                drop(file);
                Held::open(&named.0)
            }
        }
    }
}

/// A file that is removed once this goes.
#[derive(Debug)]
pub(crate) struct Gone(PathBuf);

impl Drop for Gone {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

impl Deref for Held {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        self.bytes.bytes()
    }
}

impl From<Vec<u8>> for Held {
    fn from(b: Vec<u8>) -> Held {
        Held {
            memory: b.len(),
            bytes: Map::keep(b),
        }
    }
}

/// A table as it is written down.
impl From<String> for Held {
    fn from(s: String) -> Held {
        Held::from(s.into_bytes())
    }
}

impl Default for Held {
    fn default() -> Held {
        Held::from(Vec::new())
    }
}

impl PartialEq for Held {
    fn eq(&self, other: &Held) -> bool {
        **self == **other
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn a_large_file_on_the_disk_takes_no_memory() {
        let dir = std::env::temp_dir().join(format!("mimir-held-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (small, large) = (vec![7; 1000], vec![7; 9 << 20]);
        let path = dir.join("examples");
        for (b, takes) in [(small, 1000), (large, if cfg!(unix) { 0 } else { 9 << 20 })] {
            std::fs::write(&path, &b).unwrap();
            let held = Held::open(&path).unwrap();
            // Another takes its place meanwhile, as a newer file does.
            std::fs::write(dir.join("newer"), b"newer").unwrap();
            std::fs::rename(dir.join("newer"), &path).unwrap();
            assert_eq!((held.len(), held.memory()), (b.len(), takes));
            assert!(held == Held::from(b));
        }
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(
            Held::open(&path).unwrap_err().kind(),
            io::ErrorKind::NotFound
        );
    }

    #[test]
    fn what_is_put_on_the_disk_is_what_is_put_in_memory() {
        let dir = std::env::temp_dir().join(format!("mimir-filling-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let fill = |mut into: Filling| {
            for n in [0, 1, 70_000, 3] {
                into.add(&vec![n as u8; n]).unwrap();
            }
            into.done().unwrap()
        };
        let held = fill(Filling::on(&dir).unwrap());
        assert!(held == fill(Filling::default()) && held.len() == 70_004);
        // One that is given up is gone too.
        drop(Filling::on(&dir).unwrap());
        assert!(fill_nothing(&dir).is_empty());
        if cfg!(unix) {
            assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
        }
        drop(held);
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(Filling::on(&dir).is_err());
        assert!(!fits_on(&dir, 1000), "little isn't worth it");
    }

    fn fill_nothing(dir: &Path) -> Held {
        Filling::on(dir).unwrap().done().unwrap()
    }
}
