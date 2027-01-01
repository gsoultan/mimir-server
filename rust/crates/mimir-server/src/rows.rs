// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Tables read and written a few rows at a time.
//!
//! [`Rows`] reads a result file holding a piece of it rather than all of
//! it: what Go's `openCSV` and `csvRows` give. Reading waits for the disk,
//! so it belongs on a thread of its own ([`crate::files::aside`]).
//! [`Held`] reads a table already in memory, and [`Out`] writes a result
//! file; both keep long work off the core.

use std::fs::File;
use std::io::{self, Read as _, Seek as _};
use std::path::Path;
use std::sync::Arc;

use crate::csv::{self, Reader, Record, Step};
use crate::files;

/// How much of the file is read at a time.
const PIECE: usize = 256 << 10;

/// The longest record read. Results are written here, so only a damaged
/// file, with a quote that never closes, comes near it.
const LONGEST: usize = 64 << 20;

/// The records of an open CSV file. Quotes are read lazily and records may
/// be of any width, as Go reads its results.
pub struct Rows {
    file: File,
    /// The piece of the file being read, from `at` on.
    piece: Vec<u8>,
    at: usize,
    /// Whether the file has been read to its end.
    whole: bool,
    /// Whether its header is still to be read, which may have a mark before
    /// it.
    begins: bool,
}

impl Rows {
    /// Opens the file at `path` and reads its header.
    ///
    /// # Errors
    /// When the file can't be read, or has no header.
    pub fn open(path: &Path) -> io::Result<(Vec<String>, Rows)> {
        let mut rows = Rows {
            file: File::open(path)?,
            piece: Vec::new(),
            at: 0,
            whole: false,
            begins: true,
        };
        let mut header = Record::default();
        match rows.step(&mut header)? {
            Step::Record => Ok((header.fields().to_vec(), rows)),
            Step::Broken(e) => Err(io::Error::new(io::ErrorKind::InvalidData, e.to_string())),
            Step::End => Err(io::ErrorKind::UnexpectedEof.into()),
        }
    }

    /// Reads the next record into `row`; false after the last. Records that
    /// can't be read are skipped.
    ///
    /// # Errors
    /// When the file can't be read, or a record is longer than any result
    /// has.
    pub fn next(&mut self, row: &mut Record) -> io::Result<bool> {
        loop {
            match self.step(row)? {
                Step::Record => return Ok(true),
                Step::Broken(_) => {}
                Step::End => return Ok(false),
            }
        }
    }

    /// Starts again at the first record after the header.
    ///
    /// # Errors
    /// When the file can't be read.
    pub fn rewind(&mut self) -> io::Result<()> {
        self.file.rewind()?;
        self.piece.clear();
        self.at = 0;
        self.whole = false;
        self.begins = true;
        self.step(&mut Record::default()).map(|_| ())
    }

    fn step(&mut self, row: &mut Record) -> io::Result<Step> {
        loop {
            let left = self.piece.get(self.at..).unwrap_or(&[]);
            let mut reader = match self.begins {
                true => Reader::new(left),
                false => Reader::within(left),
            };
            reader.lazy_quotes = true;
            let step = reader.read_into(row);
            // A record that ends where the piece does may go on in the next.
            if self.whole || (reader.remaining() > 0 && !matches!(step, Step::End)) {
                self.at = self.piece.len() - reader.remaining();
                self.begins = false;
                return Ok(step);
            }
            self.fill()?;
        }
    }

    /// Reads more of the file after what is left of the piece.
    fn fill(&mut self) -> io::Result<()> {
        self.piece.drain(..self.at);
        self.at = 0;
        if self.piece.len() > LONGEST {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "a record is too long",
            ));
        }
        // At least doubling, so that a long record isn't read over and over.
        let more = PIECE.max(self.piece.len());
        let limit = u64::try_from(more).unwrap_or(u64::MAX);
        let got = (&mut self.file).take(limit).read_to_end(&mut self.piece)?;
        self.whole = got < more;
        Ok(())
    }
}

/// A header's name as it is known by.
pub fn clean_header(h: &str) -> String {
    h.strip_prefix('\u{feff}').unwrap_or(h).trim().to_owned()
}

/// A CSV held in memory, read a page of rows at a time. Quotes are read
/// lazily and records may be of any width.
#[derive(Clone)]
pub struct Held {
    csv: Arc<Vec<u8>>,
    /// Where the rows start, and where the next one is.
    first: usize,
    at: usize,
}

impl Held {
    /// The table's header, cleaned, and its rows; `None` without a header.
    pub fn open(csv: Vec<u8>) -> Option<(Vec<String>, Held)> {
        let mut reader = Reader::new(&csv);
        reader.lazy_quotes = true;
        let csv::Read::Record(header) = reader.read() else {
            return None;
        };
        let at = csv.len() - reader.remaining();
        let rows = Held {
            csv: Arc::new(csv),
            first: at,
            at,
        };
        Some((header.iter().map(|h| clean_header(h)).collect(), rows))
    }

    /// The next `n` rows, fewer at the end and then none. Broken ones are
    /// skipped.
    pub async fn page(&mut self, n: usize) -> Vec<Vec<String>> {
        let (csv, at) = (self.csv.clone(), self.at);
        let left = csv.len().saturating_sub(at);
        let (rows, at) = files::work(left, move || {
            let mut reader = Reader::within(csv.get(at..).unwrap_or(&[]));
            reader.lazy_quotes = true;
            let mut rows = Vec::new();
            while rows.len() < n {
                match reader.read() {
                    csv::Read::Record(row) => rows.push(row),
                    csv::Read::Broken(_) => {}
                    csv::Read::End => break,
                }
            }
            (rows, csv.len() - reader.remaining())
        })
        .await;
        self.at = at;
        rows
    }

    /// The rows left, one after the other, read where they are asked for:
    /// a long table's away from a core.
    pub fn each(self) -> impl Iterator<Item = Vec<String>> + Send + 'static {
        let mut at = self.at;
        std::iter::from_fn(move || {
            let mut reader = Reader::within(self.csv.get(at..).unwrap_or(&[]));
            reader.lazy_quotes = true;
            loop {
                let read = reader.read();
                at = self.csv.len() - reader.remaining();
                match read {
                    csv::Read::Record(row) => return Some(row),
                    csv::Read::Broken(_) => {}
                    csv::Read::End => return None,
                }
            }
        })
    }

    /// How many rows there are, from the first.
    pub async fn count(&self) -> i64 {
        let (csv, first) = (self.csv.clone(), self.first);
        files::work(csv.len(), move || {
            let mut reader = Reader::within(csv.get(first..).unwrap_or(&[]));
            reader.lazy_quotes = true;
            let mut row = Record::default();
            let mut n = 0;
            loop {
                match reader.read_into(&mut row) {
                    Step::Record => n += 1,
                    Step::Broken(_) => {}
                    Step::End => return n,
                }
            }
        })
        .await
    }

    /// The whole table, as it was given.
    pub fn into_csv(self) -> Vec<u8> {
        Arc::unwrap_or_clone(self.csv)
    }

    /// Starts again at the first row.
    pub fn rewind(&mut self) {
        self.at = self.first;
    }
}

/// A CSV file written as its rows come.
pub struct Out {
    file: kinetio::fs::File,
    /// Rows not yet written, and how much was.
    text: String,
    size: u64,
}

impl Out {
    /// Makes the file, over one that is there.
    ///
    /// # Errors
    /// When it can't be made.
    pub async fn create(path: &Path) -> io::Result<Out> {
        Ok(Out {
            file: kinetio::fs::File::create(path).await?,
            text: String::new(),
            size: 0,
        })
    }

    /// How long the file is with every row added so far.
    pub fn size(&self) -> u64 {
        self.size
            .saturating_add(u64::try_from(self.text.len()).unwrap_or(u64::MAX))
    }

    /// Adds rows.
    ///
    /// # Errors
    /// When the disk refuses them.
    pub async fn add(&mut self, rows: Vec<Vec<String>>) -> io::Result<()> {
        let size = rows.iter().flatten().map(String::len).sum();
        let mut text = std::mem::take(&mut self.text);
        self.text = files::work(size, move || {
            text.reserve(size);
            for row in &rows {
                csv::write_record(&mut text, row);
            }
            text
        })
        .await;
        if self.text.len() >= files::SMALL {
            self.flush().await?;
        }
        Ok(())
    }

    async fn flush(&mut self) -> io::Result<()> {
        let text = std::mem::take(&mut self.text).into_bytes();
        let len = u64::try_from(text.len()).unwrap_or(u64::MAX);
        self.file.write_all_at(text, self.size).await.0?;
        self.size = self.size.saturating_add(len);
        Ok(())
    }

    /// Writes what is left for good and gives the file's size.
    ///
    /// # Errors
    /// When the disk refuses it.
    pub async fn finish(mut self) -> io::Result<u64> {
        self.flush().await?;
        self.file.sync_all().await?;
        Ok(self.size)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn reads_every_row_across_pieces() {
        let path = std::env::temp_dir().join(format!("mimir-rows-{}.csv", std::process::id()));
        let long = "x".repeat(PIECE + 10);
        let mut text = String::from("id,note\n");
        for i in 0..40_000 {
            text.push_str(&format!("{i},\"two\nlines, {i}\"\n"));
        }
        text.push_str(&format!("long,\"{long}\"\nlast,one"));
        std::fs::write(&path, &text).unwrap();
        let (header, mut rows) = Rows::open(&path).unwrap();
        assert_eq!(header, ["id", "note"]);
        for _ in 0..2 {
            let mut row = Record::default();
            for i in 0..40_000 {
                assert!(rows.next(&mut row).unwrap());
                assert_eq!(row.fields(), [i.to_string(), format!("two\nlines, {i}")]);
            }
            assert!(rows.next(&mut row).unwrap());
            assert_eq!(row.fields()[1].len(), long.len());
            assert!(rows.next(&mut row).unwrap());
            assert_eq!(row.fields(), ["last", "one"]);
            assert!(!rows.next(&mut row).unwrap());
            assert!(!rows.next(&mut row).unwrap());
            rows.rewind().unwrap();
        }
        std::fs::write(&path, "").unwrap();
        assert!(Rows::open(&path).is_err());
        std::fs::remove_file(&path).unwrap();
        assert_eq!(
            Rows::open(&path).err().unwrap().kind(),
            io::ErrorKind::NotFound
        );
    }

    /// Excel and many exports begin a file with a mark, and some write it
    /// within the quotes of the first name.
    #[test]
    fn the_mark_a_file_begins_with_is_no_part_of_it() {
        let path = std::env::temp_dir().join(format!("mimir-mark-{}.csv", std::process::id()));
        for start in ["\u{feff}\"", "\"\u{feff}", "\""] {
            let text = format!("{start}Item, code\",Id\nA,1\nB,2\n");
            std::fs::write(&path, text).unwrap();
            let (header, mut rows) = Rows::open(&path).unwrap();
            assert_eq!(header, ["Item, code", "Id"]);
            for _ in 0..2 {
                let mut row = Record::default();
                for want in [["A", "1"], ["B", "2"]] {
                    assert!(rows.next(&mut row).unwrap());
                    assert_eq!(row.fields(), want);
                }
                assert!(!rows.next(&mut row).unwrap());
                rows.rewind().unwrap();
            }
        }
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn a_table_is_read_and_written_by_the_page() {
        let path = std::env::temp_dir().join(format!("mimir-out-{}.csv", std::process::id()));
        let mut text = String::from("\u{feff}id , note\n");
        for i in 0..30_000 {
            text.push_str(&format!("{i},\"two\nlines, {i}\"\n"));
        }
        kinetio::Runtime::new().unwrap().block_on(async {
            let (header, mut rows) = Held::open(text.clone().into_bytes()).unwrap();
            assert_eq!(header, ["id", "note"]);
            assert_eq!(rows.count().await, 30_000);
            for _ in 0..2 {
                let mut out = Out::create(&path).await.unwrap();
                out.add(vec![header.clone()]).await.unwrap();
                loop {
                    let page = rows.page(512).await;
                    if page.is_empty() {
                        break;
                    }
                    out.add(page).await.unwrap();
                }
                let size = out.size();
                assert_eq!(out.finish().await.unwrap(), size);
                let want = text.replace("\u{feff}id , note", "id,note");
                assert_eq!(std::fs::read_to_string(&path).unwrap(), want);
                assert_eq!(size, want.len() as u64);
                rows.rewind();
            }
            assert!(Held::open(Vec::new()).is_none());
        });
        std::fs::remove_file(&path).unwrap();
    }
}
