// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Reading and writing tar archives, as much of them as backups and
//! releases need: files and folders with their modes and times. Names too
//! long for a plain header are written as PAX records, as Go's archive/tar
//! writes them, and read as PAX or GNU ones.

use std::io::{self, Read, Write};

const BLOCK: usize = 512;

/// The most a PAX record or a long name may hold: Go's
/// `maxSpecialFileSize`. It bounds what a broken archive makes us read.
const MOST_SPECIAL: u64 = 1 << 20;

/// What an entry is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    File,
    Folder,
    /// A link, device or anything else.
    Other,
}

/// One entry's header.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub kind: Kind,
    /// The permission bits.
    pub mode: u32,
    pub size: u64,
    /// When it was changed, in seconds since 1970.
    pub modified: i64,
}

/// Writes an archive to `W`.
pub struct Writer<W: Write> {
    out: W,
}

impl<W: Write> Writer<W> {
    pub fn new(out: W) -> Writer<W> {
        Writer { out }
    }

    /// Adds a folder.
    pub fn folder(&mut self, name: &str, mode: u32, modified: i64) -> io::Result<()> {
        self.header(&format!("{name}/"), b'5', mode, 0, modified)
    }

    /// Adds a file of `size` bytes, read from `content`. One that grew
    /// meanwhile is cut at that size; one that shrank is an error.
    pub fn file(
        &mut self,
        name: &str,
        mode: u32,
        modified: i64,
        size: u64,
        content: impl Read,
    ) -> io::Result<()> {
        self.header(name, b'0', mode, size, modified)?;
        let copied = io::copy(&mut content.take(size), &mut self.out)?;
        if copied < size {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "EOF"));
        }
        self.pad(size)
    }

    /// Ends the archive and gives back what it was written to.
    pub fn finish(mut self) -> io::Result<W> {
        self.out.write_all(&[0; 2 * BLOCK])?;
        Ok(self.out)
    }

    fn pad(&mut self, size: u64) -> io::Result<()> {
        let padding = [0; BLOCK];
        self.out
            .write_all(padding.get(..padding_of(size)).unwrap_or_default())
    }

    fn header(
        &mut self,
        name: &str,
        flag: u8,
        mode: u32,
        size: u64,
        modified: i64,
    ) -> io::Result<()> {
        let modified = u64::try_from(modified).unwrap_or(0);
        let mut records = String::new();
        let short = split_name(name).unwrap_or_else(|| {
            records.push_str(&record("path", name));
            let ascii: String = name.chars().filter(char::is_ascii).take(NAME).collect();
            (String::new(), ascii)
        });
        // Eleven octal digits hold 8 GiB.
        if size > 0o77_777_777_777 {
            records.push_str(&record("size", &size.to_string()));
        }
        if !records.is_empty() {
            let len = records.len() as u64;
            let own = (String::new(), format!("PaxHeaders.0/{}", short.1));
            self.block(&own, b'x', 0, len, 0)?;
            self.out.write_all(records.as_bytes())?;
            self.pad(len)?;
        }
        self.block(&short, flag, mode, size.min(0o77_777_777_777), modified)
    }

    fn block(
        &mut self,
        (prefix, name): &(String, String),
        flag: u8,
        mode: u32,
        size: u64,
        modified: u64,
    ) -> io::Result<()> {
        let mut b = Vec::with_capacity(BLOCK);
        let mut field = |bytes: &[u8], len: usize| {
            b.extend(bytes.iter().copied().chain(std::iter::repeat(0)).take(len));
        };
        field(name.as_bytes(), NAME);
        field(format!("{:07o}", mode & 0o7777).as_bytes(), 8);
        field(b"0000000", 8);
        field(b"0000000", 8);
        field(format!("{size:011o}").as_bytes(), 12);
        field(format!("{modified:011o}").as_bytes(), 12);
        field(b"        ", 8); // the checksum counts as spaces
        field(&[flag], 1);
        field(b"", NAME); // no link
        field(b"ustar\x0000", 8);
        field(b"", 64); // nor owner names
        field(b"0000000", 8);
        field(b"0000000", 8);
        field(prefix.as_bytes(), PREFIX);
        field(b"", 12);
        let sum: u32 = b.iter().map(|x| u32::from(*x)).sum();
        let sum = format!("{sum:06o}\0 ");
        for (to, from) in b.iter_mut().skip(148).zip(sum.bytes()) {
            *to = from;
        }
        self.out.write_all(&b)
    }
}

const NAME: usize = 100;
const PREFIX: usize = 155;

/// The name as a plain header holds it, its folders in the prefix when it
/// is long; `None` when it can't.
fn split_name(name: &str) -> Option<(String, String)> {
    if !name.is_ascii() || name.contains('\0') {
        return None;
    }
    if name.len() <= NAME {
        return Some((String::new(), name.to_owned()));
    }
    let bare = name.strip_suffix('/').unwrap_or(name);
    bare.match_indices('/').find_map(|(i, _)| {
        let (prefix, rest) = (name.get(..i)?, name.get(i + 1..)?);
        (i > 0 && i <= PREFIX && !rest.is_empty() && rest.len() <= NAME)
            .then(|| (prefix.to_owned(), rest.to_owned()))
    })
}

/// A PAX record: its own length in digits, then `key=value`.
fn record(key: &str, value: &str) -> String {
    let rest = key.len() + value.len() + 3; // a space, "=" and a newline
    let mut len = rest + 1;
    while len != rest + len.to_string().len() {
        len = rest + len.to_string().len();
    }
    format!("{len} {key}={value}\n")
}

fn padding_of(size: u64) -> usize {
    let over = usize::try_from(size % BLOCK as u64).unwrap_or(0);
    if over == 0 {
        0
    } else {
        BLOCK - over
    }
}

/// Reads an archive from `R`.
pub struct Reader<R: Read> {
    input: R,
    /// What is left of the current entry's content and of its padding.
    left: u64,
    padding: usize,
}

fn broken() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "archive/tar: invalid tar header",
    )
}

impl<R: Read> Reader<R> {
    pub fn new(input: R) -> Reader<R> {
        Reader {
            input,
            left: 0,
            padding: 0,
        }
    }

    /// The next entry, or `None` at the end. What wasn't read of the last
    /// one is passed over. The entry's content is then read from `self`.
    pub fn next_entry(&mut self) -> io::Result<Option<Entry>> {
        let mut long_name: Option<String> = None;
        let mut long_size: Option<u64> = None;
        loop {
            self.skip()?;
            let Some(block) = self.block()? else {
                return Ok(None);
            };
            let raw = Raw::read(&block)?;
            self.left = raw.size;
            self.padding = padding_of(raw.size);
            match raw.flag {
                b'x' => {
                    let text = self.special()?;
                    for (key, value) in records(&text)? {
                        match key.as_str() {
                            "path" => long_name = Some(value),
                            "size" => {
                                long_size = Some(value.parse().map_err(|_| broken())?);
                            }
                            _ => {}
                        }
                    }
                }
                b'g' => {
                    self.special()?;
                }
                b'L' => {
                    let mut name = self.special()?;
                    name.retain(|b| *b != 0);
                    long_name = Some(text(&name)?);
                }
                b'K' => {
                    self.special()?;
                }
                flag => {
                    let size = long_size.unwrap_or(raw.size);
                    let name = long_name.unwrap_or(raw.name);
                    let kind = match flag {
                        b'5' => Kind::Folder,
                        b'0' | 0 | b'7' if name.ends_with('/') => Kind::Folder,
                        b'0' | 0 | b'7' => Kind::File,
                        _ => Kind::Other,
                    };
                    self.left = size;
                    self.padding = padding_of(size);
                    return Ok(Some(Entry {
                        name,
                        kind,
                        mode: raw.mode,
                        size,
                        modified: raw.modified,
                    }));
                }
            }
        }
    }

    /// Passes over the rest of the current entry.
    fn skip(&mut self) -> io::Result<()> {
        let rest = self.left.saturating_add(self.padding as u64);
        let passed = io::copy(&mut self.input.by_ref().take(rest), &mut io::sink())?;
        if passed < rest {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        (self.left, self.padding) = (0, 0);
        Ok(())
    }

    /// The content of a record that describes the next entry.
    fn special(&mut self) -> io::Result<Vec<u8>> {
        if self.left > MOST_SPECIAL {
            return Err(broken());
        }
        let mut out = Vec::new();
        self.read_to_end(&mut out)?;
        if self.left > 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        Ok(out)
    }

    /// The next header; `None` for the zeros at the end, or a missing end.
    fn block(&mut self) -> io::Result<Option<[u8; BLOCK]>> {
        let mut block = [0; BLOCK];
        let mut have = 0;
        while let Some(rest) = block.get_mut(have..).filter(|r| !r.is_empty()) {
            match self.input.read(rest) {
                Ok(0) if have == 0 => return Ok(None),
                Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
                Ok(n) => have += n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
        Ok(block.iter().any(|b| *b != 0).then_some(block))
    }
}

impl<R: Read> Read for Reader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.input.by_ref().take(self.left).read(buf)?;
        if n == 0 && self.left > 0 && !buf.is_empty() {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        self.left = self.left.saturating_sub(n as u64);
        Ok(n)
    }
}

/// A plain header's fields.
struct Raw {
    name: String,
    mode: u32,
    size: u64,
    modified: i64,
    flag: u8,
}

impl Raw {
    fn read(b: &[u8; BLOCK]) -> io::Result<Raw> {
        let field = |at: usize, len: usize| b.get(at..at + len).unwrap_or_default();
        let sum: u64 = b
            .iter()
            .enumerate()
            .map(|(i, x)| {
                if (148..156).contains(&i) {
                    32
                } else {
                    u64::from(*x)
                }
            })
            .sum();
        if number(field(148, 8))? != sum {
            return Err(broken());
        }
        let name = text(until_zero(field(0, NAME)))?;
        let prefix = if field(257, 6) == b"ustar\0" {
            text(until_zero(field(345, PREFIX)))?
        } else {
            String::new()
        };
        Ok(Raw {
            name: if prefix.is_empty() {
                name
            } else {
                format!("{prefix}/{name}")
            },
            mode: u32::try_from(number(field(100, 8))? & 0o7777).unwrap_or(0),
            size: number(field(124, 12))?,
            modified: i64::try_from(number(field(136, 12))?).unwrap_or(0),
            flag: field(156, 1).first().copied().unwrap_or(0),
        })
    }
}

fn until_zero(field: &[u8]) -> &[u8] {
    field.split(|b| *b == 0).next().unwrap_or_default()
}

fn text(bytes: &[u8]) -> io::Result<String> {
    String::from_utf8(bytes.to_vec()).map_err(|_| broken())
}

/// An octal number, or a binary one as GNU writes large ones.
fn number(field: &[u8]) -> io::Result<u64> {
    if let Some((first, rest)) = field.split_first().filter(|(f, _)| **f & 0x80 != 0) {
        return rest
            .iter()
            .try_fold(u64::from(*first & 0x7f), |n, b| {
                n.checked_mul(256)?.checked_add(u64::from(*b))
            })
            .ok_or_else(broken);
    }
    let digits = text(until_zero(field))?;
    let digits = digits.trim_matches(' ');
    if digits.is_empty() {
        return Ok(0);
    }
    u64::from_str_radix(digits, 8).map_err(|_| broken())
}

/// The key and value of each PAX record.
fn records(mut b: &[u8]) -> io::Result<Vec<(String, String)>> {
    let mut out = Vec::new();
    while !b.is_empty() {
        let space = b.iter().position(|c| *c == b' ').ok_or_else(broken)?;
        let len: usize = b
            .get(..space)
            .and_then(|d| std::str::from_utf8(d).ok())
            .and_then(|d| d.parse().ok())
            .ok_or_else(broken)?;
        let one = b.get(space + 1..len).ok_or_else(broken)?;
        let one = text(one.strip_suffix(b"\n").ok_or_else(broken)?)?;
        let (key, value) = one.split_once('=').ok_or_else(broken)?;
        out.push((key.to_owned(), value.to_owned()));
        b = b.get(len..).ok_or_else(broken)?;
    }
    Ok(out)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    fn read_all(archive: &[u8]) -> io::Result<Vec<(Entry, Vec<u8>)>> {
        let mut r = Reader::new(archive);
        let mut out = Vec::new();
        while let Some(e) = r.next_entry()? {
            let mut content = Vec::new();
            r.read_to_end(&mut content)?;
            out.push((e, content));
        }
        Ok(out)
    }

    fn sample() -> Vec<u8> {
        let mut w = Writer::new(Vec::new());
        w.folder("models", 0o750, 7).unwrap();
        w.file(
            "models/a.mim",
            0o640,
            1_700_000_000,
            5,
            &b"hello, too long"[..],
        )
        .unwrap();
        let deep = format!("{}/{}", "d".repeat(120), "f".repeat(90));
        w.file(&deep, 0o600, 0, 512, &[7; 512][..]).unwrap();
        w.file(&format!("é/{}", "x".repeat(300)), 0o600, 0, 0, &b""[..])
            .unwrap();
        w.finish().unwrap()
    }

    #[test]
    fn what_is_written_reads_back() {
        let archive = sample();
        assert_eq!(archive.len() % BLOCK, 0);
        let all = read_all(&archive).unwrap();
        assert_eq!(all.len(), 4);
        assert_eq!(all[0].0.name, "models/");
        assert_eq!(all[0].0.kind, Kind::Folder);
        assert_eq!(
            all[1],
            (
                Entry {
                    name: "models/a.mim".into(),
                    kind: Kind::File,
                    mode: 0o640,
                    size: 5,
                    modified: 1_700_000_000
                },
                b"hello".to_vec()
            )
        );
        assert_eq!(all[2].0.name.len(), 211);
        assert_eq!(all[2].1, [7; 512]);
        assert_eq!(all[3].0.name, format!("é/{}", "x".repeat(300)));
        let short = Writer::new(Vec::new()).file("a", 0, 0, 9, &b"abc"[..]);
        assert!(short.is_err(), "a file that shrank");
    }

    /// The system's tar reads what is written here, and the other way.
    #[test]
    fn as_the_system_s_tar() {
        let dir = std::env::temp_dir().join(format!("mimir-tar-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("in").join("y".repeat(120))).unwrap();
        std::fs::write(dir.join("a.tar"), sample()).unwrap();
        let tar = |args: &[&str]| {
            std::process::Command::new("tar")
                .args(args)
                .current_dir(&dir)
                .output()
                .unwrap()
        };
        let list = String::from_utf8(tar(&["-tf", "a.tar"]).stdout).unwrap();
        assert!(list.starts_with("models/\nmodels/a.mim\n"), "{list}");
        assert_eq!(list.lines().count(), 4);
        std::fs::write(dir.join("in").join("y".repeat(120)).join("z"), "zz").unwrap();
        for format in ["--format=gnu", "--format=pax"] {
            assert!(tar(&[format, "-cf", "b.tar", "in"]).status.success());
            let all = read_all(&std::fs::read(dir.join("b.tar")).unwrap()).unwrap();
            let (last, content) = all.last().unwrap();
            assert_eq!(last.name, format!("in/{}/z", "y".repeat(120)), "{format}");
            assert_eq!(content, b"zz");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn broken_archives_are_errors() {
        let good = sample();
        assert!(read_all(&[]).unwrap().is_empty());
        for cut in [100, 512 + 10, 1024 + 3, 2000, 2600] {
            assert!(read_all(&good[..cut]).is_err(), "cut at {cut}");
        }
        // Every byte of a header changed in turn: an error or an answer,
        // never a panic.
        for at in 0..BLOCK * 8 {
            let mut bad = good.clone();
            bad[at] ^= 0x41;
            let _ = read_all(&bad);
        }
        assert_eq!(number(b"\x80\0\0\0\0\0\0\x02").unwrap(), 2);
        assert!(number(&[0xff; 12]).is_err() && number(b"9z").is_err());
        assert!(records(b"5 a=b").is_err() && records(b"99 a=b\n").is_err());
        assert_eq!(record("path", "x"), "9 path=x\n".to_owned());
        assert_eq!(records(b"6 a=b\n").unwrap(), [("a".into(), "b".into())]);
    }
}
