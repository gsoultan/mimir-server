// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! A list's cells in memory. They lie one after another in one piece of text,
//! with where each ends, which takes about one and a half times what the file
//! does; a string for each cell takes six times that, and millions of strings
//! take a while to let go of.
//!
//! A table never changes once it is read, so all who want it share it. What
//! lookups make of it is kept with it ([`super::join`]). Both take their
//! memory from a [`Room`], which says how much of it there is.

use std::io;
use std::path::Path;

use super::header::Header;
use super::join::Made;
use super::room::{Room, Space};
use crate::csv::{Read, Reader, Record, Step};
use crate::files;
use crate::rows::Rows;

/// The most rows of a list that is read.
pub const MAX_LIST_ROWS: usize = 1_000_000;

/// About what a table takes besides its columns and cells: its place among the
/// others, what it is known by and the like.
const ALONE: usize = 1 << 10;

/// Why a list can't be read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unread {
    NoHeader,
    TooManyRows,
    /// It takes more memory than there is for it: these bytes or more.
    TooLarge(usize),
    /// Its file isn't there, or the disk doesn't give it.
    Gone,
}

/// Texts one after another, each known by its number. They come to at most
/// 4 GB.
#[derive(Debug, Default)]
pub(super) struct Texts {
    all: String,
    /// Where each ends.
    ends: Vec<u32>,
}

/// A number that was kept in fewer bytes.
pub(super) fn wide(n: u32) -> usize {
    usize::try_from(n).unwrap_or(usize::MAX)
}

/// How many more to have room for when `new` ones come to `len` that have
/// room for `most`: a quarter at once rather than twice as many, for there may
/// be a gigabyte of them.
fn growth(len: usize, most: usize, new: usize) -> usize {
    match most - len < new {
        true => new.max(len / 4).max(64),
        false => 0,
    }
}

impl Texts {
    /// Adds one; false when there is no more room.
    pub fn push(&mut self, text: &str) -> bool {
        let (all, ends) = (&mut self.all, &mut self.ends);
        let end = all.len().checked_add(text.len());
        let Some(end) = end.and_then(|end| u32::try_from(end).ok()) else {
            return false;
        };
        all.reserve_exact(growth(all.len(), all.capacity(), text.len()));
        all.push_str(text);
        ends.reserve_exact(growth(ends.len(), ends.capacity(), 1));
        ends.push(end);
        true
    }

    pub fn get(&self, i: usize) -> Option<&str> {
        let end = wide(*self.ends.get(i)?);
        let start = match i.checked_sub(1) {
            Some(before) => wide(*self.ends.get(before)?),
            None => 0,
        };
        self.all.get(start..end)
    }

    pub fn count(&self) -> usize {
        self.ends.len()
    }

    /// How many bytes they take, once no more are added.
    pub fn bytes(&self) -> usize {
        self.all.len() + size_of_val(self.ends.as_slice())
    }

    /// Gives back the room kept for more.
    pub fn shrink(&mut self) {
        self.all.shrink_to_fit();
        self.ends.shrink_to_fit();
    }
}

/// A row of a table.
#[derive(Clone, Copy, Debug)]
pub struct Row<'a> {
    cells: &'a Texts,
    /// Where its cells begin among all of them, and where they end.
    first: usize,
    end: usize,
}

impl<'a> Row<'a> {
    /// Cell `i` as it is; none past the row's end.
    pub fn get(self, i: usize) -> Option<&'a str> {
        let at = self.first.checked_add(i)?;
        self.cells.get(at).filter(|_| at < self.end)
    }
}

/// A list as it was read.
#[derive(Debug)]
pub struct Table {
    header: Header,
    cells: Texts,
    /// Where the cells of each row end.
    rows: Vec<u32>,
    /// What lookups made of it.
    pub(super) made: Made,
    /// What it takes of the room it was read into; none for one made here.
    space: Option<Space>,
}

/// Why a file gave no header.
pub(super) fn no_header(e: &io::Error) -> Unread {
    match e.kind() {
        io::ErrorKind::InvalidData | io::ErrorKind::UnexpectedEof => Unread::NoHeader,
        _ => Unread::Gone,
    }
}

/// Why a file gave no row, nor its end.
pub(super) fn no_row(e: &io::Error) -> Unread {
    match e.kind() {
        // One that never ends, as after a quote nobody closed.
        io::ErrorKind::InvalidData => Unread::TooLarge(usize::MAX),
        _ => Unread::Gone,
    }
}

impl Table {
    /// One without rows.
    pub fn empty(header: Vec<String>) -> Table {
        Table {
            header: Header::new(header),
            cells: Texts::default(),
            rows: Vec::new(),
            made: Made::default(),
            space: None,
        }
    }

    /// One of a few rows made here.
    pub fn made(header: Vec<String>, rows: &[Vec<String>]) -> Table {
        let mut out = Table::empty(header);
        // They are far from the 4 GB where there is no more room.
        let _ = rows.iter().all(|row| out.push(row));
        out
    }

    /// The table of a CSV in memory. Records that don't read are left out, as
    /// [`crate::csv`] says, and rows may be of any width.
    pub(super) fn read(csv: &[u8], room: &Room) -> Result<Table, Unread> {
        Making::begin(csv, room)?.done()
    }

    /// The table of a CSV file, of which only a piece is held as it is read.
    /// It waits for the disk: not on a core.
    pub(super) fn open(path: &Path, room: &Room) -> Result<Table, Unread> {
        let (header, mut rows) = Rows::open(path).map_err(|e| no_header(&e))?;
        let mut making = Making::new(header, room);
        let mut row = Record::default();
        while rows.next(&mut row).map_err(|e| no_row(&e))? {
            making.add(row.fields())?;
        }
        making.done()
    }

    /// Adds a row; false when there is no more room.
    fn push(&mut self, row: &[String]) -> bool {
        let fits = row.iter().all(|cell| self.cells.push(cell));
        let Some(end) = u32::try_from(self.cells.count()).ok().filter(|_| fits) else {
            return false;
        };
        let rows = &mut self.rows;
        rows.reserve_exact(growth(rows.len(), rows.capacity(), 1));
        rows.push(end);
        true
    }

    pub fn header(&self) -> &[String] {
        self.header.names()
    }

    /// Where its columns are, by name.
    pub(super) fn columns(&self) -> &Header {
        &self.header
    }

    pub fn count(&self) -> usize {
        self.rows.len()
    }

    pub fn row(&self, i: usize) -> Option<Row<'_>> {
        let first = match i.checked_sub(1) {
            Some(before) => wide(*self.rows.get(before)?),
            None => 0,
        };
        Some(Row {
            cells: &self.cells,
            first,
            end: wide(*self.rows.get(i)?),
        })
    }

    pub fn rows(&self) -> impl Iterator<Item = Row<'_>> {
        (0..self.count()).filter_map(|i| self.row(i))
    }

    fn own_bytes(&self) -> usize {
        ALONE + self.header.bytes() + self.cells.bytes() + size_of_val(self.rows.as_slice())
    }

    /// How many bytes it takes, with what lookups made of it.
    pub(super) fn bytes(&self) -> usize {
        self.own_bytes() + self.made.bytes()
    }

    /// Its large parts, and what they take of its room, which is given back
    /// after them.
    fn parts(&mut self) -> impl Send + 'static {
        (
            std::mem::take(&mut self.header),
            std::mem::take(&mut self.cells),
            std::mem::take(&mut self.rows),
            std::mem::take(&mut self.made),
            self.space.take(),
        )
    }

    /// Frees it here, which takes a while: not on a core.
    pub(super) fn free(mut self) {
        drop(self.parts());
    }
}

/// A table whose rows come one after another, up to [`MAX_LIST_ROWS`] of them
/// and as many as there is room for. Making room may take a while: not on a
/// core.
#[derive(Debug)]
pub(super) struct Making(Table);

impl Making {
    pub fn new(header: Vec<String>, room: &Room) -> Making {
        let mut table = Table::empty(header);
        table.space = Some(room.space());
        Making(table)
    }

    /// One that begins with a CSV: its header, and the rows after it.
    pub fn begin(csv: &[u8], room: &Room) -> Result<Making, Unread> {
        let mut reader = Reader::new(csv);
        reader.lazy_quotes = true;
        let Read::Record(header) = reader.read() else {
            return Err(Unread::NoHeader);
        };
        let mut out = Making::new(header, room);
        out.add_csv(reader.rest())?;
        Ok(out)
    }

    /// Adds the rows of a piece of CSV that ends with a whole one.
    pub fn add_csv(&mut self, csv: &[u8]) -> Result<(), Unread> {
        let mut reader = Reader::new(csv);
        reader.lazy_quotes = true;
        let mut row = Record::default();
        loop {
            match reader.read_into(&mut row) {
                Step::Record => self.add(row.fields())?,
                Step::Broken(_) => {}
                Step::End => return Ok(()),
            }
        }
    }

    pub fn add(&mut self, row: &[String]) -> Result<(), Unread> {
        if self.0.count() >= MAX_LIST_ROWS {
            return Err(Unread::TooManyRows);
        }
        if !self.0.push(row) {
            return Err(Unread::TooLarge(usize::MAX));
        }
        self.fits()
    }

    fn fits(&mut self) -> Result<(), Unread> {
        let bytes = self.0.own_bytes();
        let space = self.0.space.as_mut();
        match space.is_none_or(|space| space.fits(bytes)) {
            true => Ok(()),
            false => Err(Unread::TooLarge(bytes)),
        }
    }

    pub fn done(mut self) -> Result<Table, Unread> {
        self.fits()?;
        let mut table = self.0;
        table.cells.shrink();
        table.rows.shrink_to_fit();
        let bytes = table.own_bytes();
        if let Some(space) = &mut table.space {
            space.settle(bytes);
        }
        Ok(table)
    }
}

impl Drop for Table {
    /// Whoever used a large one last may be on a core.
    fn drop(&mut self) {
        if self.bytes() > files::SMALL {
            files::let_go(self.parts());
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
pub(super) mod tests {
    use super::*;

    use crate::solutions::lookup::tests::Folder;

    /// Every row of a table, cell by cell.
    pub(in crate::solutions) fn cells(table: &Table) -> Vec<Vec<&str>> {
        let rows = table.rows();
        rows.map(|row| (0..).map_while(|i| row.get(i)).collect())
            .collect()
    }

    fn all() -> Room {
        Room::own(usize::MAX)
    }

    #[test]
    fn a_table_has_every_cell_where_it_was() {
        let csv = "\u{feff}\" Name \", City,\u{feff}x\nAna,\"Two\nlines, \"\"so\"\"\",1\n\nBo\n,,\n é ,\"\",\"open";
        let rows = [
            vec!["Ana", "Two\nlines, \"so\"", "1"],
            vec!["Bo"],
            vec!["", "", ""],
            vec![" é ", "", "open"],
        ];
        let folder = Folder::new();
        let path = Path::new(folder.data()).join("list.csv");
        std::fs::write(&path, csv).unwrap();
        for table in [
            Table::read(csv.as_bytes(), &all()).unwrap(),
            Table::open(&path, &all()).unwrap(),
        ] {
            assert_eq!(table.header(), ["Name", "City", "\u{feff}x"]);
            assert_eq!(cells(&table), rows);
            assert_eq!(table.count(), 4);
            assert!(table.row(4).is_none());
        }
    }

    #[test]
    fn says_why_a_list_cant_be_read() {
        let folder = Folder::new();
        let path = Path::new(folder.data()).join("list.csv");
        let read = |csv: &str, most: usize| {
            std::fs::write(&path, csv).unwrap();
            let there = Table::read(csv.as_bytes(), &Room::own(most)).map(|t| t.count());
            let file = Table::open(&path, &Room::own(most)).map(|t| t.count());
            assert_eq!(there, file);
            there
        };
        assert_eq!(read("", usize::MAX), Err(Unread::NoHeader));
        assert_eq!(read(&",".repeat(20_000), usize::MAX), Err(Unread::NoHeader));
        // For each row two letters, and where they and it end.
        let row = 2 + 3 * size_of::<u32>();
        let none = Table::empty(vec!["a".to_owned(), "b".to_owned()]).bytes();
        assert_eq!(read("a,b\n", none), Ok(0));
        assert_eq!(read("a,b\n", none - 1), Err(Unread::TooLarge(none)));
        let (rows, most) = ("a,b\n".repeat(11), none + 10 * row);
        assert_eq!(read(&rows, most), Ok(10));
        assert_eq!(read(&rows, most - 1), Err(Unread::TooLarge(most)));
        let rows = "a\n".repeat(MAX_LIST_ROWS + 1);
        assert_eq!(read(&rows, usize::MAX), Ok(MAX_LIST_ROWS));
        let more = rows + "a\n";
        assert_eq!(read(&more, usize::MAX), Err(Unread::TooManyRows));
        std::fs::remove_file(&path).unwrap();
        let gone = Table::open(&path, &all()).err();
        assert_eq!(gone, Some(Unread::Gone));
    }

    #[test]
    fn a_table_takes_little_more_than_its_file() {
        // Eight columns of ten letters.
        let row = (0..8).map(|i| format!("cell {i:05}")).collect::<Vec<_>>();
        let csv = (row.join(",") + "\n").repeat(5001);
        let table = Table::read(csv.as_bytes(), &all()).unwrap();
        assert_eq!(table.count(), 5000);
        assert!(table.bytes() < csv.len() * 3 / 2, "{}", table.bytes());
        // Nothing is kept for more.
        assert_eq!(table.cells.all.capacity(), table.cells.all.len());
        assert_eq!(table.cells.ends.capacity(), table.cells.ends.len());
        assert_eq!(table.rows.capacity(), table.rows.len());
    }
}
