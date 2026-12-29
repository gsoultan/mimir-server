// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What a solution makes of its answered rows (internal/api's
//! solutionshape.go, solutionplan.go and solutionnearby.go): the rows
//! themselves, ranked, summed up, only the ones to look at, given out to
//! people, planned over days, the best items for each id, a timeline for
//! each id, or sorted into groups. No database and no waiting here: a
//! [`Shape`] is made of a result's settings, and makes the result of rows
//! read one at a time.
//!
//! A table, and alerts in the list's order, pass through without being
//! held. Every other shape holds at most [`MAX_ROWS`] rows.

mod alike;
mod assign;
mod best;
mod cells;
mod groups;
mod held;
mod listing;
mod offers;
mod people;
mod place;
mod plan;
mod ready;
mod route;
mod similar;
mod summary;
#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests;
mod timeline;
mod wording;

use std::path::Path;
use std::sync::Arc;

use serde_json::Value;

pub use self::cells::number;
pub use self::people::COMPANY_DAYS_OFF;
pub use self::ready::shape_name;
pub use self::timeline::Expanded;
pub use super::lists::{List, Lists};

use self::cells::Ticks;
use self::ready::{Columns, Make};
use crate::csv::Record;

/// Rows a shape that sorts or groups holds. Go's `maxShapeRows`.
pub const MAX_ROWS: usize = 2_000_000;

/// Rows read one at a time.
pub trait Source {
    /// The next row; none after the last.
    ///
    /// # Errors
    /// Why the rows can't be read further, for people.
    fn next(&mut self) -> Result<Option<Vec<String>>, String>;
}

impl<F: FnMut() -> Result<Option<Vec<String>>, String>> Source for F {
    fn next(&mut self) -> Result<Option<Vec<String>>, String> {
        self()
    }
}

/// Rows on their way through, which may read from what lives for `'a`.
pub type Stream<'a> = Box<dyn Source + Send + 'a>;

/// Asked now and then whether to stop.
pub type Stop<'a> = &'a (dyn Fn() -> bool + Sync);

/// Rows an iterator makes.
struct Each<I>(I);

impl<I: Iterator<Item = Vec<String>>> Source for Each<I> {
    fn next(&mut self) -> Result<Option<Vec<String>>, String> {
        Ok(self.0.next())
    }
}

/// `rows`, one at a time. Go's `sliceRows`.
pub fn given(rows: Vec<Vec<String>>) -> Stream<'static> {
    stream(rows.into_iter())
}

fn stream<'a>(rows: impl Iterator<Item = Vec<String>> + Send + 'a) -> Stream<'a> {
    Box::new(Each(rows))
}

/// The rows of a CSV file after its header.
struct FileRows {
    rows: crate::rows::Rows,
    row: Record,
}

impl Source for FileRows {
    fn next(&mut self) -> Result<Option<Vec<String>>, String> {
        match self.rows.next(&mut self.row) {
            Ok(true) => Ok(Some(self.row.fields().to_vec())),
            Ok(false) => Ok(None),
            Err(_) => Err("The rows can't be read.".into()),
        }
    }
}

/// A result made: its header, its rows, and what it found besides.
pub struct Shaped<'a> {
    pub header: Vec<String>,
    /// The rows, made as they are read.
    pub rows: Stream<'a>,
    /// The column people look results up by, if any.
    pub key: Option<usize>,
    /// What is kept with the run besides its rows, for people.
    pub notes: Option<Value>,
}

/// A solution's result settings, checked against the columns of its
/// answered rows and ready to make a result of them.
pub struct Shape {
    columns: Columns,
    make: Make,
}

impl Shape {
    /// The shape `result`, the "result" of a solution's steps as saved,
    /// asks for. `columns` are the answered rows', the first `own` of them
    /// the list's; `main` is the one that is the answer, and `lists` are
    /// the solution's other lists. Go's `newShape`.
    ///
    /// # Errors
    /// Which setting doesn't fit and what to do about it, for people.
    pub fn new(
        result: &Value,
        columns: &[String],
        own: usize,
        main: &str,
        lists: Arc<Lists>,
    ) -> Result<Shape, String> {
        let (columns, make) =
            ready::ready(super::steps::result_of(result), columns, own, main, &lists)?;
        Ok(Shape { columns, make })
    }

    /// The column with each row's id, among the answered rows' columns.
    pub fn key(&self) -> Option<usize> {
        self.columns.key
    }

    /// The periods a timeline asks about; none for the other shapes, whose
    /// rows are asked about as they are. When there are any, the rows to
    /// ask about come from [`Shape::expand`].
    pub fn periods(&self) -> &[String] {
        match &self.make {
            Make::Timeline(t) => &t.periods,
            _ => &[],
        }
    }

    /// The rows a timeline asks about, made of the list's own. Go's
    /// `expandTimeline`.
    ///
    /// # Errors
    /// Why there are none, for people, or that it was told to stop.
    pub fn expand(&self, next: Stream<'_>, stop: Stop<'_>) -> Result<Expanded, String> {
        match &self.make {
            Make::Timeline(t) => t.expand(&self.columns, next, stop),
            _ => Err("Only a timeline makes rows to ask about".into()),
        }
    }

    /// Makes the result of `next`, the answered rows. It gives up soon
    /// after `stop` says so, also while the result's rows are read.
    ///
    /// # Errors
    /// Why no result can be made, for people.
    pub fn apply<'a>(&self, next: Stream<'a>, stop: Stop<'a>) -> Result<Shaped<'a>, String> {
        let next = Reader {
            next,
            ticks: Ticks::new(stop),
        };
        let cols = &self.columns;
        match &self.make {
            Make::Table => Ok(listing::table(cols, next)),
            Make::Ranked(r) => r.apply(cols, next),
            Make::Summary(s) => s.apply(cols, next),
            Make::Alerts(a) => a.apply(cols, next),
            Make::Assign(a) => a.apply(cols, next),
            Make::Plan(p) => p.apply(cols, next),
            Make::Best(b) => b.apply(cols, next),
            Make::Similar(s) => s.apply(cols, next),
            Make::Timeline(t) => t.apply(cols, next),
            Make::Groups(g) => g.apply(cols, next),
        }
    }

    /// Makes the result of the CSV file a run kept every answered row in.
    /// Go's `applyFile`. Reading waits for the disk: not on a core.
    ///
    /// # Errors
    /// As [`Shape::apply`], or that the file can't be read.
    pub fn apply_file<'a>(&self, path: &Path, stop: Stop<'a>) -> Result<Shaped<'a>, String> {
        let (_, rows) =
            crate::rows::Rows::open(path).map_err(|_| "The results couldn't be read.")?;
        let rows = FileRows {
            rows,
            row: Record::default(),
        };
        self.apply(Box::new(rows), stop)
    }
}

/// The answered rows, asking whether to stop every so many.
struct Reader<'a> {
    next: Stream<'a>,
    ticks: Ticks<'a>,
}

impl Source for Reader<'_> {
    fn next(&mut self) -> Result<Option<Vec<String>>, String> {
        self.ticks.tick(1)?;
        self.next.next()
    }
}
