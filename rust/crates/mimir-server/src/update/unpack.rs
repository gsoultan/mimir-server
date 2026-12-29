// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Taking the program out of a downloaded release and trying it: the end
//! of internal/update/updater.go. All of it blocks, so it runs off the
//! cores.

use std::fs::File;
use std::io::{self, Read as _, Seek as _, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use flate2::read::MultiGzDecoder;
use mimir_os::programs::ending;

use super::launch::TEST_ENV;
use crate::config::plain;
use crate::tar::{Kind, Reader};

/// The most the program in a release may be.
const MAX_BINARY: u64 = 2 << 30;

/// How long the new program gets to answer `-help`.
const TRY: Duration = Duration::from_secs(30);

/// How much of what a failing program says is told on.
const MOST_SAID: usize = 300;

/// A file that is gone when this is dropped, unless it was moved.
pub struct Temporary(pub PathBuf);

impl Drop for Temporary {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Whether an archive's entry is the server itself.
pub(super) fn is_binary(name: &str) -> bool {
    let name = name.rsplit(['/', '\\']).next().unwrap_or(name);
    name == "mimir-server" || name == "mimir-server.exe"
}

/// Writes the server's program in the tar.gz file `archive` to `to`.
pub fn unpack(mut archive: File, to: &Path) -> Result<(), String> {
    let mut magic = [0; 2];
    let gzip = archive.read_exact(&mut magic).is_ok() && magic == [0x1f, 0x8b];
    if !gzip {
        return Err("the download isn't a .tar.gz archive: gzip: invalid header".to_owned());
    }
    archive.seek(SeekFrom::Start(0)).map_err(unread)?;
    let mut tar = Reader::new(MultiGzDecoder::new(io::BufReader::new(archive)));
    while let Some(entry) = tar.next_entry().map_err(unread)? {
        if entry.kind != Kind::File || !is_binary(&entry.name) {
            continue;
        }
        return write(&mut tar, entry.size, to);
    }
    Err(NO_PROGRAM.to_owned())
}

/// What is said of an archive without the server in it.
pub(super) const NO_PROGRAM: &str = "the download has no mimir-server program in it";

pub(super) fn unread(e: io::Error) -> String {
    format!("the download couldn't be read: {}", plain(&e))
}

/// Writes the program an archive holds, of this size, to `to`.
pub(super) fn write(program: &mut dyn io::Read, size: u64, to: &Path) -> Result<(), String> {
    if size > MAX_BINARY {
        return Err("the program in the download is larger than any release should be".to_owned());
    }
    mimir_os::files::program_anew(to)
        .and_then(|mut out| io::copy(program, &mut out).and_then(|_| out.sync_all()))
        .map_err(|e| format!("couldn't write the new version: {}", plain(&e)))
}

/// Starts the new program with `-help` to see that it runs on this
/// machine: a build for the wrong C library or CPU fails here, before the
/// server stops.
pub fn try_run(bin: &Path) -> Result<(), String> {
    let heard = Temporary(bin.with_extension("said"));
    let failed = |why: &str| {
        let said = std::fs::read(&heard.0).unwrap_or_default();
        let said = String::from_utf8_lossy(&said);
        format!(
            "the new version doesn't run on this machine ({why}) {}",
            cut(said.trim(), MOST_SAID)
        )
    };
    let mut child = start(bin, &heard.0).map_err(|e| failed(&plain(&e)))?;
    let since = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return Ok(()),
            Ok(Some(status)) => return Err(failed(&ending(status))),
            Ok(None) if since.elapsed() < TRY => std::thread::sleep(Duration::from_millis(20)),
            late => {
                let _ = child.kill();
                let ended = child.wait().map(ending);
                let why = late.err().map(|e| plain(&e)).or(ended.ok());
                return Err(failed(&why.unwrap_or_default()));
            }
        }
    }
}

/// Starts the program, both its outputs going to the file `heard`.
fn start(bin: &Path, heard: &Path) -> io::Result<std::process::Child> {
    let out = File::create(heard)?;
    let mut tries = 0;
    loop {
        let started = Command::new(bin)
            .arg("-help")
            .env(TEST_ENV, "1")
            .stdin(Stdio::null())
            .stdout(out.try_clone()?)
            .stderr(out.try_clone()?)
            .spawn();
        match started {
            // Another program started a moment ago still holds the file as
            // it was written.
            Err(e) if e.kind() == io::ErrorKind::ExecutableFileBusy && tries < 20 => {
                tries += 1;
                std::thread::sleep(Duration::from_millis(50));
            }
            started => return started,
        }
    }
}

/// The first `most` bytes of `text`, ending between two characters.
fn cut(text: &str, most: usize) -> &str {
    let end = (0..=most).rev().find(|i| text.is_char_boundary(*i));
    text.get(..end.unwrap_or(0)).unwrap_or(text)
}

/// Whether this program is statically linked, as the container image and
/// the Alpine package's are: it names no program interpreter. Only Linux
/// has two builds.
pub fn is_static() -> bool {
    cfg!(target_os = "linux")
        && File::open("/proc/self/exe").is_ok_and(|exe| interpreter(exe) == Some(false))
}

/// Whether a 64-bit ELF file names an interpreter; `None` for any other
/// file.
fn interpreter(mut exe: File) -> Option<bool> {
    const PT_INTERP: u32 = 3;
    let mut head = [0; 64];
    exe.read_exact(&mut head).ok()?;
    if head.get(..6)? != b"\x7fELF\x02\x01" {
        return None;
    }
    let number = |at: usize, len: usize| {
        head.get(at..at + len)
            .map(|b| b.iter().rev().fold(0, |n, b| n << 8 | u64::from(*b)))
    };
    let (table, size, count) = (number(32, 8)?, number(54, 2)?, number(56, 2)?);
    exe.seek(SeekFrom::Start(table)).ok()?;
    let mut headers = Vec::new();
    exe.take(size * count).read_to_end(&mut headers).ok()?;
    let kinds = headers
        .chunks(usize::try_from(size).ok().filter(|s| *s > 0)?)
        .filter_map(|h| h.first_chunk().map(|k| u32::from_le_bytes(*k)));
    Some(kinds.into_iter().any(|kind| kind == PT_INTERP))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn the_server_in_an_archive() {
        assert!(is_binary("mimir-server_v1.0.0_linux_amd64/mimir-server"));
        assert!(is_binary("mimir-server") && is_binary("x\\mimir-server.exe"));
        assert!(!is_binary("mimir-server/README.md") && !is_binary("mimir-one_linux_amd64"));
    }

    #[test]
    fn a_dynamic_program_names_its_interpreter() {
        // The test itself is the usual Linux build, which needs glibc.
        let exe = File::open(std::env::current_exe().unwrap()).unwrap();
        assert_eq!(interpreter(exe), Some(true));
        assert!(!is_static());
        assert_eq!(interpreter(File::open("/proc/self/status").unwrap()), None);
    }

    #[test]
    fn what_a_program_says_is_cut_between_characters() {
        assert_eq!(cut("abc", 300), "abc");
        assert_eq!(cut("aé", 2), "a");
    }
}
