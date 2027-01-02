// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! One run taught by several workers together: what they send each other, and
//! which runs are worth splitting.

use std::sync::{Mutex, PoisonError};

use ferrostat::StatError;
use mimir_arch::{Architecture, Learner, Made, Tensors};

use crate::error::{Error, Result};
use crate::memory::Fit;

/// The workers one run is split between, as one of them sees it.
///
/// Each member learns from its own share of the examples. Every few steps
/// the members of a network average their weights, so they go on from the
/// same model. Member 0 scores the model, says how far the run is and
/// hands back the weights.
pub trait Group: Sync {
    /// This member's place in the group, from 0.
    fn rank(&self) -> usize;
    /// How many members the group has.
    fn size(&self) -> usize;
    /// The mean of every member's values, each weighed by the weight its
    /// member gave. Every member calls it the same number of times, with
    /// as many values. It fails, rather than waits forever, once a member
    /// is gone or the run is stopped.
    fn mean(&self, values: &[f32], weight: f64) -> Result<Vec<f32>>;
}

/// How many steps the members of a group take on their own between
/// averaging their weights. They also average at the end of every epoch,
/// so each epoch is scored on the model they share.
pub const SYNC_STEPS: usize = 8;

/// The fewest rows a table needs for a tree or straight-line model to be
/// split between workers. On a smaller table one worker is quick, and a
/// share too small would learn less.
pub const GROUP_ROWS: usize = 200_000;

/// Whether a run of kind a can be split between workers at all, whatever
/// the table's size: a network trains on all of them together, a learner
/// when it can make one model of what each one learns.
pub fn splittable(a: &Architecture) -> bool {
    a.splits
}

/// Whether a run of kind a on a table of this many rows is split without
/// being asked to.
pub fn splits(a: &Architecture, rows: usize) -> bool {
    splittable(a) && rows >= split_from(a)
}

/// The fewest rows a table needs before splitting a run of kind a helps; 0
/// for a network, which any table suits.
pub fn split_from(a: &Architecture) -> usize {
    match usize::try_from(a.split_rows) {
        _ if !a.learned => 0,
        Ok(n) if n > 0 => n,
        _ => GROUP_ROWS,
    }
}

/// About the part of the work of a run of kind a that divides between the
/// workers it is split across; the rest, such as reading the table and
/// keeping the workers in step, each does whole. 0 for a kind that can't
/// be split.
///
/// The shares come from measurements: boosted trees grown from shared sums
/// on 1,000,000 rows took 3.4 times less work per worker on 4 workers than
/// on one, which is a share of 0.94. A learner that merges separate models
/// hardly talks while it learns; a network averages what its workers
/// learned every few steps, so less of its work divides.
pub fn split_share(a: &Architecture) -> f64 {
    if !splittable(a) {
        0.0
    } else if !a.learned {
        0.9
    } else if a.shares {
        0.94
    } else {
        0.97
    }
}

/// About how many times faster a run of kind a is on k workers than on one
/// of them.
pub fn split_speedup(a: &Architecture, k: usize) -> f64 {
    speedup_at(split_share(a), k)
}

/// How many times faster work is on k workers than on one when the share p
/// of it divides between them (Amdahl's law): 1 for one worker, or when
/// nothing divides.
pub fn speedup_at(p: f64, k: usize) -> f64 {
    if k <= 1 || p <= 0.0 {
        return 1.0;
    }
    1.0 / ((1.0 - p) + p / k as f64)
}

/// The share of the work that divided between k workers, as
/// [`speedup_at`] takes it, when they ran it this many times faster than
/// one of them alone; 0 when they were no faster.
pub fn share_from(speedup: f64, k: usize) -> f64 {
    if k <= 1 || speedup <= 1.0 {
        return 0.0;
    }
    ((1.0 - 1.0 / speedup) / (1.0 - 1.0 / k as f64)).min(1.0)
}

/// The most numbers each member puts up at once: two bytes a number, so
/// 2 MB of what it shares.
const CHUNK: usize = 1 << 20;

/// Lets boosted trees grow one model from every member's rows through a
/// [`Group`], which averages: a sum is the mean times the group's size.
/// The numbers travel as `f32`, a chunk at a time; every member gets the
/// same sums back, so they all grow the same trees.
pub(crate) struct Sums<'a> {
    group: &'a dyn Group,
    /// Why the group failed, which is no fault of the table's.
    failed: Mutex<Option<Error>>,
}

impl<'a> Sums<'a> {
    pub(crate) fn new(group: &'a dyn Group) -> Sums<'a> {
        Sums {
            group,
            failed: Mutex::new(None),
        }
    }

    pub(crate) fn failed(&self) -> Option<Error> {
        self.failed
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
    }

    fn add(&self, v: &mut [f64]) -> Result<()> {
        let size = self.group.size() as f64;
        let mut buf = Vec::with_capacity(v.len().min(CHUNK));
        for part in v.chunks_mut(CHUNK) {
            buf.clear();
            buf.extend(part.iter().map(|&x| x as f32));
            let mean = self.group.mean(&buf, 1.0)?;
            if mean.len() != part.len() {
                return Err(Error::Other(format!(
                    "training: the group sent back {} sums for {}",
                    mean.len(),
                    part.len()
                )));
            }
            for (x, m) in part.iter_mut().zip(mean) {
                *x = f64::from(m) * size;
            }
        }
        Ok(())
    }
}

impl ferrostat::ml::Group for Sums<'_> {
    fn rank(&self) -> usize {
        self.group.rank()
    }

    fn size(&self) -> usize {
        self.group.size()
    }

    fn sum(&self, v: &mut [f64]) -> ferrostat::Result<()> {
        self.add(v).map_err(|e| {
            *self.failed.lock().unwrap_or_else(PoisonError::into_inner) = Some(e);
            StatError::InvalidParameter("the group failed")
        })
    }
}

/// Shares this member's model, learned from this many rows, with the rest
/// of its group. Member 0 gets the model of all of theirs, each weighed by
/// its rows; every other member None, as its part is done.
pub(crate) fn merge_parts(
    group: &dyn Group,
    learner: &Learner,
    made: &Made,
    rows: usize,
) -> Result<Option<Made>> {
    let merge = learner
        .merge
        .ok_or_else(|| Error::other("training: this kind of model can't be made of parts"))?;
    let shape = made.shape().unwrap_or_default();
    let mut blob = Vec::new();
    blob.extend((rows as u64).to_le_bytes());
    blob.extend(u32::try_from(shape.len()).unwrap_or(u32::MAX).to_le_bytes());
    blob.extend(shape.as_bytes());
    let file = made
        .write()
        .map_err(|e| Error::from(e).during("couldn't save this worker's part of the model"))?;
    blob.extend(file);
    let blobs = gather(group, &blob)?;
    if group.rank() != 0 {
        return Ok(None);
    }
    let (mut parts, mut weights) = (Vec::new(), Vec::new());
    for (i, b) in blobs.iter().enumerate() {
        let (rows, part) = read_part(b)
            .map_err(|e| e.during(&format!("couldn't read worker {i}'s part of the model")))?;
        weights.push(rows as f64);
        parts.push(part);
    }
    Ok(Some(merge(&parts, &weights)?))
}

/// Reads one member's part: its rows, its model's shape, and the model.
fn read_part(b: &[u8]) -> Result<(u64, Tensors)> {
    let short = || Error::Other(format!("it is only {} bytes", b.len()));
    let (rows, b) = b.split_first_chunk().ok_or_else(short)?;
    let (n, b) = b.split_first_chunk().ok_or_else(short)?;
    let n = usize::try_from(u32::from_le_bytes(*n)).unwrap_or(usize::MAX);
    let (shape, file) = b.split_at_checked(n).ok_or_else(short)?;
    let mut t = Tensors::read(file)?;
    t.notes.insert(
        mimir_arch::tensors::SHAPE.to_owned(),
        String::from_utf8_lossy(shape).into_owned(),
    );
    Ok((u64::from_le_bytes(*rows), t))
}

/// What all of a group learn from, when this is what fits this member: as much
/// as fits every one of them. Members that read other rows than each other would
/// not take as many steps, and one could learn from what another scores on.
pub(crate) fn agreed(group: &dyn Group, fits: Fit) -> Result<Fit> {
    let mut mine = Vec::new();
    for n in [fits.rows, fits.made] {
        mine.extend((n as u64).to_le_bytes());
    }
    let all = gather(group, &mine)?;
    let least = |place: usize| {
        let of = all.iter().filter_map(|b| b.as_chunks::<8>().0.get(place));
        let least = of.map(|n| u64::from_le_bytes(*n)).min();
        least.and_then(|n| usize::try_from(n).ok()).unwrap_or(0)
    };
    Ok(Fit {
        rows: least(0),
        made: least(1),
    })
}

/// How many bytes the model of a whole group may take, when this member has room
/// for so many, 0 for no bound: as many as the one with the least room has. They
/// make one model together, and would wait for each other forever if one grew
/// more trees of it than another.
pub(crate) fn least_room(group: &dyn Group, room: usize) -> Result<usize> {
    let all = gather(group, &(room as u64).to_le_bytes())?;
    let rooms = all.iter().filter_map(|b| b.first_chunk());
    let bounds = rooms.map(|n| u64::from_le_bytes(*n)).filter(|n| *n > 0);
    let least = bounds.min().unwrap_or(0);
    Ok(usize::try_from(least).unwrap_or(usize::MAX))
}

/// How many 16-bit words a blob's length is sent as.
const WORDS: usize = 3;

/// Shares every member's blob with the whole group and returns them all,
/// by rank. A [`Group`] only averages numbers, so each member puts its
/// blob, two bytes to a number, in its own place among zeros: the mean
/// there is its number over the group's size, which the others scale back.
/// The lengths go first, then as many rounds as the longest blob takes.
pub(crate) fn gather(g: &dyn Group, blob: &[u8]) -> Result<Vec<Vec<u8>>> {
    let (size, rank) = (g.size(), g.rank());
    if rank >= size {
        return Err(Error::Other(format!(
            "training: member {rank} of a group of {size}"
        )));
    }
    let back = |v: f32| (f64::from(v) * size as f64).round() as u16;
    let mean = |values: &[f32], what: &str| {
        let mean = g.mean(values, 1.0)?;
        if mean.len() != values.len() {
            return Err(Error::Other(format!(
                "training: the group sent back the wrong number of {what}"
            )));
        }
        Ok(mean)
    };
    let mut lens = vec![0f32; WORDS * size];
    for (i, v) in lens.iter_mut().skip(WORDS * rank).take(WORDS).enumerate() {
        *v = f32::from((blob.len() as u64 >> (16 * i)) as u16);
    }
    let lens = mean(&lens, "lengths")?;
    let sizes: Vec<usize> = lens
        .as_chunks::<WORDS>()
        .0
        .iter()
        .map(|w| {
            w.iter()
                .rev()
                .fold(0, |n, &v| n << 16 | usize::from(back(v)))
        })
        .collect();
    let most = sizes.iter().copied().max().unwrap_or(0);
    let chunk = CHUNK.min(most.div_ceil(2)).max(1);
    let mut out: Vec<Vec<u8>> = vec![Vec::new(); size];
    let mut vals = vec![0f32; size * chunk];
    for at in (0..most).step_by(2 * chunk) {
        vals.fill(0.0);
        let mine = blob.get(at..).unwrap_or_default().chunks(2);
        for (v, b) in vals.iter_mut().skip(rank * chunk).take(chunk).zip(mine) {
            let of = |i| b.get(i).copied().unwrap_or_default();
            *v = f32::from(u16::from_le_bytes([of(0), of(1)]));
        }
        let got = mean(&vals, "bytes")?;
        for ((all, got), &n) in out.iter_mut().zip(got.chunks_exact(chunk)).zip(&sizes) {
            all.extend(got.iter().flat_map(|&v| back(v).to_le_bytes()));
            all.truncate(n);
        }
    }
    Ok(out)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
#[path = "../tests/common/room.rs"]
pub(crate) mod room;

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use mimir_arch::registry::lookup;

    use super::room::together;
    use super::*;

    #[test]
    fn every_member_gets_every_blob() {
        let blob = |rank: usize| -> Vec<u8> {
            let len = [0, 1, 70_000, 5][rank % 4];
            (0..len).map(|i| (i * 7 + rank * 31) as u8).collect()
        };
        for size in [1, 3, 4] {
            let want: Vec<Vec<u8>> = (0..size).map(blob).collect();
            for got in together(size, |g| gather(g, &blob(g.rank())).unwrap()) {
                assert!(got == want, "a group of {size}");
            }
        }
    }

    /// Nobody makes a larger model than the one with the least memory can.
    #[test]
    fn a_group_has_the_least_room_of_its_members() {
        for (rooms, least) in [
            ([5 << 30, 70_001, 0], 70_001),
            ([0, 0, 0], 0),
            ([usize::MAX, usize::MAX, 0], usize::MAX),
        ] {
            for got in together(3, |g| least_room(g, rooms[g.rank()]).unwrap()) {
                assert_eq!(got, least, "{rooms:?}");
            }
        }
    }

    #[test]
    fn sums_go_through_means() {
        for got in together(3, |g| {
            let mut v = [1.0, g.rank() as f64, -2.5];
            ferrostat::ml::Group::sum(&Sums::new(g), &mut v).unwrap();
            v
        }) {
            for (g, w) in got.iter().zip([3.0, 3.0, -7.5]) {
                assert!((g - w).abs() < 1e-5, "{got:?}");
            }
        }
    }

    #[test]
    fn a_failed_group_says_why() {
        struct Gone;
        impl Group for Gone {
            fn rank(&self) -> usize {
                0
            }
            fn size(&self) -> usize {
                2
            }
            fn mean(&self, _: &[f32], _: f64) -> Result<Vec<f32>> {
                Err(Error::WorkerLost("b".into()))
            }
        }
        let sums = Sums::new(&Gone);
        assert!(ferrostat::ml::Group::sum(&sums, &mut [1.0]).is_err());
        assert_eq!(sums.failed(), Some(Error::WorkerLost("b".into())));
    }

    #[test]
    fn big_tables_are_split() {
        let of = |name| lookup(name).unwrap();
        assert!(splits(of("table-mlp"), 1) && splits(of("table-linear"), GROUP_ROWS));
        assert!(!splits(of("table-linear"), GROUP_ROWS - 1) && !splittable(of("table-knn")));
        assert_eq!(split_share(of("table-knn")), 0.0);
        let k4 = split_speedup(of("table-boost"), 4);
        assert!((3.3..3.5).contains(&k4), "{k4}");
        assert!((share_from(k4, 4) - 0.94).abs() < 1e-9);
        assert_eq!((share_from(1.0, 4), speedup_at(0.9, 1)), (0.0, 1.0));
    }
}
