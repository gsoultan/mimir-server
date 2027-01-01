// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The examples a model learns from or is scored on, in batches, and what is
//! kept aside for scoring.

use std::collections::HashSet;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use ferrostat::data::{Batch, Dataset, Targets};
use ferrostat::tensor::Shape;
use mimir_data::gorand::{Pcg, Rand};

use crate::error::{Error, Result};

/// The numbers of every example of a source, kept as small as they came:
/// photos stay bytes until a batch of them is read.
#[derive(Clone, Debug, PartialEq)]
pub enum Inputs {
    /// Rows of numbers, end to end.
    Rows { x: Vec<f32>, width: usize },
    /// Photos, and a row of numbers beside each when width isn't 0.
    Photos {
        pixels: Vec<u8>,
        size: usize,
        x: Vec<f32>,
        width: usize,
    },
    /// Sounds, as samples.
    Sounds { samples: Vec<i16>, size: usize },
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
                let one = part(samples, i, *size);
                out.extend(one.iter().map(|&s| f32::from(s) / f32::from(i16::MAX)));
            }
        }
    }
}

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
        }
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

    /// Whether these are rows of numbers alone.
    pub(crate) fn table(&self) -> Option<&[f32]> {
        match &self.source.inputs {
            Inputs::Rows { x, .. } => Some(x),
            _ => None,
        }
    }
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
    let aside = ((n as f64 * how.aside).max(0.0) as usize).min(n);
    let taught = n - aside;
    let dated = how.when.len() == n;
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
    if !dated && aside > 0 {
        // Rows picked at random: an exact copy of a row it learns from
        // would only test its memory, so it isn't scored. What it learns
        // from stays the same. Rows held out by date are what came later,
        // copies or not.
        copies = keep_copies_together(&mut perm, taught, &build(&[]));
    }
    let (first, rest) = perm.split_at(taught);
    let mut train = build(first);
    train.copies = copies;
    let test = rest
        .get(copies..)
        .filter(|r| !r.is_empty())
        .map(|r| Examples {
            last_ticket,
            ..build(r)
        });
    Ok((train, test))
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
    let mut row = Vec::with_capacity(e.width());
    let mut key = |i: usize| {
        row.clear();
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
    let (copies, others): (Vec<usize>, Vec<usize>) =
        rest.iter().partition(|&&i| learned.contains(&key(i)));
    if copies.len() * 10 > rest.len() * MAX_COPY_SHARE {
        return 0;
    }
    for (to, from) in rest.iter_mut().zip(copies.iter().chain(&others)) {
        *to = *from;
    }
    copies.len()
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
}
