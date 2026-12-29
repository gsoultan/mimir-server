// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Weight files on their way into the models folder. One is written under
//! a name of its own beside the place it goes to, summed up while it is
//! written, made safe on the disk, and only then moved into place, so that
//! no model ever shows half a file. Everything here waits for the disk: it
//! runs through [`crate::files::aside`].

use std::fs::File;
use std::io::{self, BufWriter, Read, Write};
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

/// Go's `tempPrefix`: what a file being written is called until it is
/// whole. The server removes old ones when it starts.
const TEMP_PREFIX: &str = ".upload-";

/// How much is read or written at a time.
const PIECE: usize = 1 << 20;

/// A file that is no model's yet. It is removed when dropped, unless it was
/// moved into place.
#[derive(Debug)]
pub struct Spare(PathBuf);

impl Spare {
    /// Looks after the file at `path`.
    pub fn at(path: PathBuf) -> Spare {
        Spare(path)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Spare {
    fn drop(&mut self) {
        // Gone already when it was moved into place.
        let _ = std::fs::remove_file(&self.0);
    }
}

/// How large a file is, and its SHA-256 as the database keeps it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sum {
    pub size: i64,
    pub sha256: String,
}

impl Sum {
    pub fn of(bytes: &[u8]) -> Sum {
        let mut s = Summing::new(io::sink());
        // A sink takes everything.
        let _ = s.write_all(bytes);
        s.finish().1
    }
}

/// Weights ready to be a model's: a whole file in the models folder, and
/// its sum.
#[derive(Debug)]
pub struct Weights {
    pub file: Spare,
    pub sum: Sum,
}

/// Sums up what is written through it.
pub struct Summing<W> {
    to: W,
    hash: Sha256,
    size: u64,
}

impl<W: Write> Summing<W> {
    pub fn new(to: W) -> Summing<W> {
        Summing {
            to,
            hash: Sha256::new(),
            size: 0,
        }
    }

    /// Where it wrote, and the sum of what it wrote.
    pub fn finish(self) -> (W, Sum) {
        let sum = Sum {
            size: i64::try_from(self.size).unwrap_or(i64::MAX),
            sha256: hex(&self.hash.finalize()),
        };
        (self.to, sum)
    }
}

impl<W: Write> Write for Summing<W> {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        let n = self.to.write(b)?;
        self.hash.update(b.get(..n).unwrap_or(b));
        self.size = self.size.saturating_add(n as u64);
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.to.flush()
    }
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|b| format!("{b:02x}")).collect()
}

/// The folder models are in.
fn folder(data: &str) -> PathBuf {
    Path::new(data).join("models")
}

/// A new, empty file in `dir`, for its owner alone.
fn create(dir: &Path) -> io::Result<(File, Spare)> {
    let mut b = [0u8; 8];
    getrandom::fill(&mut b).map_err(|e| io::Error::other(e.to_string()))?;
    let path = dir.join(format!("{TEMP_PREFIX}{}", u64::from_le_bytes(b)));
    let mut options = File::options();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let file = options.open(&path)?;
    Ok((file, Spare(path)))
}

/// Writes a file into the models folder with `fill`, summing it up as it
/// goes, and makes it safe on the disk. What `fill` gives comes back with
/// it; its error leaves nothing behind.
pub fn write<T, E: From<io::Error>>(
    data: &str,
    fill: impl FnOnce(&mut dyn Write) -> Result<T, E>,
) -> Result<(T, Weights), E> {
    let (file, spare) = create(&folder(data))?;
    let mut out = BufWriter::with_capacity(PIECE, Summing::new(file));
    let done = fill(&mut out)?;
    out.flush()?;
    let summing = out.into_inner().map_err(|e| e.into_error())?;
    let (file, sum) = summing.finish();
    file.sync_all()?;
    Ok((done, Weights { file: spare, sum }))
}

/// Writes bytes sent in a message to a file in the models folder.
pub fn spill(data: &str, bytes: &[u8]) -> io::Result<Weights> {
    let (_, w) = write(data, |out| out.write_all(bytes))?;
    Ok(w)
}

/// The sum of the file at `path`, read a piece at a time, and the file made
/// safe on the disk.
pub fn sum(path: &Path) -> io::Result<Sum> {
    let mut file = File::open(path)?;
    let mut s = Summing::new(io::sink());
    let mut piece = vec![0u8; PIECE];
    loop {
        match file.read(&mut piece) {
            Ok(0) => break,
            Ok(n) => s.write_all(piece.get(..n).unwrap_or(&piece))?,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    file.sync_all()?;
    Ok(s.finish().1)
}

/// Moves a finished file to `to`, its place for good.
pub fn place(w: &Weights, to: &Path) -> io::Result<()> {
    std::fs::rename(w.file.path(), to)?;
    sync_folder(to);
    Ok(())
}

/// Go's `linkOrCopy`: dst becomes src, by a hard link when it can, else a
/// copy, and never shows half written.
pub fn link_or_copy(src: &Path, dst: &Path) -> io::Result<()> {
    let dir = dst.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir)?;
    let (file, spare) = create(dir)?;
    drop(file);
    // A link needs the name to be free.
    std::fs::remove_file(spare.path())?;
    if std::fs::hard_link(src, spare.path()).is_err() {
        std::fs::copy(src, spare.path())?;
        File::open(spare.path())?.sync_all()?;
    }
    std::fs::rename(spare.path(), dst)?;
    // Renaming a link over another link of the same file leaves both.
    drop(spare);
    sync_folder(dst);
    Ok(())
}

/// Makes a new name in a folder last through a power cut, where the system
/// has a way to.
fn sync_folder(of: &Path) {
    #[cfg(unix)]
    if let Some(dir) = of.parent() {
        // The file itself is safe; at worst its row is looked for in vain.
        let _ = File::open(dir).and_then(|d| d.sync_all());
    }
    #[cfg(not(unix))]
    let _ = of;
}

/// Removes files; one that isn't there is as well.
pub fn remove(paths: &[PathBuf]) {
    for p in paths {
        let _ = std::fs::remove_file(p);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;

    /// A data folder of the test's own, removed after it.
    struct Data(String);

    impl Data {
        fn new(name: &str) -> Data {
            let dir = std::env::temp_dir().join(format!("mimir-rs-{name}-{}", std::process::id()));
            std::fs::create_dir_all(dir.join("models")).unwrap();
            Data(dir.to_str().unwrap().to_owned())
        }

        fn left(&self) -> usize {
            std::fs::read_dir(folder(&self.0)).unwrap().count()
        }
    }

    impl Drop for Data {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn a_file_is_summed_up_as_it_is_written() {
        let data = Data::new("weights");
        let w = spill(&data.0, b"abc").unwrap();
        assert_eq!(w.sum.size, 3);
        assert_eq!(
            w.sum.sha256,
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(w.sum, Sum::of(b"abc"));
        assert_eq!(sum(w.file.path()).unwrap(), w.sum);
        let to = folder(&data.0).join("a.mim");
        place(&w, &to).unwrap();
        drop(w);
        assert_eq!(std::fs::read(&to).unwrap(), b"abc");
        assert_eq!(data.left(), 1);
    }

    #[test]
    fn a_file_that_failed_leaves_nothing() {
        let data = Data::new("weights-failed");
        let failed: io::Result<_> = write(&data.0, |out| {
            out.write_all(b"half")?;
            Err::<(), _>(io::Error::other("no more"))
        });
        assert_eq!(failed.unwrap_err().to_string(), "no more");
        assert_eq!(data.left(), 0);
        drop(spill(&data.0, b"never used").unwrap());
        assert_eq!(data.left(), 0);
    }

    #[test]
    fn weights_are_linked_or_copied_whole() {
        let data = Data::new("weights-link");
        let dir = folder(&data.0);
        let src = dir.join("a.mim");
        std::fs::write(&src, b"weights").unwrap();
        let dst = dir.join("versions").join("b.mim");
        link_or_copy(&src, &dst).unwrap();
        // And again, over what is there.
        link_or_copy(&src, &dst).unwrap();
        assert_eq!(std::fs::read(&dst).unwrap(), b"weights");
        let left: Vec<_> = std::fs::read_dir(dir.join("versions")).unwrap().collect();
        assert_eq!(left.len(), 1);
        assert!(link_or_copy(&dir.join("none.mim"), &dir.join("c.mim")).is_err());
        assert_eq!(data.left(), 2);
    }
}
