// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! A whole table held in little memory, for what can't be done a row at a
//! time.

use std::ops::Range;

use crate::csv;

/// A table's rows: the text of all their cells end to end, and eight bytes a
/// cell for where its own is. As a `String` a short cell takes 56 bytes, which
/// makes gigabytes of the largest table.
#[derive(Debug, Default)]
pub struct Grid {
    text: String,
    cells: Vec<Span>,
    /// Where each row's cells are in `cells`.
    rows: Vec<Span>,
}

/// Where a piece of a [`Grid`] is: a cell in its text, or a row in its cells.
/// It reaches 4 GB, and whatever would add more gives None.
#[derive(Clone, Copy, Debug, Default)]
pub struct Span {
    at: u32,
    len: u32,
}

impl Span {
    fn new(at: usize, len: usize) -> Option<Span> {
        // The end has to be within reach too.
        u32::try_from(at.checked_add(len)?).ok()?;
        Some(Span {
            at: u32::try_from(at).ok()?,
            len: u32::try_from(len).ok()?,
        })
    }

    fn range(self) -> Range<usize> {
        self.at as usize..self.at as usize + self.len as usize
    }
}

impl Grid {
    /// Every record r has still to read, or what is wrong with the first
    /// broken one.
    pub fn read(mut r: csv::Reader<'_>) -> Result<Grid, String> {
        let mut grid = Grid::with_room_for(&r);
        loop {
            let from = grid.cells.len();
            let mut fits = true;
            let step = r.read_each(|_, v| match grid.add(v) {
                Some(at) => grid.cells.push(at),
                None => fits = false,
            });
            match step {
                csv::Step::Record if fits && grid.end_row(from).is_some() => {}
                csv::Step::Record => return Err("it is over 4 GB".to_owned()),
                csv::Step::Broken(e) => return Err(e.to_string()),
                csv::Step::End => return Ok(grid),
            }
        }
    }

    /// One without rows yet, with just the room that all r has still to read
    /// needs: a line or a comma inside quotes is counted too, and only leaves
    /// a little of it unused.
    pub fn with_room_for(r: &csv::Reader<'_>) -> Grid {
        let how_many = |c| r.rest().iter().filter(|&&b| b == c).count();
        let lines = how_many(b'\n') + 1;
        Grid {
            text: String::with_capacity(r.remaining()),
            cells: Vec::with_capacity(how_many(r.comma) + lines),
            rows: Vec::with_capacity(lines),
        }
    }

    /// How much memory what it holds takes, in bytes. Room it has for more
    /// takes none until it is used.
    pub fn bytes(&self) -> usize {
        self.text.len() + (self.cells.len() + self.rows.len()) * size_of::<Span>()
    }

    /// How many of those bytes are one row's.
    pub fn bytes_of(&self, row: usize) -> usize {
        let cells = self.row(row);
        size_of::<Span>() + cells.map(|v| v.len() + size_of::<Span>()).sum::<usize>()
    }

    /// These rows alone, in no more memory than they need.
    pub fn only(&self, rows: &[u32]) -> Grid {
        let cells = || rows.iter().flat_map(|&i| self.row(i as usize));
        let mut out = Grid {
            text: String::with_capacity(cells().map(str::len).sum()),
            cells: Vec::with_capacity(cells().count()),
            rows: Vec::with_capacity(rows.len()),
        };
        for &i in rows {
            if out.push(self.row(i as usize)).is_none() {
                break; // the same rows over and over, past 4 GB
            }
        }
        out
    }

    /// How many rows there are.
    pub fn len(&self) -> usize {
        self.rows.len()
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// How many cells it has room for, those that rows no longer have counted
    /// too.
    pub fn cells(&self) -> usize {
        self.cells.len()
    }

    fn range(&self, row: usize) -> Range<usize> {
        self.rows.get(row).copied().unwrap_or_default().range()
    }

    /// Where the text of a cell is, that of an empty one when the row is too
    /// short to have it.
    pub fn at(&self, row: usize, col: usize) -> Span {
        let cells = self.cells.get(self.range(row)).unwrap_or_default();
        cells.get(col).copied().unwrap_or_default()
    }

    pub fn text(&self, at: Span) -> &str {
        self.text.get(at.range()).unwrap_or_default()
    }

    /// A row's cell, or "" when the row is short.
    pub fn cell(&self, row: usize, col: usize) -> &str {
        self.text(self.at(row, col))
    }

    pub fn row(&self, row: usize) -> impl ExactSizeIterator<Item = &str> + Clone {
        let cells = self.cells.get(self.range(row)).unwrap_or_default();
        cells.iter().map(|&at| self.text(at))
    }

    /// Adds text for [`Grid::put`] to give to cells, however many.
    pub fn add(&mut self, text: &str) -> Option<Span> {
        let at = Span::new(self.text.len(), text.len())?;
        self.text.push_str(text);
        Some(at)
    }

    /// Makes a row of the cells from this one on.
    fn end_row(&mut self, from: usize) -> Option<()> {
        self.rows.push(Span::new(from, self.cells.len() - from)?);
        Some(())
    }

    /// Adds a row after the others.
    pub fn push<'a>(&mut self, row: impl Iterator<Item = &'a str>) -> Option<()> {
        let from = self.cells.len();
        for v in row {
            let at = self.add(v)?;
            self.cells.push(at);
        }
        self.end_row(from)
    }

    /// Gives the cells of a row other text, as many of them as it has. What
    /// was there keeps its memory.
    pub fn replace<'a>(&mut self, row: usize, with: impl Iterator<Item = &'a str>) -> Option<()> {
        for (cell, v) in self.range(row).zip(with) {
            let at = self.add(v)?;
            *self.cells.get_mut(cell)? = at;
        }
        Some(())
    }

    /// Gives a cell other text. A row too short to have it stays as it is.
    pub fn put(&mut self, row: usize, col: usize, text: Span) {
        let range = self.range(row);
        if let Some(at) = self.cells.get_mut(range).and_then(|c| c.get_mut(col)) {
            *at = text;
        }
    }

    /// Gives a row empty cells at its end until it has this many. None, with
    /// nothing changed, when that takes more than `most` [cells](Grid::cells)
    /// in all: the ones the row had before are left unused.
    pub fn widen(&mut self, row: usize, cells: usize, most: usize) -> Option<()> {
        let was = self.range(row);
        if cells <= was.len() {
            return Some(());
        }
        let from = self.cells.len();
        let wide = Span::new(from, cells)?;
        if wide.range().end > most {
            return None;
        }
        self.cells.extend_from_within(was);
        self.cells.resize(wide.range().end, Span::default());
        *self.rows.get_mut(row)? = wide;
        Some(())
    }

    /// Leaves a column out.
    pub fn drop_column(&mut self, col: usize) {
        for row in &mut self.rows {
            let cells = row.range();
            if col < cells.len() {
                self.cells
                    .copy_within(cells.start + col + 1..cells.end, cells.start + col);
                row.len -= 1;
            }
        }
    }

    /// Leaves out the rows that `keep` says no to, asked of each in order.
    pub fn retain(&mut self, mut keep: impl FnMut(&Grid, usize) -> bool) {
        let kept: Vec<Span> = (0..self.rows.len())
            .filter(|&i| keep(self, i))
            .filter_map(|i| self.rows.get(i).copied())
            .collect();
        self.rows = kept;
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn grid(csv: &str) -> Grid {
        Grid::read(csv::Reader::new(csv.as_bytes())).unwrap()
    }

    fn rows(grid: &Grid) -> Vec<Vec<&str>> {
        (0..grid.len()).map(|i| grid.row(i).collect()).collect()
    }

    #[test]
    fn holds_the_cells_of_a_table() {
        let t = grid("a,b,c\n1,\"x,\ny\",\n2\n\n,é\n");
        assert_eq!(
            rows(&t),
            [
                vec!["a", "b", "c"],
                vec!["1", "x,\ny", ""],
                vec!["2"],
                vec!["", "é"]
            ]
        );
        assert_eq!(
            (t.cell(1, 1), t.cell(2, 1), t.cell(9, 0)),
            ("x,\ny", "", "")
        );
        // It counted 6 commas and 7 lines, and took no more room than that.
        assert!(t.cells.capacity() <= 13 && t.rows.capacity() <= 7);
        assert_eq!(
            Grid::read(csv::Reader::new(b"a\nb\"\n")).unwrap_err(),
            "parse error on line 2, column 2: bare \" in non-quoted-field"
        );
        assert!(grid("").is_empty());
    }

    #[test]
    fn some_rows_stand_alone() {
        let t = grid("a,b\n1,22\n3\n\n,é\n");
        assert_eq!(t.bytes(), 1 + 1 + 1 + 2 + 1 + 2 + 8 * (7 + 4));
        let some = t.only(&[3, 1, 9]);
        assert_eq!(rows(&some), [vec!["", "é"], vec!["1", "22"], vec![]]);
        assert_eq!(some.text.capacity(), 5);
        assert_eq!(some.bytes(), 5 + 8 * (4 + 3));
        assert_eq!(
            [3, 1, 9].map(|i| t.bytes_of(i)).iter().sum::<usize>(),
            some.bytes()
        );
    }

    #[test]
    fn changes_cells_in_place() {
        let mut t = grid("a,b,c\n1,2,3\n4\n5,6,7\n");
        let x = t.add("filled").unwrap();
        t.put(1, 1, x);
        t.put(2, 1, x);
        assert_eq!(t.cell(2, 1), "", "a short row has no such cell");
        assert!(t.widen(2, 2, 9).is_none(), "ten cells already");
        t.widen(2, 2, 12).unwrap();
        t.widen(2, 1, 0).unwrap();
        t.put(2, 1, x);
        assert_eq!(
            rows(&t)[1..3],
            [vec!["1", "filled", "3"], vec!["4", "filled"]]
        );
        t.drop_column(1);
        assert_eq!(
            rows(&t),
            [vec!["a", "c"], vec!["1", "3"], vec!["4"], vec!["5", "7"]]
        );
        t.retain(|t, row| t.cell(row, 1) != "3");
        assert_eq!(rows(&t), [vec!["a", "c"], vec!["4"], vec!["5", "7"]]);
    }

    #[test]
    fn puts_a_row_in_place_of_another() {
        let mut t = Grid::default();
        for row in ["a", "b", "c"] {
            t.push([row, "1"].into_iter()).unwrap();
        }
        t.replace(1, ["d", "2"].into_iter()).unwrap();
        t.replace(3, ["e", "3"].into_iter()).unwrap();
        assert_eq!(rows(&t), [["a", "1"], ["d", "2"], ["c", "1"]]);
        assert_eq!(t.cells(), 6, "the cells are used again");
    }

    #[test]
    fn reaches_four_gigabytes() {
        assert!(Span::new(u32::MAX as usize - 1, 1).is_some());
        assert!(Span::new(u32::MAX as usize, 1).is_none());
        assert!(Span::new(usize::MAX, 1).is_none());
    }
}
