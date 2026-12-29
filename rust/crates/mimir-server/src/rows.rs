// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! A result file's rows read one at a time, holding a piece of the file
//! rather than all of it: what Go's `openCSV` and `csvRows` give. Reading
//! waits for the disk, so it belongs on a thread of its own
//! ([`crate::files::aside`]).

use std::fs::File;
use std::io::{self, Read as _, Seek as _};
use std::path::Path;

use crate::csv::{Reader, Record, Step};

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
        };
        let mut header = Record::default();
        match rows.step(&mut header)? {
            Step::Record => Ok((header.fields().to_vec(), rows)),
            Step::Broken(e) => Err(io::Error::new(io::ErrorKind::InvalidData, e.to_string())),
            Step::End => Err(io::ErrorKind::UnexpectedEof.into()),
        }
    }

    /// Reads the next record into `row`; false after the last. Records that
    /// can't be read are skipped, as Go's `csvRows` does.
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
        self.step(&mut Record::default()).map(|_| ())
    }

    fn step(&mut self, row: &mut Record) -> io::Result<Step> {
        loop {
            let left = self.piece.get(self.at..).unwrap_or(&[]);
            let mut reader = Reader::new(left);
            reader.lazy_quotes = true;
            let step = reader.read_into(row);
            // A record that ends where the piece does may go on in the next.
            if self.whole || (reader.remaining() > 0 && !matches!(step, Step::End)) {
                self.at = self.piece.len() - reader.remaining();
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
}
