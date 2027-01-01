// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Teaching a model from a whole table at once, as trees and straight lines
//! learn, rather than a network step by step.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::{self, Thread};
use std::time::Duration;

use ferrostat::linalg::Matrix;
use ferrostat::ml::Group;
use ferrostat::watch::{self, Watcher};
use mimir_data::gorand::{Pcg, Rand};
use mimir_data::schema::{encode_row, Column, Detector, ID, PHOTO};

use crate::error::{Error, Result};
use crate::kinds;
use crate::kinds::scenes::{Boxed, Scored};
use crate::kinds::trees::Folded;
use crate::module::Module;
use crate::rules::Rules;
use crate::sheet::Sheet;
use crate::tensors::Tensors;

/// Who watches a fit: it is told how far it is, and may stop it.
pub trait Watch: Sync {
    /// done of total steps are finished.
    fn progress(&self, _done: usize, _total: usize) {}
    /// Whether to stop.
    fn stopped(&self) -> bool {
        false
    }
    /// The most bytes a run may hold of what it learns from and work with
    /// at once; None for no limit.
    fn budget(&self) -> Option<usize> {
        None
    }
    /// The most bytes the numbers of its next step may take now, less than
    /// usual while memory is short; None for no limit. It is asked before
    /// each step.
    fn room(&self) -> Option<usize> {
        None
    }
}

/// Nobody does.
pub struct Unwatched;

impl Watch for Unwatched {}

/// Fails when w says to stop.
pub fn go_on(w: &dyn Watch) -> Result<()> {
    if w.stopped() {
        return Err(Error::Stopped);
    }
    Ok(())
}

/// Passes on a wish to stop, but no progress.
pub(crate) struct Quiet<'a>(pub &'a dyn Watch);

impl Watch for Quiet<'_> {
    fn stopped(&self) -> bool {
        self.0.stopped()
    }

    fn budget(&self) -> Option<usize> {
        self.0.budget()
    }

    fn room(&self) -> Option<usize> {
        self.0.room()
    }
}

/// How often a fit under way is looked at.
const LOOK: Duration = Duration::from_millis(100);

/// How far a fit is, and whether to stop it.
#[derive(Default)]
struct Going {
    /// How many of its steps are done, of how many.
    at: Mutex<(usize, usize)>,
    stop: AtomicBool,
    over: AtomicBool,
}

impl Going {
    fn at(&self) -> (usize, usize) {
        *self.at.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Watcher for Going {
    fn progress(&self, done: usize, total: usize) {
        *self.at.lock().unwrap_or_else(PoisonError::into_inner) = (done, total);
    }

    fn stop(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }
}

/// Ends the looking when the fit ends, however it does.
struct Over<'a>(&'a Going, &'a Thread);

impl Drop for Over<'_> {
    fn drop(&mut self) {
        self.0.over.store(true, Ordering::Release);
        self.1.unpark();
    }
}

/// Runs f, one fit of ferrostat's, for w: w hears how far it is while it
/// runs, and once w says to stop it ends within moments, rather than when
/// it is done. Without this a large forest could keep a run going for
/// minutes after someone stopped it.
pub fn tended<T>(w: &dyn Watch, f: impl FnOnce() -> Result<T>) -> Result<T> {
    go_on(w)?;
    let going = Arc::new(Going::default());
    thread::scope(|s| {
        // ferrostat keeps its watcher for as long as it likes, so it can't
        // hold w; a thread that looks now and then carries word between.
        let look = thread::Builder::new()
            .name("mimir-tends".into())
            .spawn_scoped(s, || {
                let mut told = (0, 0);
                while !going.over.load(Ordering::Acquire) {
                    thread::park_timeout(LOOK);
                    if w.stopped() {
                        going.stop.store(true, Ordering::Relaxed);
                    }
                    let at = going.at();
                    if at != told && !going.over.load(Ordering::Acquire) {
                        told = at;
                        w.progress(at.0, at.1);
                    }
                }
            });
        let Ok(look) = look else {
            return f(); // no thread to spare: the fit goes unwatched
        };
        let _over = Over(&going, look.thread());
        watch::with(going.clone(), f)
    })
}

/// Counts one stage of a fit as part of the whole: its own progress, from
/// 0 to 1, moves the whole from step `at` to `at + 1` of `of`.
pub struct Stage<'a> {
    pub of: usize,
    pub at: usize,
    pub whole: &'a dyn Watch,
}

impl Watch for Stage<'_> {
    fn progress(&self, done: usize, total: usize) {
        let total = total.max(1);
        self.whole
            .progress(self.at * total + done.min(total), self.of * total);
    }

    fn stopped(&self) -> bool {
        self.whole.stopped()
    }

    fn budget(&self) -> Option<usize> {
        self.whole.budget()
    }

    fn room(&self) -> Option<usize> {
        self.whole.room()
    }
}

/// What a table model answers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Task {
    /// A number.
    Regression,
    /// One of this many categories.
    Classification(usize),
}

impl Task {
    /// How many categories; 0 for a number.
    pub fn classes(self) -> usize {
        match self {
            Task::Regression => 0,
            Task::Classification(k) => k,
        }
    }
}

/// Rows of numbers and their answers.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Data {
    /// The rows end to end, `features` numbers each; NaN is missing.
    pub x: Vec<f32>,
    pub features: usize,
    /// Each row's answer: a number, or its category's place.
    pub y: Vec<f32>,
}

impl Data {
    pub fn rows(&self) -> usize {
        self.x.len().checked_div(self.features).unwrap_or(0)
    }

    pub fn row(&self, i: usize) -> &[f32] {
        self.x
            .get(i * self.features..(i + 1) * self.features)
            .unwrap_or_default()
    }

    /// The rows at these places.
    pub fn take(&self, rows: &[usize]) -> Data {
        let mut out = Data {
            x: Vec::with_capacity(rows.len() * self.features),
            features: self.features,
            y: Vec::with_capacity(rows.len()),
        };
        for &i in rows {
            out.x.extend_from_slice(self.row(i));
            out.y.push(self.y.get(i).copied().unwrap_or_default());
        }
        out
    }

    /// Parts the rows at random into those to learn from and the share kept
    /// aside, the same way for the same seed.
    pub fn split(&self, aside: f64, seed: u64) -> (Data, Data) {
        let n = self.rows();
        let perm = Rand::new(Pcg::new(seed, 0x73_706c_6974)).perm(n);
        let mut k = (aside * n as f64).round() as usize;
        if n >= 2 {
            k = k.clamp(1, n - 1);
        }
        let (held, train) = perm.split_at(k.min(n));
        (self.take(train), self.take(held))
    }

    /// The rows as ferrostat reads them.
    pub fn matrix(&self) -> Result<Matrix> {
        matrix(&self.x, self.features)
    }

    /// The answers as numbers.
    pub fn values(&self) -> Vec<f64> {
        self.y.iter().map(|&v| f64::from(v)).collect()
    }

    /// The answers as places of categories.
    pub fn labels(&self) -> Vec<usize> {
        self.y.iter().map(|&v| v.max(0.0) as usize).collect()
    }
}

/// Rows of width numbers, end to end, as ferrostat reads them.
pub fn matrix(x: &[f32], width: usize) -> Result<Matrix> {
    let rows = x.len().checked_div(width).unwrap_or(0);
    Ok(Matrix::from_vec(
        rows,
        width,
        x.iter().map(|&v| f64::from(v)).collect(),
    )?)
}

/// What a learner knows of a table beyond its numbers.
#[derive(Clone, Default)]
pub struct Inputs<'a> {
    /// The columns the numbers come from; empty when unknown.
    pub columns: &'a [Column],
    pub rules: Rules,
    /// Above 1, how many workers share the rows, each fitting a model to
    /// its share that [`Learner::merge`] then makes one of, or, with a
    /// group, growing one model together.
    pub parts: usize,
    /// The workers to grow one model with.
    pub group: Option<&'a dyn Group>,
    /// How many bytes the model may take while it is made, kept and opened
    /// again; 0 for no bound, and the same for every member of a group. Trees
    /// keep to it, and so does what a support vector machine remembers of its
    /// rows. The other kinds' models follow from their table, which is no larger
    /// than its reader let it be.
    pub room: usize,
}

/// A day, or days in a row, nobody works.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DayOff {
    /// The first and last, as days since 1970.
    pub first: i64,
    pub last: i64,
    pub name: String,
}

/// A table as text, for a learner that reads the cells themselves.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Cells {
    pub header: Vec<String>,
    /// Each row's cells, in the header's order.
    pub rows: Sheet,
    /// The column picked as the answer; its meaning is the kind's.
    pub target: String,
    /// More columns to answer beside it.
    pub also: Vec<String>,
    /// The column kinds the table was first read with.
    pub kinds: HashMap<String, String>,
    /// How many groups to make; under 2 for the number that fits best.
    pub groups: usize,
    /// Days nobody works, past and coming.
    pub days_off: Vec<DayOff>,
    /// How many bytes trees of many answers may take, as [`Inputs::room`].
    pub room: usize,
}

impl Cells {
    /// The cells of column j, trimmed.
    pub fn column(&self, j: usize) -> Vec<&str> {
        self.rows.iter().map(|r| r.cell(j)).collect()
    }

    /// Where the column called name is.
    pub fn find(&self, name: &str) -> Option<usize> {
        self.header.iter().position(|h| h == name)
    }

    /// Every column's place.
    pub fn all(&self) -> Vec<usize> {
        (0..self.header.len()).collect()
    }

    /// Finds the kinds of the columns at idx and turns every row into
    /// their numbers. A photo column, and an id, are left out.
    pub fn encode(&self, idx: &[usize]) -> (Vec<Column>, Vec<f32>) {
        let read = self.read(idx);
        let x = read.numbers(&self.rows);
        (read.columns, x)
    }

    /// Finds the kinds of the columns at idx, a photo column and an id left
    /// out.
    pub(crate) fn read(&self, idx: &[usize]) -> Read {
        let names: Vec<String> = idx
            .iter()
            .map(|&j| self.header.get(j).cloned().unwrap_or_default())
            .collect();
        let mut d = Detector::new(&names, &self.kinds);
        for r in &self.rows {
            for (k, &j) in idx.iter().enumerate() {
                d.add(k, r.cell(j));
            }
        }
        let cols = d.columns(|add| {
            for r in &self.rows {
                for (k, &j) in idx.iter().enumerate() {
                    add(k, r.cell(j));
                }
            }
        });
        let (columns, at) = cols
            .into_iter()
            .zip(idx.iter().copied())
            .filter(|(c, _)| c.kind != PHOTO && c.kind != ID)
            .unzip();
        Read { columns, at }
    }
}

/// Columns of a table and how their cells become numbers.
pub(crate) struct Read {
    pub columns: Vec<Column>,
    /// Where each is in the table.
    at: Vec<usize>,
}

impl Read {
    /// How many numbers a row becomes.
    pub fn width(&self) -> usize {
        self.columns.iter().map(Column::width).sum()
    }

    /// The numbers of these rows, end to end.
    pub fn numbers(&self, rows: &Sheet) -> Vec<f32> {
        let mut x = Vec::with_capacity(rows.len() * self.width());
        for r in rows {
            let cells: Vec<String> = self.at.iter().map(|&j| r.cell(j).to_owned()).collect();
            encode_row(&mut x, &self.columns, &cells, |_| {});
        }
        x
    }
}

/// What fitting a table's numbers made: the model's weights, with its
/// shape noted.
pub type Made = Tensors;

/// What fitting a table's cells, or photos, made.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Learned {
    /// The model's weights, with its shape noted.
    pub model: Tensors,
    /// What a question to the model names, and what it answers.
    pub columns: Vec<Column>,
    pub labels: Vec<String>,
    /// How well it does on rows it didn't learn from, when it has a way
    /// to know; 0 otherwise.
    pub accuracy: f64,
    pub mae: f64,
    /// What only the fit knows of the run's report, as the report's JSON
    /// keeps it: "groups" for a grouping's pictures, say.
    pub report: serde_json::Map<String, serde_json::Value>,
}

/// A photo to learn from, as [`crate::media::photo`] reads one, and the class
/// it is of.
pub type Shot<'a> = (&'a [u8], usize);

/// How a kind learns.
pub enum How {
    /// From a table's numbers and answers.
    Table(fn(&Data, Task, &Inputs<'_>, &dyn Watch) -> Result<Made>),
    /// From its cells.
    Cells(ByCells),
    /// From photos alone.
    Photos(fn(&[Shot<'_>], &dyn Watch) -> Result<Made>),
    /// From photos and what is where in them, gone over so many times.
    Boxes(fn(&Boxed, usize, &dyn Watch) -> Result<Scored>),
}

/// How a kind learns from a table's cells.
#[derive(Clone, Copy)]
pub struct ByCells {
    pub learn: fn(&Cells, &dyn Watch) -> Result<Learned>,
    /// What it would make of them, for whoever has to know what that takes
    /// before it is made. Nothing for a table it can't learn from.
    pub makes: fn(&Cells) -> Makes,
    /// Which rows to learn from when there is no room for all of them.
    pub keeps: fn(&Cells) -> Keeps,
}

/// What a kind makes of a table's cells, which is what its memory follows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Makes {
    /// How many rows become numbers, and how many numbers each becomes.
    pub rows: usize,
    pub width: usize,
    /// What trees read as one column each of these.
    pub folded: Folded,
    /// How much it holds beside them, in whatever its memory follows: a place
    /// for each two of its items, say, or for each step of its series.
    pub beside: usize,
}

/// Which rows of a table to keep when not all of them can be.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Keeps {
    /// Some from all over the table.
    Any,
    /// The same, but each answer in this column keeps its share.
    Shares(usize),
    /// From all over the table too, but all rows that say the same in this
    /// column or none of them, such as those of one order.
    Whole(usize),
    /// The latest ones: those with the highest of these, one for each row, such
    /// as its day. Rows with the same stay together.
    Latest(Vec<i64>),
    /// Those at the top of the table.
    First,
}

/// Makes one model of a few, each weighed.
pub type Merge = fn(&[Tensors], &[f64]) -> Result<Made>;

/// How a kind is taught, and its models opened again.
pub struct Learner {
    pub how: How,
    /// Opens the model of this shape that the weights hold.
    pub build: fn(&str, &Tensors) -> Result<Arc<dyn Module>>,
    /// Makes one model of models learned from separate shares of the
    /// rows, each weighed by its rows.
    pub merge: Option<Merge>,
    /// Some of the rows are kept back to know when to stop.
    pub holds_back: bool,
}

/// The share of a table boosting keeps aside to know when more trees stop
/// helping.
pub const HOLD_BACK: f64 = 0.1;

impl Learner {
    /// How the kind called name learns; None for a network or a whole
    /// file.
    pub fn of(name: &str) -> Option<&'static Learner> {
        kinds::learner(name)
    }

    /// About how many of rows are kept back, and so not learned from.
    pub fn held_back(&self, rows: usize) -> usize {
        if !self.holds_back || rows < 50 {
            return 0;
        }
        ((HOLD_BACK * rows as f64).round() as usize).clamp(1, rows - 1)
    }
}
