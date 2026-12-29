// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Taking the program out of a release for Windows, which is a .zip:
//! `unzip` of internal/update/updater.go. Only what scripts/package.sh
//! makes is read: one part, no encryption, and nothing of 4 GB or more.

use std::fs::File;
use std::io::{self, BufReader, Read, Seek as _, SeekFrom};
use std::path::Path;

use flate2::bufread::DeflateDecoder;
use flate2::Crc;

use super::unpack::{is_binary, unread, write, NO_PROGRAM};

/// The end of a .zip, but for a comment of up to 64 KB.
const END: usize = 22;
/// An entry of its list of files, and the head of a file in it, but for
/// their names and what follows those.
const LISTED: usize = 46;
const HEAD: u64 = 30;

/// The most the list of files may take: a release has a handful.
const MOST_LISTED: u64 = 1 << 20;

/// The number of `N` bytes at `at`, least first.
fn number<const N: usize>(b: &[u8], at: usize) -> Option<u64> {
    let digits: &[u8; N] = b.get(at..)?.first_chunk()?;
    Some(digits.iter().rev().fold(0, |n, d| n << 8 | u64::from(*d)))
}

/// `size` bytes of the file at `at`.
fn piece(file: &mut File, at: u64, size: u64) -> io::Result<Vec<u8>> {
    let mut b = Vec::new();
    file.seek(SeekFrom::Start(at))?;
    file.take(size).read_to_end(&mut b)?;
    Ok(b)
}

/// Where the program is in the file, and how it was packed.
#[derive(Clone, Copy, Debug)]
struct Program {
    head: u64,
    packed: u64,
    size: u64,
    crc: u32,
    deflated: bool,
}

/// Finds the program in the list at the file's end: `None` when this isn't
/// a .zip, or not one this reads.
fn find(file: &mut File) -> io::Result<Option<Option<Program>>> {
    let len = file.metadata()?.len();
    let last = len.min(END as u64 + 0xffff);
    let tail = piece(file, len - last, last)?;
    let end = tail.windows(4).rposition(|w| w == b"PK\x05\x06");
    let end = end.and_then(|at| tail.get(at..)).unwrap_or_default();
    let (Some(size), Some(at)) = (number::<4>(end, 12), number::<4>(end, 16)) else {
        return Ok(None);
    };
    if size > MOST_LISTED {
        return Ok(None);
    }
    let list = piece(file, at, size)?;
    let mut rest = list.as_slice();
    while rest.starts_with(b"PK\x01\x02") {
        let Some((program, name, next)) = entry(rest) else {
            return Ok(None);
        };
        if is_binary(&name) {
            return Ok(Some(Some(program)));
        }
        rest = next;
    }
    Ok(Some(None))
}

/// The first entry of the list, its name, and the entries after it.
fn entry(list: &[u8]) -> Option<(Program, String, &[u8])> {
    let program = Program {
        head: number::<4>(list, 42)?,
        packed: number::<4>(list, 20)?,
        size: number::<4>(list, 24)?,
        crc: u32::try_from(number::<4>(list, 16)?).ok()?,
        deflated: match number::<2>(list, 10)? {
            0 => false,
            8 => true,
            _ => return None,
        },
    };
    let long = |at| number::<2>(list, at).and_then(|n| usize::try_from(n).ok());
    let (name, extra, comment) = (long(28)?, long(30)?, long(32)?);
    let text = list.get(LISTED..LISTED + name)?;
    let next = list.get(LISTED + name + extra + comment..)?;
    Some((program, String::from_utf8_lossy(text).into_owned(), next))
}

/// Writes the server's program in the .zip file `archive` to `to`.
pub fn unpack(mut archive: File, to: &Path) -> Result<(), String> {
    let program = match find(&mut archive).map_err(unread)? {
        Some(Some(program)) => program,
        Some(None) => return Err(NO_PROGRAM.to_owned()),
        None => {
            return Err("the download isn't a .zip archive: zip: not a valid zip file".to_owned())
        }
    };
    // The file's own head repeats its name, and may say more of it.
    let head = piece(&mut archive, program.head, HEAD).map_err(unread)?;
    let (Some(name), Some(extra)) = (number::<2>(&head, 26), number::<2>(&head, 28)) else {
        return Err(unread(io::ErrorKind::UnexpectedEof.into()));
    };
    let start = program.head + HEAD + name + extra;
    archive.seek(SeekFrom::Start(start)).map_err(unread)?;
    let packed = BufReader::new(archive).take(program.packed);
    let content: Box<dyn Read> = if program.deflated {
        Box::new(DeflateDecoder::new(packed))
    } else {
        Box::new(packed)
    };
    let mut content = Checked {
        from: content.take(program.size),
        crc: Crc::new(),
    };
    write(&mut content, program.size, to)?;
    if (u64::from(content.crc.amount()), content.crc.sum()) != (program.size, program.crc) {
        return Err(unread(io::Error::other("zip: checksum error")));
    }
    Ok(())
}

/// Sums up what is read through it.
struct Checked<R> {
    from: R,
    crc: Crc,
}

impl<R: Read> Read for Checked<R> {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        let n = self.from.read(b)?;
        self.crc.update(b.get(..n).unwrap_or(b));
        Ok(n)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use std::io::Write as _;

    /// A .zip as scripts/package.sh makes one, of these files, each packed
    /// or as it is.
    pub fn zip(files: &[(&str, &[u8], bool)]) -> Vec<u8> {
        let (mut out, mut list) = (Vec::new(), Vec::new());
        for (name, content, deflated) in files {
            let mut crc = Crc::new();
            crc.update(content);
            let packed = if *deflated {
                let to = Vec::new();
                let mut z = flate2::write::DeflateEncoder::new(to, flate2::Compression::fast());
                z.write_all(content).unwrap();
                z.finish().unwrap()
            } else {
                content.to_vec()
            };
            let number = |n: usize| u32::try_from(n).unwrap().to_le_bytes();
            let mut about = vec![20, 0, 0, 0];
            about.extend([if *deflated { 8 } else { 0 }, 0, 0, 0, 0, 0]);
            about.extend(crc.sum().to_le_bytes());
            about.extend(number(packed.len()));
            about.extend(number(content.len()));
            about.extend(&number(name.len())[..2]);
            list.extend(b"PK\x01\x02\x14\0");
            list.extend(&about);
            // Three bytes more of it, one of comment, and nothing else.
            list.extend([3, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
            list.extend(number(out.len()));
            list.extend(name.as_bytes());
            list.extend(b"extc");
            out.extend(b"PK\x03\x04");
            out.extend(&about);
            out.extend([2, 0]);
            out.extend(name.as_bytes());
            out.extend(b"ex");
            out.extend(&packed);
        }
        let count = u8::try_from(files.len()).unwrap();
        let at = u32::try_from(out.len()).unwrap().to_le_bytes();
        out.extend(&list);
        out.extend(b"PK\x05\x06\0\0\0\0");
        out.extend([count, 0, count, 0]);
        out.extend(u32::try_from(list.len()).unwrap().to_le_bytes());
        out.extend(at);
        out.extend(b"\x02\0hi");
        out
    }

    fn unpacked(archive: &[u8]) -> Result<Vec<u8>, String> {
        let dir = std::env::temp_dir().join(format!("mimir-unzip-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let (from, to) = (dir.join("a.zip"), dir.join("program"));
        std::fs::write(&from, archive).unwrap();
        let done = unpack(File::open(&from).unwrap(), &to);
        let program = done.map(|()| std::fs::read(&to).unwrap());
        std::fs::remove_dir_all(&dir).unwrap();
        program
    }

    #[test]
    fn the_program_is_taken_out() {
        let program: Vec<u8> = (0..200_000u32).flat_map(u32::to_le_bytes).collect();
        for deflated in [true, false] {
            let whole = zip(&[
                ("mimir-server_v1_windows_amd64/", b"", false),
                ("mimir-server_v1_windows_amd64/LICENSE", b"free", true),
                (
                    "mimir-server_v1_windows_amd64/mimir-server.exe",
                    &program,
                    deflated,
                ),
            ]);
            assert!(unpacked(&whole).unwrap() == program, "{deflated}");
        }
        let none = zip(&[("x/mimir-one.exe", b"y", false)]);
        assert_eq!(unpacked(&none).unwrap_err(), NO_PROGRAM);
        assert!(unpacked(b"\x1f\x8bno")
            .unwrap_err()
            .contains("isn't a .zip"));
        assert!(unpacked(b"").unwrap_err().contains("isn't a .zip"));
    }

    /// Any byte of it wrong is an error or the same program, never a panic.
    #[test]
    fn a_broken_one_is_an_error() {
        let whole = zip(&[
            ("LICENSE", b"free", true),
            ("mimir-server.exe", b"run me", true),
        ]);
        for at in 0..whole.len() {
            let mut broken = whole.clone();
            broken[at] ^= 0xff;
            let got = unpacked(&broken);
            assert!(got.is_err() || got.unwrap() == b"run me", "{at}");
            let _ = unpacked(&whole[..at]);
        }
    }
}
