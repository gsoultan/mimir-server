// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! How much memory what was read of one file takes.
//!
//! A small file can hold large things and name each of them any number of
//! times. One alone is bounded where it is made; all of them together are
//! bounded here. Whatever can be large takes its [`Share`] as it grows and
//! gives it back when it is dropped, so what counts is what is there at the
//! moment and not what was read in all. What is only kept in case it is
//! asked for again gives way first ([`Spare`]). Where there still isn't room,
//! the reading of the file ends.

use std::cell::{Cell, RefCell};
use std::fmt;
use std::rc::{Rc, Weak};

/// The most bytes that are there at once: a page of 64 MB, what it is being
/// unpacked from, and the places of nearly two million objects, with room
/// for the fonts. The text that is made of them comes on top.
pub const MOST_HELD: usize = 160 << 20;

/// Something that is only kept in case it is asked for again.
pub trait Spare {
    fn let_go(&self);
}

/// How many bytes of a file are there.
#[derive(Default)]
pub struct Held {
    now: Cell<usize>,
    /// The most there have been.
    peak: Cell<usize>,
    /// There was no room for something.
    full: Cell<bool>,
    /// What gives way, the first of them first.
    spare: RefCell<Vec<Weak<dyn Spare>>>,
}

impl Held {
    /// Has `spare` give way when there is too little room for something
    /// else, after those that said so before it.
    pub fn gives_way<T: Spare + 'static>(&self, spare: &Rc<T>) {
        let spare = Rc::downgrade(spare);
        self.spare.borrow_mut().push(spare);
    }

    /// How many bytes there is room for, up to `wanted`. What is only kept
    /// gives way when that would be fewer.
    pub fn room(&self, wanted: usize) -> usize {
        let free = || MOST_HELD.saturating_sub(self.now.get());
        for spare in self.spare.borrow().iter() {
            if free() >= wanted {
                break;
            }
            if let Some(spare) = spare.upgrade() {
                spare.let_go();
            }
        }
        free().min(wanted)
    }

    /// Whether there was no room for something, which ends the reading of
    /// the file.
    pub fn is_full(&self) -> bool {
        self.full.get()
    }

    /// Ends the reading of the file for want of room.
    pub fn give_up(&self) {
        self.full.set(true);
    }

    fn take(&self, n: usize) -> bool {
        if self.is_full() || self.room(n) < n {
            self.give_up();
            return false;
        }
        let now = self.now.get() + n;
        self.now.set(now);
        self.peak.set(self.peak.get().max(now));
        true
    }

    fn give_back(&self, n: usize) {
        self.now.set(self.now.get().saturating_sub(n));
    }

    /// How many bytes are there now, and how many there were at most.
    #[cfg(test)]
    pub fn now_and_peak(&self) -> (usize, usize) {
        (self.now.get(), self.peak.get())
    }
}

/// What one thing takes of the room there is, given back when it is dropped.
/// One that belongs to no file counts nowhere and may be as large as it
/// likes.
#[derive(Default)]
pub struct Share {
    size: usize,
    held: Option<Rc<Held>>,
}

impl Share {
    /// A share of nothing yet.
    pub fn of(held: &Rc<Held>) -> Share {
        Share {
            size: 0,
            held: Some(held.clone()),
        }
    }

    /// Takes n bytes more; false when there is no room for them.
    pub fn grow(&mut self, n: usize) -> bool {
        if let Some(held) = &self.held {
            if !held.take(n) {
                return false;
            }
            self.size += n;
        }
        true
    }

    /// Takes `size` bytes in place of what it took so far.
    pub fn resize(&mut self, size: usize) -> bool {
        match size.checked_sub(self.size) {
            Some(more) => self.grow(more),
            None => {
                self.shrink(self.size - size);
                true
            }
        }
    }

    /// Gives all of it back.
    pub fn clear(&mut self) {
        self.shrink(self.size);
    }

    fn shrink(&mut self, n: usize) {
        if let Some(held) = &self.held {
            held.give_back(n);
        }
        self.size = self.size.saturating_sub(n);
    }
}

impl Drop for Share {
    fn drop(&mut self) {
        self.clear();
    }
}

/// A copy takes as much again.
impl Clone for Share {
    fn clone(&self) -> Share {
        let mut copy = Share {
            size: 0,
            held: self.held.clone(),
        };
        copy.grow(self.size);
        copy
    }
}

impl fmt::Debug for Share {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} bytes", self.size)
    }
}

/// Bytes made while a file is read, such as those of an unpacked stream.
#[derive(Debug, Default)]
pub struct Bytes {
    b: Vec<u8>,
    share: Share,
}

/// How many bytes more are made room for at once, at most.
const STEP: usize = 16 << 20;

impl Bytes {
    /// None yet.
    pub fn of(held: &Rc<Held>) -> Bytes {
        Bytes {
            b: Vec::new(),
            share: Share::of(held),
        }
    }

    /// The n bytes that `make` makes. None when it makes none, or when
    /// there is no room for them.
    pub fn sized(
        held: &Rc<Held>,
        n: usize,
        make: impl FnOnce() -> Option<Vec<u8>>,
    ) -> Option<Bytes> {
        let mut share = Share::of(held);
        if !share.grow(n) {
            return None;
        }
        make().map(|b| Bytes { b, share })
    }

    /// Those that `make` makes when it is told how many there may be, up to
    /// `most`. None when it makes none, or when there was too little room for
    /// all of them.
    pub fn made(
        held: &Rc<Held>,
        most: usize,
        make: impl FnOnce(usize) -> Option<Vec<u8>>,
    ) -> Option<Bytes> {
        let room = held.room(most);
        let mut b = make(room)?;
        if room < most && b.len() >= room {
            // There may have been more of them.
            held.give_up();
            return None;
        }
        b.shrink_to_fit();
        let mut share = Share::of(held);
        share.grow(b.len()).then_some(Bytes { b, share })
    }

    /// Adds some more; false when there is no room for them.
    pub fn extend(&mut self, more: &[u8]) -> bool {
        if !self.share.grow(more.len()) {
            return false;
        }
        if self.b.capacity() - self.b.len() < more.len() {
            // Doubling something large would take half of it for nothing.
            let step = self.b.len().min(STEP);
            self.b.reserve_exact(more.len().max(step));
        }
        self.b.extend_from_slice(more);
        true
    }

    /// Counts n bytes more, of what belongs to these.
    pub fn grow(&mut self, n: usize) -> bool {
        self.share.grow(n)
    }
}

impl std::ops::Deref for Bytes {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        &self.b
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn what_is_dropped_makes_room_again() {
        let held = Rc::new(Held::default());
        let share = |n: usize| {
            let mut share = Share::of(&held);
            assert!(share.grow(n));
            share
        };
        for _ in 0..10 {
            let mut one = share(MOST_HELD / 2);
            let two = one.clone();
            assert_eq!(held.room(1), 0);
            assert!(one.resize(10) && one.resize(20));
            assert_eq!(held.now_and_peak(), (MOST_HELD / 2 + 20, MOST_HELD));
            drop(two);
        }
        assert_eq!(held.now_and_peak(), (0, MOST_HELD));
        // One that belongs to no file counts nowhere.
        assert!(Share::default().grow(usize::MAX) && !held.is_full());
    }

    #[test]
    fn what_has_no_room_ends_the_reading() {
        let held = Rc::new(Held::default());
        let mut share = Share::of(&held);
        assert!(share.grow(MOST_HELD - 5) && !held.is_full());
        assert!(!share.grow(6) && held.is_full());
        // That stays so, whatever is given back.
        share.clear();
        assert!(!share.grow(1));
        assert_eq!(held.now_and_peak(), (0, MOST_HELD - 5));
    }

    /// Something that is only kept.
    struct Kept(RefCell<Share>);

    impl Spare for Kept {
        fn let_go(&self) {
            self.0.borrow_mut().clear();
        }
    }

    #[test]
    fn what_is_only_kept_gives_way() {
        let held = Rc::new(Held::default());
        let keep = |n: usize| {
            let kept = Rc::new(Kept(RefCell::new(Share::of(&held))));
            held.gives_way(&kept);
            assert!(kept.0.borrow_mut().grow(n));
            kept
        };
        let (first, second) = (keep(MOST_HELD / 2), keep(MOST_HELD / 2));
        let left = || (first.0.borrow().size, second.0.borrow().size);
        let mut share = Share::of(&held);
        // The first is enough for this, and both together for the rest.
        assert!(share.grow(MOST_HELD / 2));
        assert_eq!(left(), (0, MOST_HELD / 2));
        assert!(share.grow(MOST_HELD / 2));
        assert_eq!(left(), (0, 0));
        assert!(!share.grow(1) && held.is_full());
    }

    #[test]
    fn bytes_that_had_too_little_room_are_none() {
        let held = Rc::new(Held::default());
        let made =
            |most: usize, n: usize| Bytes::made(&held, most, |room| Some(vec![1; n.min(room)]));
        let mut some = made(1000, 2000).unwrap();
        assert_eq!((some.len(), held.now_and_peak().0), (1000, 1000));
        assert!(some.extend(&[2; 500]));
        assert_eq!((some.len(), held.now_and_peak().0), (1500, 1500));
        assert_eq!(some.get(999..1001), Some(&[1, 2][..]));
        let mut rest = Share::of(&held);
        assert!(rest.grow(MOST_HELD - 1500 - 100));
        // These fit, and of those there may be more.
        assert!(made(200, 99).is_some() && !held.is_full());
        assert!(Bytes::sized(&held, 100, || Some(vec![1; 100])).is_some());
        assert!(made(200, 150).is_none() && held.is_full());
        assert!(Bytes::sized(&held, 1, || Some(vec![1])).is_none());
    }
}
