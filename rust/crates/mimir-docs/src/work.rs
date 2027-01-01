// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What reading one file may cost. A small file can ask for hours of work,
//! so all that looks at bytes or makes some counts them here, and ends when
//! there was too much of it or whoever asked has waited long enough. It ends
//! too when what was read takes more memory than it may ([`Held`]).

use std::cell::Cell;
use std::rc::Rc;

use crate::held::Held;

/// How much is done between two looks at whether to stop: a fraction of a
/// millisecond, beside which looking at a clock takes no time.
const LOOK: usize = 1 << 16;

/// The work left for one file.
pub struct Work<'a> {
    /// How many bytes may still be looked at or made.
    left: Cell<usize>,
    /// How much of it may be done before the next look at whether to stop.
    until: Cell<usize>,
    stop: &'a dyn Fn() -> bool,
    stopped: Cell<bool>,
    /// What was read of the file and is still there.
    held: Rc<Held>,
}

impl<'a> Work<'a> {
    /// At most `most` bytes of work, given up once `stop` says so.
    pub fn new(most: usize, stop: &'a dyn Fn() -> bool) -> Work<'a> {
        Work {
            left: Cell::new(most),
            until: Cell::new(0),
            stop,
            stopped: Cell::new(false),
            held: Rc::default(),
        }
    }

    /// What was read of the file and is still there.
    pub fn held(&self) -> &Rc<Held> {
        &self.held
    }

    /// Counts n bytes that were looked at or made; false when there were too
    /// many or it was given up.
    pub fn spend(&self, n: usize) -> bool {
        self.left.set(self.left.get().saturating_sub(n));
        self.pass(n) && self.left() > 0
    }

    /// Counts what takes about as long as looking at n bytes and is bounded
    /// some other way; false when it was given up or takes too much memory.
    pub fn pass(&self, n: usize) -> bool {
        match self.until.get().checked_sub(n) {
            Some(until) => self.until.set(until),
            None if self.stopped() => {}
            None => {
                self.until.set(LOOK);
                self.stopped.set((self.stop)());
            }
        }
        !self.over()
    }

    /// How many bytes of work are left; none once it was given up or takes
    /// too much memory.
    pub fn left(&self) -> usize {
        if self.over() {
            0
        } else {
            self.left.get()
        }
    }

    fn over(&self) -> bool {
        self.stopped() || self.held.is_full()
    }

    /// Whether it was given up because `stop` said so.
    pub fn stopped(&self) -> bool {
        self.stopped.get()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn work_ends_when_it_was_too_much() {
        let work = Work::new(100, &|| false);
        assert!(work.spend(60) && work.pass(1 << 40));
        assert_eq!(work.left(), 40);
        assert!(!work.spend(40) && !work.spend(0));
        assert!(work.pass(1) && !work.stopped());
    }

    #[test]
    fn it_is_asked_now_and_then_whether_to_stop() {
        let asked = Cell::new(0);
        let stop = || {
            asked.set(asked.get() + 1);
            asked.get() == 3
        };
        let work = Work::new(usize::MAX, &stop);
        let done = (0..).take_while(|_| work.pass(LOOK / 4)).count();
        // At the start, and after every four of them.
        assert_eq!((asked.get(), done), (3, 10));
        // What was given up stays so, without asking again.
        assert!(!work.pass(LOOK) && !work.spend(1) && work.stopped());
        assert_eq!((asked.get(), work.left()), (3, 0));
    }

    #[test]
    fn work_ends_when_it_takes_too_much_memory() {
        let work = Work::new(100, &|| false);
        assert!(work.pass(1) && work.left() == 100);
        work.held().give_up();
        assert!(!work.pass(1) && !work.spend(1) && work.left() == 0);
        assert!(!work.stopped());
    }
}
