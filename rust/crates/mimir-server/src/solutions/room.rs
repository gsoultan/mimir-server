// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! How much memory lists may take: a [`Room`] is so many bytes of it, and
//! each thing in it has a [`Space`] that grows as the thing is read and is
//! given back once its memory is free again.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Weak};

use super::shared::All;
use crate::predict::places::Place;

/// How much a space grows by at once, so that few of the rows read have it
/// ask for more.
const PIECE: usize = 1 << 20;

/// So many bytes of memory.
#[derive(Clone, Debug)]
pub(super) struct Room(Arc<Inside>);

#[derive(Debug)]
struct Inside {
    most: usize,
    taken: AtomicUsize,
    /// Those who keep things in it that make way when nobody uses them.
    kept: Weak<All>,
    /// Whose turn it is to have it, which ends with the last that is in it.
    _turn: Option<Place>,
}

impl Room {
    fn new(most: usize, kept: Weak<All>, turn: Option<Place>) -> Room {
        Room(Arc::new(Inside {
            most,
            taken: AtomicUsize::new(0),
            kept,
            _turn: turn,
        }))
    }

    /// One that nobody else has.
    pub fn own(most: usize) -> Room {
        Room::new(most, Weak::new(), None)
    }

    /// The same for whoever's `turn` it is.
    pub fn in_turn(most: usize, turn: Place) -> Room {
        Room::new(most, Weak::new(), Some(turn))
    }

    /// The one that `kept` keeps lists in.
    pub fn of(most: usize, kept: Weak<All>) -> Room {
        Room::new(most, kept, None)
    }

    pub fn most(&self) -> usize {
        self.0.most
    }

    /// A space in it that takes nothing yet.
    pub fn space(&self) -> Space {
        Space {
            room: self.clone(),
            bytes: 0,
        }
    }

    /// Takes as much as there is from `least` to `most` bytes; none when there
    /// is less.
    fn take(&self, least: usize, most: usize) -> Option<usize> {
        let part = |taken: usize| {
            let left = self.0.most.saturating_sub(taken);
            Some(most.min(left)).filter(|part| *part >= least)
        };
        let all = |taken: usize| Some(taken + part(taken)?);
        let relaxed = Ordering::Relaxed;
        let taken = self.0.taken.try_update(relaxed, relaxed, all);
        taken.ok().and_then(part)
    }

    fn give_back(&self, bytes: usize) {
        self.0.taken.fetch_sub(bytes, Ordering::Relaxed);
    }
}

/// What one thing takes of a room.
#[derive(Debug)]
pub(super) struct Space {
    room: Room,
    bytes: usize,
}

impl Space {
    /// Whether it may take `bytes` in all. For more than there is, what nobody
    /// uses is freed, which takes a while: not on a core.
    pub fn fits(&mut self, bytes: usize) -> bool {
        let least = bytes.saturating_sub(self.bytes);
        if least == 0 {
            return true;
        }
        let most = least.max(PIECE);
        let got = self.room.take(least, most).or_else(|| {
            self.room.0.kept.upgrade()?.make_way(most);
            self.room.take(least, most)
        });
        self.bytes += got.unwrap_or(0);
        got.is_some()
    }

    /// Gives back what it took over `bytes`, once nothing is added.
    pub fn settle(&mut self, bytes: usize) {
        let over = self.bytes.saturating_sub(bytes);
        self.room.give_back(over);
        self.bytes -= over;
    }
}

impl Drop for Space {
    fn drop(&mut self) {
        self.room.give_back(self.bytes);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_in_a_room_takes_no_more_than_there_is() {
        let room = Room::own(3 * PIECE);
        let taken = || room.0.taken.load(Ordering::Relaxed);
        let (mut one, mut other) = (room.space(), room.space());
        assert!(one.fits(0) && taken() == 0);
        // A piece at a time, then whatever is left.
        assert!(one.fits(10) && taken() == PIECE);
        assert!(one.fits(PIECE) && taken() == PIECE);
        assert!(other.fits(2 * PIECE - 5) && taken() == 3 * PIECE - 5);
        assert!(one.fits(PIECE + 1) && taken() == 3 * PIECE);
        assert!(one.fits(PIECE + 5) && !one.fits(PIECE + 6));
        assert!(!other.fits(usize::MAX));
        one.settle(7);
        assert_eq!(taken(), 2 * PIECE + 2);
        drop(other);
        assert_eq!(taken(), 7);
        assert!(one.fits(3 * PIECE) && !one.fits(3 * PIECE + 1));
        drop(one);
        assert_eq!(taken(), 0);
    }
}
