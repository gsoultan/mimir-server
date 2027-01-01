// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Taking each step of teaching in parts that fit the memory a run may use.
//!
//! A part's loss is the mean over its rows and counts by its share of the
//! batch, so the parts' gradients add up to what the whole batch gives, up
//! to rounding. A batch that fits is taken whole, as it always was, and
//! gives the same weights to the bit.
//!
//! What a row takes is measured once, before the first step, on a row of
//! the largest size a run has: a part is as many rows as fit the room
//! there is then. The tape is given that room as its limit, so a part that
//! would take more fails rather than takes it, and the step is taken again:
//!
//!  1. with the tape emptied before each part. It keeps the buffers of the
//!     parts before for the next, and gives a small value a large one of
//!     these when no other is left, so those can take the room of a part
//!     that fits by itself;
//!  2. with parts of half as many rows, and half of that again;
//!  3. for a single row, with all the run may use. While memory is short
//!     the room is less than that.
//!
//! What a step came to holds for those after it until the room changes. A
//! single row that doesn't fit what the run may use ends it with
//! [`TOO_BIG`].
//!
//! [`TOO_BIG`]: crate::error::TOO_BIG

use std::ops::Range;

use ferrostat::tensor::{Tape, Tensor, Var};
use mimir_arch::learner::go_on;
use mimir_arch::Watch;

use crate::error::{over, too_big, Error, Result};

/// The share of the room a step plans to fill: the buffers its
/// computations take beside the tape's numbers have the rest.
const FILL: f64 = 0.85;

/// The kinds of part a step is taken in: the rows of a batch, or those of
/// either side of a batch whose rows all meet ([`Memory::step_paired`]).
pub(crate) const ROWS: usize = 0;
pub(crate) const FIRST: usize = 1;
pub(crate) const SECOND: usize = 2;

/// The rows of a batch whose rows all meet, taken whole. Once that doesn't
/// fit it is taken by the embeddings of its parts.
const WHOLE: usize = usize::MAX;

/// What a run's steps may take, and how many rows fit a part.
pub(crate) struct Memory<'a> {
    watch: &'a dyn Watch,
    /// The most bytes the tape may take, its weights and their gradients
    /// included; None for no limit.
    most: Option<usize>,
    /// The room there is now, which the rows of a part were worked out for;
    /// None while they weren't.
    planned: Option<Option<usize>>,
    /// Whether the tape is emptied before each part, as what others left
    /// there was in the way of one.
    emptied: bool,
    /// Whether a part may take all the run may use rather than the room
    /// there is, as a single row didn't fit that.
    stretched: bool,
    /// The bytes of the weights, and as many of their gradients.
    weights: usize,
    /// What a row of the largest size takes on the tape, with its
    /// gradients, for each kind of part; 0 while it isn't known.
    unit: [usize; 3],
    /// How many rows a part of each kind takes now; for [`ROWS`] in a
    /// paired step, 0 when the whole batch doesn't fit.
    rows: [usize; 3],
}

/// Why a try at a step ended early.
enum Halt {
    /// A part of so many rows of a kind didn't fit.
    Over {
        kind: usize,
        rows: usize,
    },
    Error(Error),
}

type Tried<T> = std::result::Result<T, Halt>;

/// r, or where it ran out of memory.
fn at<T>(r: Result<T>, kind: usize, rows: usize) -> Tried<T> {
    r.map_err(|e| match over(&e) {
        true => Halt::Over { kind, rows },
        false => Halt::Error(e),
    })
}

fn stop(w: &dyn Watch) -> Tried<()> {
    go_on(w).map_err(|e| Halt::Error(e.into()))
}

/// The parts of n rows, so many at a time.
fn parts(n: usize, size: usize) -> impl Iterator<Item = Range<usize>> {
    let size = size.max(1);
    (0..n)
        .step_by(size)
        .map(move |from| from..n.min(from + size))
}

/// The loss of the tape's last step as a number.
fn value(tape: &Tape<f32>, l: Var) -> Result<f32> {
    Ok(tape.value(l)?.item()?)
}

impl<'a> Memory<'a> {
    /// For a network whose weights are on the tape, with nothing else yet,
    /// for a run that holds held bytes of what it learns from beside it. It
    /// fails with [`TOO_BIG`](crate::error::TOO_BIG) when the weights,
    /// their gradients, what the optimizer keeps of them and what is held
    /// leave no room for a step.
    pub fn new(watch: &'a dyn Watch, tape: &Tape<f32>, held: usize) -> Result<Memory<'a>> {
        let weights = tape.memory();
        let most = match watch.budget() {
            None => None,
            // The optimizer keeps two numbers of its own for each weight.
            Some(budget) => {
                match budget.checked_sub(held.saturating_add(weights.saturating_mul(2))) {
                    Some(left) if left / 3 >= weights => Some(left),
                    _ => return Err(too_big()),
                }
            }
        };
        Ok(Memory {
            watch,
            most,
            planned: None,
            emptied: false,
            stretched: false,
            weights,
            unit: [0; 3],
            rows: [usize::MAX; 3],
        })
    }

    /// The bytes the run may still hold beside a step whose parts take as
    /// many rows of a kind as fit now, rows at the most; None for no
    /// limit. Call it after [`measure`](Self::measure).
    pub fn spare(&self, kind: usize, rows: usize) -> Option<usize> {
        let free =
            ((self.most? as f64 * FILL) as usize).saturating_sub(self.weights.saturating_mul(2));
        let unit = self.unit.get(kind).copied().unwrap_or(0);
        let part = (free / unit.max(1)).clamp(1, rows.max(1));
        Some(free.saturating_sub(part.saturating_mul(unit)))
    }

    /// Counts bytes the run holds from now on, out of what its steps may
    /// take.
    pub fn hold(&mut self, bytes: usize) {
        self.most = self.most.map(|m| m.saturating_sub(bytes));
        self.planned = None;
    }

    /// Measures what a row of the largest size of a kind of part takes:
    /// one puts its loss on the tape. The weights learn nothing from it.
    /// With no limit to keep to there is nothing to measure.
    pub fn measure(
        &mut self,
        tape: &mut Tape<f32>,
        kind: usize,
        one: impl FnOnce(&mut Tape<f32>) -> Result<Var>,
    ) -> Result<()> {
        if self.most.is_none() && self.watch.room().is_none() {
            return Ok(());
        }
        tape.trim();
        tape.set_memory_budget(self.most);
        let done = one(tape).and_then(|l| Ok(tape.backward(l)?));
        let all = tape.memory();
        tape.reset();
        tape.trim();
        // The gradients are still there, of the weights this row has any
        // for: other rows are added to them.
        let weights = tape.memory();
        tape.clear_grads();
        tape.trim();
        tape.set_memory_budget(None);
        self.planned = None;
        done?;
        if let Some(unit) = self.unit.get_mut(kind) {
            *unit = all.saturating_sub(weights).max(1);
        }
        Ok(())
    }

    /// Sets the tape's limit for a try at a step, with the room there is
    /// now: how many rows fit a part is worked out again when it changed.
    fn begin(&mut self, tape: &mut Tape<f32>, room: Option<usize>) {
        let now = match (self.most, room) {
            (Some(most), Some(room)) => Some(most.min(room)),
            (most, room) => most.or(room),
        };
        if self.planned != Some(now) {
            self.planned = Some(now);
            (self.emptied, self.stretched) = (false, false);
            for kind in [ROWS, FIRST, SECOND] {
                let fit = self.fit(kind, now).min(most_rows());
                if let Some(rows) = self.rows.get_mut(kind) {
                    *rows = fit;
                }
            }
        }
        let limit = if self.stretched { self.most } else { now };
        let had = tape.memory_budget();
        if limit == had {
            return;
        }
        if limit.is_some_and(|limit| had.is_none_or(|had| limit < had)) {
            // What the tape keeps aside for later counts against its limit.
            tape.trim();
        }
        tape.set_memory_budget(limit);
    }

    /// How many rows of a kind fit a part that may take so many bytes.
    fn fit(&self, kind: usize, room: Option<usize>) -> usize {
        let unit = self.unit.get(kind).copied().unwrap_or(0);
        match room {
            Some(room) if unit > 0 => {
                let free =
                    ((room as f64 * FILL) as usize).saturating_sub(self.weights.saturating_mul(2));
                (free / unit).max(1)
            }
            _ => usize::MAX,
        }
    }

    /// What the next try does differently after a part of so many rows of a
    /// kind didn't fit, as the module says; it fails with
    /// [`TOO_BIG`](crate::error::TOO_BIG) when that leaves nothing to try.
    fn shrink(&mut self, tape: &mut Tape<f32>, (kind, rows): (usize, usize)) -> Result<()> {
        tape.reset();
        tape.clear_grads();
        tape.trim();
        if !self.emptied {
            self.emptied = true;
            return Ok(());
        }
        if rows > 1 {
            if let Some(r) = self.rows.get_mut(kind) {
                *r = if rows == WHOLE { 0 } else { rows / 2 };
            }
            return Ok(());
        }
        let squeezed = match (self.planned.flatten(), self.most) {
            (Some(now), Some(most)) => now < most,
            (now, _) => now.is_some(),
        };
        if squeezed && !self.stretched {
            self.stretched = true;
            return Ok(());
        }
        Err(too_big())
    }

    /// Empties the tape for the next part, if it has to be.
    fn tidy(&self, tape: &mut Tape<f32>) {
        if self.emptied {
            tape.trim();
        }
    }

    /// One step of the rows of a batch, each weighing so much in its loss,
    /// added to the gradients of the tape's weights: loss puts the mean loss
    /// of the rows in a range on the tape. The tape is left reset. Returns
    /// the step's loss, NaN as soon as a part's is.
    pub fn step(
        &mut self,
        tape: &mut Tape<f32>,
        weights: &[f64],
        mut loss: impl FnMut(&mut Tape<f32>, Range<usize>) -> Result<Var>,
    ) -> Result<f32> {
        let room = self.watch.room();
        loop {
            self.begin(tape, room);
            let size = self.rows[ROWS].min(weights.len());
            match self.rows_once(tape, weights, size, &mut loss) {
                Ok(v) => return Ok(v),
                Err(Halt::Error(e)) => return Err(e),
                Err(Halt::Over { kind, rows }) => self.shrink(tape, (kind, rows))?,
            }
        }
    }

    fn rows_once(
        &self,
        tape: &mut Tape<f32>,
        weights: &[f64],
        size: usize,
        loss: &mut impl FnMut(&mut Tape<f32>, Range<usize>) -> Result<Var>,
    ) -> Tried<f32> {
        let n = weights.len();
        let all: f64 = weights.iter().sum();
        let mut sum = 0.0;
        for part in parts(n, size) {
            stop(self.watch)?;
            self.tidy(tape);
            let l = at(loss(tape, part.clone()), ROWS, size)?;
            let v = at(value(tape, l), ROWS, size)?;
            if v.is_nan() {
                tape.reset();
                return Ok(v);
            }
            if part.len() == n {
                // Whole, as it always was.
                at(tape.backward(l).map_err(Error::from), ROWS, size)?;
                tape.reset();
                return Ok(v);
            }
            let some: f64 = weights.get(part.clone()).unwrap_or_default().iter().sum();
            let share = match all > 0.0 {
                true => some / all,
                false => part.len() as f64 / n as f64,
            };
            let backward = tape.backward_with(l, &[share as f32]);
            at(backward.map_err(Error::from), ROWS, size)?;
            tape.reset();
            sum += share * f64::from(v);
        }
        Ok(sum as f32)
    }

    /// One step of a loss that sets each row of one side of a batch
    /// against every row of the other, added to the gradients of the tape's
    /// weights. A batch that fits is taken whole by [`Paired::whole`]. Else
    /// the embeddings of each side are worked out in parts, without their
    /// gradients; the gradient of the loss is taken for them alone, and
    /// each part is worked out again to carry its share of it back to the
    /// weights. sides are how many rows each side has. The tape is left
    /// reset. Returns the step's loss.
    pub fn step_paired(
        &mut self,
        tape: &mut Tape<f32>,
        sides: [usize; 2],
        step: &mut dyn Paired,
    ) -> Result<f32> {
        let room = self.watch.room();
        loop {
            self.begin(tape, room);
            let tried = match self.whole_fits(sides) {
                true => self.whole_once(tape, step),
                false => self.cached_once(tape, sides, step),
            };
            match tried {
                Ok(v) => return Ok(v),
                Err(Halt::Error(e)) => return Err(e),
                Err(Halt::Over { kind, rows }) => self.shrink(tape, (kind, rows))?,
            }
        }
    }

    /// Whether the whole of a paired batch is expected to fit.
    fn whole_fits(&self, sides: [usize; 2]) -> bool {
        let [first, second] = sides;
        if self.rows[ROWS] == 0 || self.rows[FIRST] < first || self.rows[SECOND] < second {
            return false;
        }
        let Some(now) = self.planned.flatten() else {
            return true;
        };
        let rows = first
            .saturating_mul(self.unit[FIRST])
            .saturating_add(second.saturating_mul(self.unit[SECOND]));
        rows.saturating_add(self.weights.saturating_mul(2)) <= (now as f64 * FILL) as usize
    }

    fn whole_once(&self, tape: &mut Tape<f32>, step: &mut dyn Paired) -> Tried<f32> {
        stop(self.watch)?;
        self.tidy(tape);
        let l = at(step.whole(tape), ROWS, WHOLE)?;
        let v = at(value(tape, l), ROWS, WHOLE)?;
        if !v.is_nan() {
            at(tape.backward(l).map_err(Error::from), ROWS, WHOLE)?;
        }
        tape.reset();
        Ok(v)
    }

    fn cached_once(
        &self,
        tape: &mut Tape<f32>,
        sides: [usize; 2],
        step: &mut dyn Paired,
    ) -> Tried<f32> {
        let kinds = [(0, FIRST), (1, SECOND)];
        let mut seen: [Vec<f32>; 2] = Default::default();
        let mut width = 0;
        for ((side, kind), (n, seen)) in kinds.into_iter().zip(sides.into_iter().zip(&mut seen)) {
            let size = self.rows_of(kind).min(n);
            for part in parts(n, size) {
                stop(self.watch)?;
                self.tidy(tape);
                let y = at(step.embed(tape, side, part), kind, size)?;
                let y = at(tape.value(y).map_err(Error::from), kind, size)?;
                width = y.dims().get(1).copied().unwrap_or(0);
                seen.extend_from_slice(y.data());
                tape.reset();
            }
        }
        let leaf = |tape: &mut Tape<f32>, n: usize, v: Vec<f32>| -> Tried<Var> {
            let t = Tensor::from_vec(&[n, width], v).map_err(Error::from);
            Ok(tape.leaf(at(t, ROWS, 1)?, true))
        };
        let [first, second] = seen;
        self.tidy(tape);
        let a = leaf(tape, sides[0], first)?;
        let b = leaf(tape, sides[1], second)?;
        let l = at(step.loss(tape, a, b), ROWS, 1)?;
        let v = at(value(tape, l), ROWS, 1)?;
        if v.is_nan() {
            tape.reset();
            return Ok(v);
        }
        at(tape.backward(l).map_err(Error::from), ROWS, 1)?;
        let grad = |v: Var| tape.grad(v).map(<[f32]>::to_vec).unwrap_or_default();
        let grads = [grad(a), grad(b)];
        tape.reset();
        for ((side, kind), (n, grads)) in kinds.into_iter().zip(sides.into_iter().zip(&grads)) {
            let size = self.rows_of(kind).min(n);
            for part in parts(n, size) {
                stop(self.watch)?;
                self.tidy(tape);
                let g = grads.get(part.start.saturating_mul(width)..part.end.saturating_mul(width));
                let y = at(step.embed(tape, side, part), kind, size)?;
                let back = tape.backward_with(y, g.unwrap_or_default());
                at(back.map_err(Error::from), kind, size)?;
                tape.reset();
            }
        }
        Ok(v)
    }

    /// How many rows a part of a kind takes now.
    fn rows_of(&self, kind: usize) -> usize {
        self.rows.get(kind).copied().unwrap_or(1)
    }
}

/// The most rows a part may take, whatever fits.
#[cfg(not(test))]
fn most_rows() -> usize {
    usize::MAX
}

#[cfg(test)]
thread_local! {
    static MOST_ROWS: std::cell::Cell<usize> = const { std::cell::Cell::new(usize::MAX) };
}

#[cfg(test)]
fn most_rows() -> usize {
    MOST_ROWS.with(std::cell::Cell::get)
}

/// Has the steps taught on this thread from now on taken in parts of at
/// most so many rows, as if no more fit.
#[cfg(test)]
pub(crate) fn parts_of(rows: usize) {
    MOST_ROWS.with(|m| m.set(rows));
}

/// A batch whose loss sets each row of one side against every row of the
/// other, as a search model's and photo search's do.
pub(crate) trait Paired {
    /// The loss of the whole batch, as a step that fits takes it.
    fn whole(&mut self, tape: &mut Tape<f32>) -> Result<Var>;
    /// The embeddings of some rows of side 0 or 1, `[rows, width]`.
    fn embed(&mut self, tape: &mut Tape<f32>, side: usize, rows: Range<usize>) -> Result<Var>;
    /// The loss of the embeddings of every row of both sides.
    fn loss(&mut self, tape: &mut Tape<f32>, a: Var, b: Var) -> Result<Var>;
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
pub(crate) mod tests {
    use super::*;

    use std::sync::Mutex;

    /// A run that may use so many bytes.
    pub(crate) struct Budget(pub usize);

    impl Watch for Budget {
        fn budget(&self) -> Option<usize> {
            Some(self.0)
        }
    }

    /// The largest difference between the numbers of the same weights of
    /// two model files, which must hold the same weights in the same
    /// shapes.
    pub(crate) fn apart(a: &[u8], b: &[u8]) -> f32 {
        let (a, b) = (mim::File::parse(a).unwrap(), mim::File::parse(b).unwrap());
        assert_eq!(a.tensors().count(), b.tensors().count());
        let mut most = 0f32;
        for (x, y) in a.tensors().zip(b.tensors()) {
            assert_eq!((x.name, x.shape.dims()), (y.name, y.shape.dims()));
            let (p, q) = (a.tensor_data(&x), b.tensor_data(&y));
            if x.dtype != mim::DType::F32 {
                assert_eq!(p, q, "{}", x.name);
                continue;
            }
            let (p, q) = (p.as_chunks::<4>().0, q.as_chunks::<4>().0);
            for (u, v) in p.iter().zip(q) {
                most = most.max((f32::from_le_bytes(*u) - f32::from_le_bytes(*v)).abs());
            }
        }
        most
    }

    #[test]
    fn parts_cover_the_rows_once() {
        let got: Vec<Range<usize>> = parts(10, 4).collect();
        assert_eq!(got, [0..4, 4..8, 8..10]);
        let whole: Vec<Range<usize>> = parts(3, usize::MAX).collect();
        assert_eq!(whole.first(), Some(&(0..3)));
        assert_eq!(whole.len(), 1);
        assert_eq!(parts(2, 0).count(), 2);
        assert_eq!(parts(0, 4).count(), 0);
    }

    /// A run with so many bytes and so much room for now.
    struct Short {
        most: usize,
        room: Mutex<Option<usize>>,
    }

    impl Watch for Short {
        fn budget(&self) -> Option<usize> {
            Some(self.most)
        }

        fn room(&self) -> Option<usize> {
            *self.room.lock().unwrap()
        }
    }

    /// A weight of one number, and what measures and takes the steps of a run
    /// that may hold so many numbers beside it.
    fn run(numbers: usize) -> (Short, Tape<f32>, Var) {
        let mut tape = Tape::new();
        let w = tape.param(Tensor::from_vec(&[1], vec![1.0]).unwrap());
        let watch = Short {
            // What is left when the weights were taken off, and the share
            // of it a step doesn't plan for.
            most: (numbers as f64 * 4.0 / FILL) as usize + 64,
            room: Mutex::new(None),
        };
        (watch, tape, w.unwrap())
    }

    /// The loss of a row that takes values of these sizes.
    fn row(tape: &mut Tape<f32>, w: Var, sizes: &[usize]) -> Result<Var> {
        for &n in sizes {
            tape.input_fn(&[n], |_| 0.0)?;
        }
        Ok(tape.mean_all(w)?)
    }

    #[test]
    fn what_earlier_parts_left_is_not_in_the_way() {
        let (watch, mut tape, w) = run(2_500);
        let mut mem = Memory::new(&watch, &tape, 0).unwrap();
        // The second row fits, but not when its small values take the large
        // buffers of the first.
        let rows: [&[usize]; 2] = [&[1_000, 1_000], &[10, 10, 1_000, 1_000]];
        mem.measure(&mut tape, ROWS, |tape| row(tape, w, rows[1]))
            .unwrap();
        for tries in [4, 2, 2] {
            let mut asked = Vec::new();
            let v = mem.step(&mut tape, &[1.0; 2], |tape, part| {
                asked.push(part.clone());
                row(tape, w, rows[part.start])
            });
            assert_eq!(v.unwrap(), 1.0);
            assert_eq!(asked.len(), tries, "{asked:?}");
            assert!(asked.iter().all(|part| part.len() == 1));
            assert_eq!(tape.grad(w), Some(&[1.0][..]));
            tape.zero_grad();
        }
    }

    #[test]
    fn a_row_gets_all_there_is_while_memory_is_short() {
        let (watch, mut tape, w) = run(4_500);
        let mut mem = Memory::new(&watch, &tape, 0).unwrap();
        mem.measure(&mut tape, ROWS, |tape| row(tape, w, &[1_000]))
            .unwrap();
        let mut parts = || {
            let mut asked = Vec::new();
            let mut held = 0;
            let v = mem.step(&mut tape, &[1.0; 8], |tape, part| {
                asked.push(part.len());
                let l = row(tape, w, &[1_000].repeat(part.len()));
                held = held.max(tape.memory());
                l
            });
            assert_eq!(v.unwrap(), 1.0);
            tape.zero_grad();
            (asked, held)
        };
        assert_eq!(parts().0, [4, 4]);
        // With room for less than a row, each is taken alone: once on what
        // the others left, once on an empty tape, and then with more room,
        // which the steps after it have from the start. It holds no more
        // than one of them.
        *watch.room.lock().unwrap() = Some(2_000);
        assert_eq!(parts().0, [1].repeat(2 + 8));
        let (asked, held) = parts();
        assert_eq!(asked, [1].repeat(8));
        assert!(held < 2 * 4_000, "{held}");
        // Once there is room again, they are taken together again.
        *watch.room.lock().unwrap() = None;
        assert_eq!(parts().0, [4, 4]);
        // A row larger than all there is ends the run.
        let e = mem.step(&mut tape, &[1.0; 8], |tape, _| row(tape, w, &[9_000]));
        assert!(over(&e.unwrap_err()));
    }

    /// Each side of a batch has a weight of its own, as photo search has.
    struct Sides {
        weights: [Var; 2],
        /// How many numbers a row takes.
        row: usize,
        asked: Vec<usize>,
    }

    impl Paired for Sides {
        fn whole(&mut self, tape: &mut Tape<f32>) -> Result<Var> {
            self.asked.push(WHOLE);
            let a = self.embed(tape, 0, 0..8)?;
            let b = self.embed(tape, 1, 0..8)?;
            self.loss(tape, a, b)
        }

        fn embed(&mut self, tape: &mut Tape<f32>, side: usize, rows: Range<usize>) -> Result<Var> {
            self.asked.push(rows.len());
            tape.input_fn(&[rows.len(), self.row], |_| 0.0)?;
            let first = tape.narrow(self.weights[side], 0, 0, 1)?;
            let same = vec![0; rows.len()];
            let y = tape.index_select(first, &same)?;
            Ok(tape.reshape(y, &[rows.len(), 1])?)
        }

        fn loss(&mut self, tape: &mut Tape<f32>, a: Var, b: Var) -> Result<Var> {
            let y = tape.mul(a, b)?;
            Ok(tape.mean_all(y)?)
        }
    }

    #[test]
    fn a_side_is_measured_without_the_weights_of_the_other() {
        let mut tape = Tape::new();
        let mut weight = || tape.param(Tensor::from_vec(&[5_000], vec![1.0; 5_000]).unwrap());
        let weights = [weight().unwrap(), weight().unwrap()];
        let watch = Budget(230_000);
        let mut mem = Memory::new(&watch, &tape, 0).unwrap();
        let mut sides = Sides {
            weights,
            row: 2_000,
            asked: Vec::new(),
        };
        for (side, kind) in [(0, FIRST), (1, SECOND)] {
            mem.measure(&mut tape, kind, |tape| sides.embed(tape, side, 0..1))
                .unwrap();
            let unit = mem.unit[kind];
            assert!((8_000..9_000).contains(&unit), "{unit}");
        }
        // Less room than the whole takes: each side goes in parts that fit,
        // without a try in vain.
        sides.asked.clear();
        mem.step_paired(&mut tape, [8; 2], &mut sides).unwrap();
        assert!(sides.asked.iter().all(|&n| n < 8), "{:?}", sides.asked);
    }

    #[test]
    fn parts_get_smaller_from_the_size_of_the_batch() {
        let (watch, mut tape, a) = run(2_500);
        let b = tape.param(Tensor::from_vec(&[1], vec![1.0]).unwrap());
        // Nothing is measured, so how much a row takes isn't known.
        let mut mem = Memory::new(&watch, &tape, 0).unwrap();
        let mut sides = Sides {
            weights: [a, b.unwrap()],
            row: 1_000,
            asked: Vec::new(),
        };
        let v = mem.step_paired(&mut tape, [8; 2], &mut sides).unwrap();
        assert_eq!(v, 1.0);
        let whole = sides.asked.iter().filter(|&&n| n == WHOLE).count();
        assert_eq!(whole, 2, "{:?}", sides.asked);
        assert!(sides.asked.len() < 50, "{:?}", sides.asked);
        assert!(sides.asked.ends_with(&[2; 8]), "{:?}", sides.asked);
    }

    #[test]
    fn a_budget_too_small_for_the_weights_says_so() {
        let mut tape = Tape::new();
        tape.param(Tensor::from_vec(&[1024], vec![0.0; 1024]).unwrap())
            .unwrap();
        let e = Memory::new(&Budget(4 * 1024 * 4), &tape, 0).err().unwrap();
        assert!(over(&e), "{e}");
        assert!(Memory::new(&Budget(1 << 20), &tape, 0).is_ok());
        assert!(Memory::new(&Budget(1 << 20), &tape, 1 << 20).is_err());
    }
}
