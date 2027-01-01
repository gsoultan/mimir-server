// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The rows of a table as text, for the kinds that read its cells.

use std::fmt;
use std::ops::Range;
use std::sync::Arc;

use mimir_data::grid::Grid;

/// The rows of a table as text, held once however often it is copied or
/// narrowed to some of them. It takes the text and eight bytes a cell (see
/// [`Grid`]), and four more for each row it was narrowed to.
#[derive(Clone, Default)]
pub struct Sheet {
    all: Arc<Grid>,
    /// Where its rows are among all of them, in its order; None when it has
    /// all of them.
    some: Option<Arc<[u32]>>,
}

/// One row of a [`Sheet`].
#[derive(Clone, Copy)]
pub struct Row<'a> {
    all: &'a Grid,
    at: usize,
}

impl Sheet {
    pub fn len(&self) -> usize {
        self.some.as_ref().map_or(self.all.len(), |s| s.len())
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Where row i is among all of them.
    fn place(&self, i: usize) -> Option<u32> {
        match &self.some {
            Some(some) => some.get(i).copied(),
            None => u32::try_from(i).ok().filter(|_| i < self.all.len()),
        }
    }

    pub fn get(&self, i: usize) -> Option<Row<'_>> {
        let at = self.place(i)? as usize;
        Some(Row { all: &self.all, at })
    }

    pub fn iter(&self) -> Rows<'_> {
        Rows {
            of: self,
            left: 0..self.len(),
        }
    }

    /// The rows at these places only, in this order.
    pub fn only(&self, rows: &[usize]) -> Sheet {
        Sheet {
            all: Arc::clone(&self.all),
            some: Some(rows.iter().filter_map(|&i| self.place(i)).collect()),
        }
    }

    /// The same rows without the memory of the others.
    pub fn alone(&self) -> Sheet {
        match &self.some {
            Some(some) => self.all.only(some).into(),
            None => self.clone(),
        }
    }

    /// How much memory its rows take, in bytes, [alone](Sheet::alone).
    pub fn bytes(&self) -> usize {
        match &self.some {
            Some(some) => some.iter().map(|&i| self.all.bytes_of(i as usize)).sum(),
            None => self.all.bytes(),
        }
    }
}

impl<'a> Row<'a> {
    /// What it says in column j, as it was written; None when it is too short
    /// to have one.
    pub fn get(self, j: usize) -> Option<&'a str> {
        (j < self.len()).then(|| self.all.cell(self.at, j))
    }

    /// What it says in column j, trimmed, and nothing when it is too short to
    /// have one.
    pub fn cell(self, j: usize) -> &'a str {
        self.all.cell(self.at, j).trim()
    }

    /// How many cells it has.
    pub fn len(self) -> usize {
        self.all.row(self.at).len()
    }

    pub fn is_empty(self) -> bool {
        self.len() == 0
    }

    pub fn iter(self) -> impl ExactSizeIterator<Item = &'a str> + Clone {
        self.all.row(self.at)
    }
}

/// The rows of a [`Sheet`], one after the other.
#[derive(Clone)]
pub struct Rows<'a> {
    of: &'a Sheet,
    left: Range<usize>,
}

impl<'a> Iterator for Rows<'a> {
    type Item = Row<'a>;

    fn next(&mut self) -> Option<Row<'a>> {
        self.of.get(self.left.next()?)
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.left.size_hint()
    }
}

impl ExactSizeIterator for Rows<'_> {}

impl<'a> IntoIterator for &'a Sheet {
    type Item = Row<'a>;
    type IntoIter = Rows<'a>;

    fn into_iter(self) -> Rows<'a> {
        self.iter()
    }
}

impl From<Grid> for Sheet {
    fn from(all: Grid) -> Sheet {
        Sheet {
            all: Arc::new(all),
            some: None,
        }
    }
}

/// Holds these rows. A table over 4 GB, which no file here comes near, ends
/// where that is.
impl<R: IntoIterator<Item: AsRef<str>>> FromIterator<R> for Sheet {
    fn from_iter<T: IntoIterator<Item = R>>(rows: T) -> Sheet {
        let mut all = Grid::default();
        for row in rows {
            let row: Vec<_> = row.into_iter().collect();
            if all.push(row.iter().map(AsRef::as_ref)).is_none() {
                break;
            }
        }
        all.into()
    }
}

impl PartialEq for Sheet {
    fn eq(&self, other: &Sheet) -> bool {
        let same = |(a, b): (Row<'_>, Row<'_>)| a.iter().eq(b.iter());
        self.len() == other.len() && self.iter().zip(other).all(same)
    }
}

impl fmt::Debug for Sheet {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list().entries(self).finish()
    }
}

impl fmt::Debug for Row<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list().entries(self.iter()).finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn holds_rows_once() {
        let all: Sheet = [vec![" a ", "1"], vec!["b"], vec![]].into_iter().collect();
        assert_eq!(format!("{all:?}"), r#"[[" a ", "1"], ["b"], []]"#);
        let row = all
            .get(0)
            .map(|r| (r.get(0), r.cell(0), r.get(1), r.get(2)));
        assert_eq!(row, Some((Some(" a "), "a", Some("1"), None)));
        assert_eq!(all.get(1).map(|r| (r.cell(1), r.len())), Some(("", 1)));
        assert!(all.get(3).is_none() && all.get(2).is_some_and(Row::is_empty));

        let some = all.only(&[1, 0, 9]);
        assert_eq!(format!("{some:?}"), r#"[["b"], [" a ", "1"]]"#);
        assert_eq!(some.only(&[1]), [[" a ", "1"]].into_iter().collect());
        assert_eq!(some.iter().map(|r| r.cell(0)).collect::<String>(), "ba");
        assert_ne!(some, all);
        assert!(Arc::ptr_eq(&all.all, &some.all), "the text isn't copied");
        assert_eq!(some.alone(), some);
        assert!(some.alone().some.is_none());
        assert_eq!(some.bytes(), some.alone().bytes());
        assert!(some.bytes() < all.bytes());
        assert!(Sheet::default().is_empty() && all.only(&[]).is_empty());
    }
}
