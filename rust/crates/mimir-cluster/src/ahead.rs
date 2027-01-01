// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What a worker was sent ahead of something large, and may not have read
//! yet.
//!
//! A connection takes over what it is given as it is, unless something still
//! waits in it: behind that, however little is left of it, it puts a copy,
//! and for a moment a model is in memory twice. It doesn't say when it has
//! sent everything. A worker does, in a way: it has read any task that it
//! says something of, and all that it was sent before.

use std::collections::VecDeque;

/// Fewer bytes than this leave at once, whether the worker reads or not.
const LEAVES: usize = 16 << 10;

/// The tasks a worker was sent and hasn't said anything of yet, in order,
/// each with its size.
#[derive(Debug, Default)]
pub(crate) struct Ahead {
    tasks: VecDeque<(u64, usize)>,
    /// What they come to.
    bytes: usize,
}

impl Ahead {
    /// Notes that a task of this many bytes is sent. A worker may never say
    /// anything of what it is asked, so only the last ones are kept that are
    /// enough to wait for: with those read, so are the ones before them.
    pub fn sent(&mut self, task: u64, bytes: usize) {
        self.tasks.push_back((task, bytes));
        self.bytes = self.bytes.saturating_add(bytes);
        while let Some((_, first)) = self.tasks.front() {
            let others = self.bytes.saturating_sub(*first);
            if others < LEAVES {
                break;
            }
            self.bytes = others;
            self.tasks.pop_front();
        }
    }

    /// Notes that the worker said something of a task.
    pub fn read(&mut self, task: u64) {
        let Some(last) = self.tasks.iter().position(|(sent, _)| *sent == task) else {
            return;
        };
        for (_, bytes) in self.tasks.drain(..=last) {
            self.bytes = self.bytes.saturating_sub(bytes);
        }
    }

    /// Whether some of it may still wait to be sent.
    pub fn waits(&self) -> bool {
        self.bytes >= LEAVES
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_was_sent_may_wait_until_it_was_read() {
        let mut ahead = Ahead::default();
        ahead.sent(1, 100);
        assert!(!ahead.waits());
        ahead.sent(2, LEAVES);
        ahead.sent(5, 100);
        ahead.sent(4, 100);
        assert!(ahead.waits());
        // Neither what went before it nor what is unknown says anything.
        ahead.read(1);
        ahead.read(3);
        assert!(ahead.waits());
        // It was read before the one after it was.
        ahead.read(5);
        assert!(!ahead.waits());
        ahead.sent(6, LEAVES - 101);
        assert!(!ahead.waits());
        ahead.sent(7, 1);
        assert!(ahead.waits());
        ahead.read(7);
        assert_eq!((ahead.tasks.len(), ahead.bytes), (0, 0));
    }

    #[test]
    fn of_what_is_never_answered_little_is_kept() {
        let mut ahead = Ahead::default();
        for task in 0..100_000 {
            ahead.sent(task, 64);
        }
        assert!(ahead.waits());
        assert_eq!((ahead.tasks.len(), ahead.bytes), (LEAVES / 64, LEAVES));
        // One that is large will do by itself.
        ahead.sent(100_000, 1 << 30);
        assert_eq!((ahead.tasks.len(), ahead.bytes), (1, 1 << 30));
        ahead.read(100_000);
        assert!(!ahead.waits());
    }
}
