// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The examples a model learns from or is scored on, in batches, and what is
//! kept aside for scoring.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use ferrostat::data::{Batch, Dataset, Targets};
use ferrostat::tensor::Shape;
use mimir_arch::learner::Shot;
use mimir_data::gorand::{Pcg, Rand};

use crate::alike::Look;
use crate::error::{Error, Result};
use crate::held::Held;
use crate::load::stats;

/// The numbers of every example of a source, kept as small as they came:
/// photos and sounds stay bytes until a batch of them is read, and may be on
/// the disk.
#[derive(Clone, Debug, PartialEq)]
pub enum Inputs {
    /// Rows of numbers, end to end.
    Rows { x: Vec<f32>, width: usize },
    /// Photos, and a row of numbers beside each when width isn't 0.
    Photos {
        pixels: Held,
        size: usize,
        x: Vec<f32>,
        width: usize,
    },
    /// Sounds, as samples of two bytes, the lower one first.
    Sounds { samples: Held, size: usize },
}

impl Inputs {
    /// How many numbers one example has.
    pub fn width(&self) -> usize {
        match self {
            Inputs::Rows { width, .. } => *width,
            Inputs::Photos { size, width, .. } => size + width,
            Inputs::Sounds { size, .. } => *size,
        }
    }

    /// The bytes they all take in memory.
    fn bytes(&self) -> usize {
        match self {
            Inputs::Rows { x, .. } => size_of_val(x.as_slice()),
            Inputs::Photos { pixels, x, .. } => pixels.memory() + size_of_val(x.as_slice()),
            Inputs::Sounds { samples, .. } => samples.memory(),
        }
    }

    /// Appends the numbers of example i.
    fn write(&self, i: usize, out: &mut Vec<f32>) {
        match self {
            Inputs::Rows { x, width } => out.extend_from_slice(part(x, i, *width)),
            Inputs::Photos {
                pixels,
                size,
                x,
                width,
            } => {
                let dots = part(pixels, i, *size);
                out.extend(dots.iter().map(|&v| f32::from(v) / 255.0));
                out.extend_from_slice(part(x, i, *width));
            }
            Inputs::Sounds { samples, size } => {
                let one = part(samples, i, *size * SAMPLE).as_chunks::<SAMPLE>().0;
                let samples = one.iter().map(|&s| i16::from_le_bytes(s));
                out.extend(samples.map(|s| f32::from(s) / f32::from(i16::MAX)));
            }
        }
    }
}

/// The bytes of a sample of a sound.
pub(crate) const SAMPLE: usize = size_of::<i16>();

/// The i-th run of width items.
pub(crate) fn part<T>(v: &[T], i: usize, width: usize) -> &[T] {
    v.get(i * width..(i + 1) * width).unwrap_or_default()
}

/// What each example should give.
#[derive(Clone, Debug, PartialEq)]
pub enum Answers {
    /// The place of its label.
    Labels(Vec<usize>),
    Numbers(Vec<f32>),
}

impl Answers {
    /// The label of example i; None for numbers.
    pub fn label(&self, i: usize) -> Option<usize> {
        match self {
            Answers::Labels(y) => y.get(i).copied(),
            Answers::Numbers(_) => None,
        }
    }

    /// The answer of example i as a number, a label as its place.
    pub fn number(&self, i: usize) -> f32 {
        match self {
            Answers::Labels(y) => y.get(i).map_or(0.0, |&c| c as f32),
            Answers::Numbers(y) => y.get(i).copied().unwrap_or_default(),
        }
    }
}

/// A source's examples, before they are split.
#[derive(Clone, Debug, PartialEq)]
pub struct Pool {
    pub inputs: Inputs,
    pub answers: Answers,
}

/// Made-up examples, beside the real ones (see [`crate::balance`]).
#[derive(Debug, Default)]
struct Extra {
    x: Vec<f32>,
    labels: Vec<usize>,
}

/// Some of a source's examples, in batches whose order changes each epoch
/// and is the same for the same seed.
#[derive(Debug)]
pub struct Examples {
    source: Arc<Pool>,
    /// How many examples the source has; a row from there on is made up.
    real: usize,
    extra: Arc<Extra>,
    /// Which examples, by their place in the source.
    rows: Vec<usize>,
    /// One example's shape.
    shape: Vec<usize>,
    batch: usize,
    seed: u64,
    /// The epoch the next pass takes.
    epoch: AtomicU64,
    /// How many of the last rows are made up.
    made: usize,
    /// Examples picked for scoring that were copies of ones learned from,
    /// so aren't scored (see [`split`]).
    copies: usize,
    /// The highest ticket kept aside, when tickets said what was.
    last_ticket: u64,
    /// What says which examples of the source are kept aside first, those
    /// with the lowest; empty when only their order does (see
    /// [`Examples::hold_back`]).
    first_aside: Arc<[u64]>,
    /// Those with the same number there belong on one side.
    together: bool,
}

impl Clone for Examples {
    fn clone(&self) -> Examples {
        Examples {
            epoch: AtomicU64::new(self.epoch.load(Ordering::Relaxed)),
            ..self.of(self.rows.clone())
        }
    }
}

impl Examples {
    /// The examples of source at rows, in batches of up to batch.
    pub fn new(
        source: Arc<Pool>,
        rows: Vec<usize>,
        shape: Vec<usize>,
        batch: usize,
        seed: u64,
    ) -> Examples {
        let real = match &source.answers {
            Answers::Labels(y) => y.len(),
            Answers::Numbers(y) => y.len(),
        };
        Examples {
            source,
            real,
            extra: Arc::default(),
            batch: batch.clamp(1, rows.len().max(1)),
            rows,
            shape,
            seed,
            epoch: AtomicU64::new(0),
            made: 0,
            copies: 0,
            last_ticket: 0,
            first_aside: Arc::default(),
            together: false,
        }
    }

    /// Other rows of the same source, from the first epoch on.
    fn of(&self, rows: Vec<usize>) -> Examples {
        Examples {
            source: Arc::clone(&self.source),
            extra: Arc::clone(&self.extra),
            real: self.real,
            batch: self.batch,
            rows,
            shape: self.shape.clone(),
            seed: self.seed,
            epoch: AtomicU64::new(0),
            made: self.made,
            copies: self.copies,
            last_ticket: self.last_ticket,
            first_aside: Arc::clone(&self.first_aside),
            together: self.together,
        }
    }

    /// Parts examples to learn from once more: those to learn from, and some
    /// real ones to choose by, such as when to stop. What is chosen by the
    /// examples kept aside for scoring makes their score too good, so nothing
    /// may be.
    ///
    /// They are the next that would have been kept aside for scoring: the
    /// latest where that goes by dates, and otherwise those with the lowest
    /// tickets, so a later pass chooses by the same ones. None when there are
    /// too few to part.
    pub fn hold_back(&self) -> Option<(Examples, Examples)> {
        let real = self.rows.len() - self.made.min(self.rows.len());
        let mut n = held_back(real)?;
        let (rows, made) = self.rows.split_at_checked(real)?;
        let mut by: Vec<(u64, usize)> = rows
            .iter()
            .enumerate()
            .map(|(k, &i)| (self.first_aside.get(i).copied().unwrap_or_default(), k))
            .collect();
        if self.together {
            let numbers: Vec<u64> = by.iter().map(|b| b.0).collect();
            n = whole(&numbers, n)?;
        }
        by.select_nth_unstable(n);
        let mut held = vec![false; real];
        for &(_, k) in by.iter().take(n) {
            if let Some(h) = held.get_mut(k) {
                *h = true;
            }
        }
        let part = |want: bool| {
            let those = rows.iter().zip(&held).filter(move |(_, &h)| h == want);
            those.map(|(&i, _)| i)
        };
        let learned = part(false).chain(made.iter().copied()).collect();
        let train = Examples {
            copies: self.copies,
            ..self.some(learned, self.made)
        };
        Some((train, self.at(part(true).collect(), self.batch)))
    }

    /// Other rows of the same source, in batches of up to batch.
    pub fn at(&self, rows: Vec<usize>, batch: usize) -> Examples {
        Examples {
            batch: batch.clamp(1, rows.len().max(1)),
            made: 0,
            copies: 0,
            last_ticket: 0,
            ..self.of(rows)
        }
    }

    /// Some of these rows, the last `made` of which are made up.
    pub(crate) fn some(&self, rows: Vec<usize>, made: usize) -> Examples {
        Examples {
            made,
            ..self.at(rows, self.batch)
        }
    }

    /// How many examples there are.
    pub fn len(&self) -> usize {
        self.rows.len()
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// Which examples they are, by their place in the source.
    pub fn rows(&self) -> &[usize] {
        &self.rows
    }

    /// How many batches an epoch has.
    pub fn batches(&self) -> usize {
        self.rows.len().div_ceil(self.batch)
    }

    /// The most examples a batch holds.
    pub fn batch(&self) -> usize {
        self.batch
    }

    /// One example's shape, and how many numbers that is.
    pub fn shape(&self) -> &[usize] {
        &self.shape
    }

    pub fn width(&self) -> usize {
        self.shape.iter().product()
    }

    pub fn seed(&self) -> u64 {
        self.seed
    }

    /// Whether the answers are labels rather than numbers.
    pub fn labelled(&self) -> bool {
        matches!(self.source.answers, Answers::Labels(_))
    }

    /// How many examples are made up.
    pub fn made(&self) -> usize {
        self.made
    }

    /// How many examples picked for scoring were exact copies of ones
    /// learned from, and so aren't scored.
    pub fn copies(&self) -> usize {
        self.copies
    }

    /// Of the examples kept aside, the highest ticket any of them had (see
    /// `tickets.rs`): none with one as low is learned from. 0 when something
    /// else said which are kept aside.
    pub fn last_ticket(&self) -> u64 {
        self.last_ticket
    }

    /// Appends the numbers of the example at a place in the source.
    pub fn write(&self, i: usize, out: &mut Vec<f32>) {
        if i < self.real {
            self.source.inputs.write(i, out);
        } else {
            out.extend_from_slice(part(&self.extra.x, i - self.real, self.width()));
        }
    }

    /// The label of the example at a place in the source.
    pub fn label(&self, i: usize) -> Option<usize> {
        if i < self.real {
            self.source.answers.label(i)
        } else {
            self.extra.labels.get(i - self.real).copied()
        }
    }

    /// The answer of the example at a place in the source as a number, a
    /// label as its place.
    pub fn number(&self, i: usize) -> f32 {
        match self.label(i) {
            Some(c) => c as f32,
            None => self.source.answers.number(i),
        }
    }

    /// The next pass takes this epoch, which decides its order, so a run
    /// carried on sees the order an unbroken one would.
    pub fn set_epoch(&self, epoch: u64) {
        self.epoch.store(epoch, Ordering::Relaxed);
    }

    /// The examples' places in the source in the order of an epoch.
    pub fn order(&self, epoch: u64) -> Vec<usize> {
        Rand::new(Pcg::new(self.seed, epoch))
            .perm(self.rows.len())
            .into_iter()
            .filter_map(|k| self.rows.get(k).copied())
            .collect()
    }

    /// The order of the next epoch, which this counts.
    pub fn next_order(&self) -> Vec<usize> {
        self.order(self.epoch.fetch_add(1, Ordering::Relaxed))
    }

    /// A pass over the next epoch's batches.
    pub fn pass(&self) -> Pass<'_> {
        Pass::new(self, self.next_order())
    }

    /// The real examples alone, without the made-up ones.
    pub fn real_only(&self) -> Examples {
        let real = self.rows.len() - self.made.min(self.rows.len());
        Examples {
            made: 0,
            ..self.of(self.rows.iter().take(real).copied().collect())
        }
    }

    /// The average and spread of each of the last width numbers of these
    /// examples, those of their columns. They are worked out from examples to
    /// learn from alone: what is kept aside for scoring must not tell a model
    /// anything.
    pub(crate) fn spread_of_inputs(&self, width: usize) -> (Vec<f32>, Vec<f32>) {
        let x = match &self.source.inputs {
            Inputs::Rows { x, .. } | Inputs::Photos { x, .. } => x.as_slice(),
            Inputs::Sounds { .. } => &[],
        };
        let rows = self.in_order();
        stats(rows.iter().map(|&i| part(x, i, width)), width, rows.len())
    }

    /// The average and spread of the answers, where they are numbers.
    pub(crate) fn spread_of_answers(&self) -> Option<(f32, f32)> {
        let Answers::Numbers(y) = &self.source.answers else {
            return None;
        };
        let rows = self.in_order();
        let (mean, std) = stats(rows.iter().map(|&i| part(y, i, 1)), 1, rows.len());
        Some((*mean.first()?, *std.first()?))
    }

    /// The places of the real examples in the order of the source, in which
    /// sums come out the same however the examples were shuffled.
    fn in_order(&self) -> Vec<usize> {
        let mut rows: Vec<usize> = self
            .rows
            .iter()
            .copied()
            .filter(|&i| i < self.real)
            .collect();
        rows.sort_unstable();
        rows
    }

    /// How many real examples have each of n labels; empty when the
    /// answers aren't labels.
    pub fn label_counts(&self, n: usize) -> Vec<i64> {
        if !self.labelled() || n == 0 {
            return Vec::new();
        }
        let mut out = vec![0; n];
        let real = self.rows.len() - self.made.min(self.rows.len());
        for c in self.rows.iter().take(real).filter_map(|&i| self.label(i)) {
            if let Some(n) = out.get_mut(c) {
                *n += 1;
            }
        }
        out
    }

    /// These examples and some made-up ones after them.
    pub(crate) fn with_made(&self, x: Vec<f32>, labels: Vec<usize>) -> Examples {
        let made = labels.len();
        let mut rows = self.rows.clone();
        rows.extend(self.real..self.real + made);
        Examples {
            extra: Arc::new(Extra { x, labels }),
            made,
            copies: 0,
            ..self.of(rows)
        }
    }

    /// The photos of these examples with the class each is of, in the order of
    /// the next epoch; none where they are of something else.
    pub(crate) fn photos(&self) -> Vec<Shot<'_>> {
        let Inputs::Photos { pixels, size, .. } = &self.source.inputs else {
            return Vec::new();
        };
        let order = self.next_order().into_iter();
        let shot = |i| Some((part(pixels, i, *size), self.label(i)?));
        order.filter_map(shot).collect()
    }

    /// The bytes their source takes in memory, with all of its examples.
    pub(crate) fn bytes(&self) -> usize {
        let answers = match &self.source.answers {
            Answers::Labels(y) => size_of_val(y.as_slice()),
            Answers::Numbers(y) => size_of_val(y.as_slice()),
        };
        let extra = size_of_val(self.extra.x.as_slice());
        self.source.inputs.bytes() + answers + extra
    }

    /// Whether these are rows of numbers alone.
    pub(crate) fn table(&self) -> Option<&[f32]> {
        match &self.source.inputs {
            Inputs::Rows { x, .. } => Some(x),
            _ => None,
        }
    }
}

/// How many of n examples to learn from are held back to choose by: a tenth,
/// or of few examples enough for the choice not to be luck, up to a quarter.
/// None when that leaves too few.
pub(crate) fn held_back(n: usize) -> Option<usize> {
    const ENOUGH: usize = 50;
    const LEAST: usize = 10;
    let held = (n / 10).max(ENOUGH.min(n / 4));
    (held >= LEAST).then_some(held)
}

/// The batches of one epoch, one after another. As a ferrostat
/// [`Dataset`], each epoch it is told to start is its own order.
pub struct Pass<'a> {
    of: &'a Examples,
    order: Vec<usize>,
    /// Which of how many workers sharing the epoch this is (see
    /// [`Pass::share`]).
    share: (usize, usize),
    /// How many batches were taken.
    taken: usize,
    x: Vec<f32>,
    labels: Vec<usize>,
    numbers: Vec<f32>,
}

impl<'a> Pass<'a> {
    fn new(of: &'a Examples, order: Vec<usize>) -> Pass<'a> {
        Pass {
            of,
            order,
            share: (0, 1),
            taken: 0,
            x: Vec::new(),
            labels: Vec::new(),
            numbers: Vec::new(),
        }
    }

    /// Only the batches of worker `one` of the `of` that share the epoch:
    /// every `of`-th from its own. The others are never built. All of them
    /// take the same number of steps, as averaging what they learn needs,
    /// so one that is a batch short takes its first again.
    pub fn share(mut self, one: usize, of: usize) -> Pass<'a> {
        self.share = (one, of.max(1));
        self
    }

    /// How many batches the pass has.
    pub fn steps(&self) -> usize {
        self.of.batches().div_ceil(self.share.1)
    }

    /// The examples of the next batch, by their place in the order.
    fn step(&mut self) -> Option<std::ops::Range<usize>> {
        if self.taken >= self.steps() {
            return None;
        }
        let (one, of) = self.share;
        let all = self.of.batches();
        let mut b = one + self.taken * of;
        if b >= all {
            b = one % all.max(1);
        }
        self.taken += 1;
        let from = b * self.of.batch;
        Some(from..(from + self.of.batch).min(self.order.len()))
    }

    /// The next batch; None after the last.
    pub fn batch(&mut self) -> Result<Option<Batch<'_>>> {
        let Some(range) = self.step() else {
            return Ok(None);
        };
        self.x.clear();
        self.labels.clear();
        self.numbers.clear();
        let rows = self.order.get(range).unwrap_or_default();
        for &i in rows {
            self.of.write(i, &mut self.x);
            match self.of.label(i) {
                Some(c) => self.labels.push(c),
                None => self.numbers.push(self.of.number(i)),
            }
        }
        let y = if self.of.labelled() {
            Targets::Classes(&self.labels)
        } else {
            Targets::Values(Shape::new(&[rows.len(), 1])?, &self.numbers)
        };
        Ok(Some(Batch {
            shape: Shape::new(&[rows.len(), self.of.width()])?,
            x: &self.x,
            y,
        }))
    }
}

impl Dataset for Pass<'_> {
    fn start(&mut self, epoch: u64) -> ferrostat::Result<()> {
        self.order = self.of.order(epoch);
        self.taken = 0;
        Ok(())
    }

    fn next(&mut self) -> ferrostat::Result<Option<Batch<'_>>> {
        self.batch()
            .map_err(|_| ferrostat::StatError::InvalidParameter("a batch of the wrong shape"))
    }
}

/// How to part examples into those to learn from and those to score on.
#[derive(Clone, Debug, Default)]
pub struct Parting<'a> {
    /// When each example happened, for keeping the latest aside rather
    /// than random ones, so a model is scored on what came after all it
    /// learned from; an example with no time counts as the earliest.
    /// Empty for random ones.
    pub when: &'a [i64],
    /// The ticket of each example (see `tickets.rs`), for keeping aside those
    /// with the lowest: random ones, that stay the same when examples are
    /// added. Empty for ones that how many examples there are decides.
    pub tickets: &'a [u64],
    /// Examples with the same ticket belong together, all on one side. About
    /// the share asked for is then kept aside.
    pub together: bool,
    /// They are pieces of photos, of which many look the same: where there is
    /// nothing to see.
    pub pieces: bool,
    /// The share kept aside.
    pub aside: f64,
    pub seed: u64,
    /// The most examples in a batch.
    pub batch: usize,
}

/// Examples to learn from, and those kept aside for scoring, if any.
pub type Parted = (Examples, Option<Examples>);

/// Shuffles the examples of a source and keeps a share of them aside for
/// scoring. Whatever needs to know which those are goes by this, so that
/// everyone parts the same examples alike.
pub fn split(source: Pool, shape: Vec<usize>, how: &Parting<'_>) -> Result<Parted> {
    let n = match &source.answers {
        Answers::Labels(y) => y.len(),
        Answers::Numbers(y) => y.len(),
    };
    let mut perm = Rand::new(Pcg::new(how.seed, how.seed)).perm(n);
    let mut aside = ((n as f64 * how.aside).max(0.0) as usize).min(n);
    let dated = how.when.len() == n;
    let together = how.together && !dated && how.tickets.len() == n;
    if together && aside > 0 {
        aside = whole(how.tickets, aside).ok_or_else(|| {
            Error::table("the column to keep rows together by needs at least two different values")
        })?;
    }
    let taught = n - aside;
    let mut last_ticket = 0;
    if dated {
        let when = |i: usize| how.when.get(i).copied().unwrap_or_default();
        perm.sort_by_key(|&i| when(i));
        // The rows learned from are still taught in a shuffled order.
        let (first, _) = perm.split_at_mut(taught);
        Rand::new(Pcg::new(how.seed, how.seed.wrapping_add(1))).shuffle(first);
    } else if how.tickets.len() == n {
        last_ticket = lowest_last(&mut perm, how.tickets, aside);
    }
    if taught < 1 {
        return Err(Error::table("nothing left to learn from"));
    }
    let source = Arc::new(source);
    let build = |rows: &[usize]| {
        Examples::new(
            Arc::clone(&source),
            rows.to_vec(),
            shape.clone(),
            how.batch,
            how.seed,
        )
    };
    let mut copies = 0;
    if !dated && !together && aside > 0 {
        // Rows picked at random: an exact copy of a row it learns from
        // would only test its memory, so it isn't scored. What it learns
        // from stays the same. Nor is a whole photo that looks almost the same
        // as one it learns from. Rows held out by date are what came later,
        // copies or not, and those kept together stay so.
        let e = build(&[]);
        copies = keep_copies_together(&mut perm, taught, &e);
        if !how.pieces {
            copies += keep_like_photos_together(&mut perm, taught, copies, &e);
        }
    }
    let (first, rest) = perm.split_at(taught);
    let mut train = build(first);
    train.copies = copies;
    train.together = together;
    train.first_aside = if dated {
        // The later, the lower.
        how.when.iter().map(|&w| !(w as u64 ^ (1 << 63))).collect()
    } else if how.tickets.len() == n {
        how.tickets.into()
    } else {
        Arc::default()
    };
    let test = rest
        .get(copies..)
        .filter(|r| !r.is_empty())
        .map(|r| Examples {
            last_ticket,
            ..build(r)
        });
    Ok((train, test))
}

/// How many examples to take, those with the lowest tickets first, to take all
/// of one ticket or none: as near `want` as that comes, at least one ticket's
/// and never all. None when they all have the same.
fn whole(tickets: &[u64], want: usize) -> Option<usize> {
    let mut sorted = tickets.to_vec();
    sorted.sort_unstable();
    let mut ends = sorted
        .windows(2)
        .zip(1..)
        .filter(|(pair, _)| pair.first() != pair.last())
        .map(|(_, end)| end);
    let first = ends.next()?;
    Some(ends.fold(first, |best, end| {
        if end.abs_diff(want) < best.abs_diff(want) {
            end
        } else {
            best
        }
    }))
}

/// Moves the examples with the `aside` lowest tickets behind the others,
/// keeping the order of both, and gives the highest of those; 0 when `aside`
/// is.
fn lowest_last(perm: &mut [usize], tickets: &[u64], aside: usize) -> u64 {
    let mut lowest = tickets.to_vec();
    let Some(at) = aside.checked_sub(1).filter(|&at| at < lowest.len()) else {
        return 0;
    };
    let last = *lowest.select_nth_unstable(at).1;
    perm.sort_by_key(|&i| tickets.get(i).is_some_and(|&ticket| ticket <= last));
    last
}

/// In tenths, the most of the rows picked for scoring that can be copies
/// of rows learned from for them to be left out of scoring.
const MAX_COPY_SHARE: usize = 3;

/// Moves those of the examples picked for scoring that are copies before the
/// others, keeping the order of both, and returns how many these are. It moves
/// none when they are more than [`MAX_COPY_SHARE`] tenths.
fn copies_first(picked: &mut [usize], is_copy: impl Fn(usize) -> bool) -> usize {
    let (copies, others): (Vec<usize>, Vec<usize>) = picked.iter().partition(|&&i| is_copy(i));
    if copies.len() * 10 > picked.len() * MAX_COPY_SHARE {
        return 0;
    }
    for (to, from) in picked.iter_mut().zip(copies.iter().chain(&others)) {
        *to = *from;
    }
    copies.len()
}

/// Moves the examples after the first `taught` that are exact copies of one
/// before it, the same input and answer, to just after those, keeping the
/// order of the rest, and returns how many it moved.
///
/// It moves none when more than [`MAX_COPY_SHARE`] tenths of them are
/// copies: the data then simply repeats, as a few small columns do. The
/// same rows will come up in use, so a random pick already scores it as it
/// will be used, and moving them all would leave only the unusual rows to
/// score on.
fn keep_copies_together(perm: &mut [usize], taught: usize, e: &Examples) -> usize {
    let key = |i: usize| {
        let mut row = Vec::with_capacity(e.width());
        e.write(i, &mut row);
        let answer = match e.label(i) {
            Some(c) => (c as u32).to_le_bytes(),
            None => e.number(i).to_bits().to_le_bytes(),
        };
        let bytes = row.iter().flat_map(|v| v.to_bits().to_le_bytes());
        fnv1a(bytes.chain(answer))
    };
    let (first, rest) = perm.split_at_mut(taught);
    let learned: HashSet<u64> = first.iter().map(|&i| key(i)).collect();
    copies_first(rest, |i| learned.contains(&key(i)))
}

/// The same for photos that look almost the same as one of the first `taught`
/// with the same answer (see [`crate::alike`]), such as one saved twice or taken
/// a moment later, behind the `moved` copies found already. None have numbers
/// beside them, which could tell two photos that look the same apart.
fn keep_like_photos_together(
    perm: &mut [usize],
    taught: usize,
    moved: usize,
    e: &Examples,
) -> usize {
    let Inputs::Photos {
        pixels,
        size,
        width: 0,
        ..
    } = &e.source.inputs
    else {
        return 0;
    };
    let look = |i: usize| Look::of(part(pixels, i, *size));
    let (first, rest) = perm.split_at_mut(taught);
    let mut learned: HashMap<Option<usize>, Vec<Look>> = HashMap::new();
    for &i in &*first {
        learned.entry(e.label(i)).or_default().extend(look(i));
    }
    copies_first(rest.get_mut(moved..).unwrap_or_default(), |i| {
        let (look, learned) = (look(i), learned.get(&e.label(i)));
        let any = |look: Look| learned.is_some_and(|of| of.iter().any(|one| one.is_like(&look)));
        look.is_some_and(any)
    })
}

pub(crate) fn fnv1a(bytes: impl Iterator<Item = u8>) -> u64 {
    bytes.fold(0xcbf2_9ce4_8422_2325, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::alike::tests::{photo, GREY};
    use mimir_arch::media::PHOTO_PIXELS;

    fn rows(n: usize, same: usize) -> Pool {
        Pool {
            inputs: Inputs::Rows {
                x: (0..n).map(|i| (i % same) as f32).collect(),
                width: 1,
            },
            answers: Answers::Labels((0..n).map(|i| i % same % 2).collect()),
        }
    }

    fn aside(aside: f64) -> Parting<'static> {
        Parting {
            aside,
            seed: 42,
            batch: 8,
            ..Parting::default()
        }
    }

    #[test]
    fn a_share_is_kept_aside_and_every_row_used_once() {
        let (train, test) = split(rows(100, 100), vec![1], &aside(0.2)).unwrap();
        let test = test.unwrap();
        assert_eq!((train.len(), test.len(), train.batches()), (80, 20, 10));
        let mut all: Vec<usize> = train.rows().iter().chain(test.rows()).copied().collect();
        all.sort_unstable();
        assert_eq!(all, (0..100).collect::<Vec<_>>());
        assert!(split(rows(10, 10), vec![1], &aside(0.0))
            .unwrap()
            .1
            .is_none());
        assert_eq!(
            split(rows(10, 10), vec![1], &aside(1.0))
                .unwrap_err()
                .to_string(),
            "training: bad table: nothing left to learn from"
        );
    }

    #[test]
    fn copies_of_rows_learned_from_are_not_scored() {
        // Ninety rows apart and ten that are the same as others.
        let mut source = rows(100, 100);
        if let Inputs::Rows { x, .. } = &mut source.inputs {
            for i in 90..100 {
                x[i] = x[i - 90];
            }
        }
        if let Answers::Labels(y) = &mut source.answers {
            for i in 90..100 {
                y[i] = y[i - 90];
            }
        }
        let (train, test) = split(source, vec![1], &aside(0.2)).unwrap();
        assert!(train.copies() > 0);
        assert_eq!(test.unwrap().len() + train.copies(), 20);
        // A table that simply repeats is scored as it is.
        let (train, test) = split(rows(100, 4), vec![1], &aside(0.2)).unwrap();
        assert_eq!((train.copies(), test.unwrap().len()), (0, 20));
    }

    /// With a ticket each, the examples with the lowest are kept aside, and
    /// both sides come in the shuffled order they always did.
    #[test]
    fn the_lowest_tickets_are_kept_aside() {
        let tickets: Vec<u64> = (1..=110).map(|i| i * 37 % 211).collect();
        let part = |n: usize, same: usize| {
            let how = Parting {
                tickets: &tickets[..n],
                ..aside(0.2)
            };
            let (train, test) = split(rows(n, same), vec![1], &how).unwrap();
            (train, test.unwrap())
        };
        let (train, test) = part(100, 100);
        let last = test.last_ticket();
        assert_eq!((train.len(), test.len(), train.last_ticket()), (80, 20, 0));
        assert!(train.rows().iter().all(|&i| tickets[i] > last));
        assert_eq!(test.rows().iter().map(|&i| tickets[i]).max(), Some(last));
        let shuffled = Rand::new(Pcg::new(42, 42)).perm(100);
        for side in [train.rows(), test.rows()] {
            let order: Vec<usize> = shuffled
                .iter()
                .copied()
                .filter(|i| side.contains(i))
                .collect();
            assert_eq!(side, order);
        }

        // Copies of rows learned from aren't scored.
        let (train, test) = part(100, 85);
        assert!(train.copies() > 0);
        assert_eq!(test.len() + train.copies(), 20);
        assert!(test.last_ticket() == last);

        // Without one for each, how many there are decides.
        let few = Parting {
            tickets: &tickets[..99],
            ..aside(0.2)
        };
        let (_, test) = split(rows(100, 100), vec![1], &few).unwrap();
        let test = test.unwrap();
        assert_eq!((test.rows(), test.last_ticket()), (&shuffled[80..], 0));
    }

    /// Of 100 photos 20 were saved again, a little darker: no model is scored
    /// on a photo whose twin it learned from.
    #[test]
    fn photos_that_look_learned_from_are_not_scored() {
        let drawn = |seed: u32, light: f32| photo(seed, 0.0, light, GREY);
        let pool = |twins: u32, other: usize| {
            let seeds = (1..=100).map(|s| (s, 1.0));
            let all: Vec<(u32, f32)> = seeds.chain((1..=twins).map(|s| (s, 0.85))).collect();
            let label = |i: usize| (i % 100 + other * usize::from(i >= 100)) % 2;
            Pool {
                answers: Answers::Labels((0..all.len()).map(label).collect()),
                inputs: Inputs::Photos {
                    pixels: (all.iter().flat_map(|&(s, l)| drawn(s, l)))
                        .collect::<Vec<u8>>()
                        .into(),
                    size: PHOTO_PIXELS,
                    x: Vec::new(),
                    width: 0,
                },
            }
        };
        let parted = |twins, other| {
            let (train, test) =
                split(pool(twins, other), vec![PHOTO_PIXELS], &aside(0.25)).unwrap();
            let test = test.unwrap();
            assert_eq!(
                train.len() + test.len() + train.copies(),
                100 + twins as usize
            );
            (train, test)
        };
        let (train, test) = parted(20, 0);
        assert!(train.copies() > 0);
        let learned: HashSet<usize> = train.rows().iter().map(|i| i % 100).collect();
        assert!(test.rows().iter().all(|i| !learned.contains(&(i % 100))));
        // The same photo under another answer is a mistake, and scored as one.
        assert_eq!(parted(20, 1).0.copies(), 0);
        // When most of them have a twin, that is how they will come.
        assert_eq!(parted(100, 0).0.copies(), 0);
    }

    #[test]
    fn the_latest_are_kept_aside_when_dated() {
        let when: Vec<i64> = (0..50).map(|i| (i * 7) % 50).collect();
        let how = Parting {
            when: &when,
            ..aside(0.2)
        };
        let (train, test) = split(rows(50, 50), vec![1], &how).unwrap();
        let last = train.rows().iter().map(|&i| when[i]).max().unwrap();
        assert!(test.unwrap().rows().iter().all(|&i| when[i] > last));
    }

    #[test]
    fn a_pass_gives_every_example_once_in_the_epochs_order() {
        let (train, _) = split(rows(20, 20), vec![1], &aside(0.0)).unwrap();
        let order = train.order(0);
        let mut seen = Vec::new();
        let mut pass = train.pass();
        while let Some(b) = pass.batch().unwrap() {
            assert_eq!(b.y.classes().unwrap().len(), b.len());
            seen.extend(b.x.iter().map(|&v| v as usize));
        }
        assert_eq!(seen, order);
        assert_ne!(train.next_order(), order);
    }

    /// The members of a group take every batch of an epoch between them,
    /// and as many steps each, also when there are more than batches.
    #[test]
    fn a_group_shares_an_epoch() {
        for (n, batch, size) in [(70, 10, 3), (60, 10, 3), (20, 10, 5)] {
            let how = Parting {
                batch,
                ..aside(0.0)
            };
            let (train, _) = split(rows(n, n), vec![1], &how).unwrap();
            let mut seen = vec![0; n];
            for one in 0..size {
                let mut p = train.pass().share(one, size);
                p.start(2).unwrap();
                let steps = train.batches().div_ceil(size);
                assert_eq!(p.steps(), steps);
                for _ in 0..steps {
                    let b = p.batch().unwrap().unwrap();
                    b.x.iter().for_each(|&v| seen[v as usize] += 1);
                }
                assert!(p.batch().unwrap().is_none());
            }
            assert!(seen.iter().all(|&s| s > 0), "{n} rows, {size} members");
        }
    }

    /// Examples that belong together are never parted, in either split, and
    /// about as many as asked for are kept aside.
    #[test]
    fn those_together_stay_together() {
        // Sixty groups of one to five.
        let of: Vec<usize> = (0..60).flat_map(|g| vec![g; g % 5 + 1]).collect();
        let tickets: Vec<u64> = of.iter().map(|g| (g * 37 % 61 + 1) as u64).collect();
        let how = Parting {
            tickets: &tickets,
            together: true,
            ..aside(0.2)
        };
        // All alike, so each is a copy of one learned from.
        let (train, test) = split(rows(of.len(), 1), vec![1], &how).unwrap();
        let test = test.unwrap();
        let (learned, held) = train.hold_back().unwrap();
        let groups = |e: &Examples| e.rows().iter().map(|&i| of[i]).collect::<HashSet<_>>();
        let parts = [groups(&learned), groups(&held), groups(&test)];
        assert_eq!(parts.iter().map(HashSet::len).sum::<usize>(), 60);
        assert_eq!((train.len() + test.len(), train.copies()), (of.len(), 0));
        assert!(test.len().abs_diff(of.len() / 5) <= 2, "{}", test.len());
        assert!(held.len().abs_diff(held_back(train.len()).unwrap()) <= 2);
        let highest = test.rows().iter().map(|&i| tickets[i]).max();
        assert_eq!(highest, Some(test.last_ticket()));
        assert!(train
            .rows()
            .iter()
            .all(|&i| tickets[i] > test.last_ticket()));

        assert_eq!(whole(&[5, 5, 5], 1), None);
        assert_eq!(whole(&[5, 5, 5, 9], 1), Some(3));
        assert_eq!(whole(&[1, 1, 2, 2, 2, 3], 3), Some(2));
    }

    /// What a run chooses by comes from what it learns from: the next that
    /// would have been kept aside, and never one that was made up.
    #[test]
    fn some_are_held_back_to_choose_by() {
        for (n, want) in [(39, None), (40, Some(10)), (200, Some(50)), (900, Some(90))] {
            assert_eq!(held_back(n), want, "{n}");
        }
        let when: Vec<i64> = (0..200).map(|i| i - 100).collect();
        let tickets: Vec<u64> = (0..200).map(|i| (i * 73 % 200) + 1).collect();
        let dated = Parting {
            when: &when,
            ..aside(0.2)
        };
        let drawn = Parting {
            tickets: &tickets,
            ..aside(0.2)
        };
        for (how, next) in [(&dated, 120..160), (&drawn, 41..81)] {
            let (train, test) = split(rows(200, 200), vec![1], how).unwrap();
            let train = train.with_made(vec![0.5; 3], vec![0; 3]);
            let (learned, held) = train.hold_back().unwrap();
            assert_eq!((learned.len(), learned.made(), held.len()), (123, 3, 40));
            assert_eq!(held.made(), 0);
            let place = |&i: &usize| {
                if how.when.is_empty() {
                    tickets[i] as usize
                } else {
                    i
                }
            };
            let mut places: Vec<usize> = held.rows().iter().map(place).collect();
            places.sort_unstable();
            assert_eq!(places, next.collect::<Vec<_>>());
            let mut all = [learned.rows(), held.rows(), test.unwrap().rows()].concat();
            all.sort_unstable();
            assert_eq!(all, (0..203).collect::<Vec<_>>());
        }
    }
}
