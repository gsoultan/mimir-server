// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Stopping work whose asker has gone, and waiting without hanging.

use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Instant;

use crate::error::{Error, Result};

/// A word to stop: the caller keeps one clone and gives another to the
/// work. The work looks at it between steps, and a wait for a turn ends as
/// soon as it is given. (Go's `context.Context`.)
///
/// ```
/// use mimir_runtime::Cancel;
///
/// let cancel = Cancel::new();
/// let work = cancel.clone();
/// cancel.cancel();
/// assert!(work.check().is_err());
/// ```
#[derive(Clone, Default)]
pub struct Cancel(Arc<Inner>);

#[derive(Default)]
struct Inner {
    stopped: AtomicBool,
    deadline: Option<Instant>,
    hooks: Mutex<Hooks>,
}

/// What to do once the word is given: wake those who wait.
#[derive(Default)]
struct Hooks {
    next: u64,
    list: Vec<(u64, Call)>,
}

/// Something to call when the word is given.
pub(crate) type Call = Arc<dyn Fn() + Send + Sync>;

impl Cancel {
    /// A word not given yet, and with no deadline.
    pub fn new() -> Cancel {
        Cancel::default()
    }

    /// One that counts as given from deadline on.
    pub fn until(deadline: Instant) -> Cancel {
        Cancel(Arc::new(Inner {
            deadline: Some(deadline),
            ..Inner::default()
        }))
    }

    /// Says stop, to every clone. Saying it again does nothing.
    pub fn cancel(&self) {
        if self.0.stopped.swap(true, Ordering::AcqRel) {
            return;
        }
        let hooks = std::mem::take(&mut lock(&self.0.hooks).list);
        for (_, call) in hooks {
            call();
        }
    }

    /// Whether to stop: the word was given, or time ran out.
    pub fn is_cancelled(&self) -> bool {
        self.check().is_err()
    }

    /// Fails with [`Error::Cancelled`] or [`Error::DeadlineExceeded`] once
    /// the work should stop.
    pub fn check(&self) -> Result<()> {
        if self.0.stopped.load(Ordering::Acquire) {
            return Err(Error::Cancelled);
        }
        if self.0.deadline.is_some_and(|d| Instant::now() >= d) {
            return Err(Error::DeadlineExceeded);
        }
        Ok(())
    }

    /// When the time runs out, if it does.
    pub fn deadline(&self) -> Option<Instant> {
        self.0.deadline
    }

    /// Makes call once the word is given, or at once if it was already,
    /// until the hook is dropped. A deadline that passes calls nothing.
    pub(crate) fn on_cancel(&self, call: Call) -> Hook {
        let mut hooks = lock(&self.0.hooks);
        hooks.next += 1;
        let id = hooks.next;
        hooks.list.push((id, Arc::clone(&call)));
        drop(hooks);
        if self.0.stopped.load(Ordering::Acquire) {
            call();
        }
        Hook(self.clone(), id)
    }
}

impl fmt::Debug for Cancel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Cancel")
            .field("stopped", &self.0.stopped)
            .field("deadline", &self.0.deadline)
            .finish_non_exhaustive()
    }
}

/// A call waiting for a word to stop; dropping it takes the call back.
pub(crate) struct Hook(Cancel, u64);

impl Drop for Hook {
    fn drop(&mut self) {
        lock(&self.0 .0.hooks).list.retain(|(id, _)| *id != self.1);
    }
}

/// Locks m, whatever became of the threads that held it: what this crate
/// keeps behind a lock is whole between any two statements.
pub(crate) fn lock<T: ?Sized>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A value and a bell: threads wait until the value is as they need it.
#[derive(Default)]
pub(crate) struct Watched<T> {
    value: Mutex<T>,
    bell: Condvar,
}

impl<T> Watched<T> {
    pub fn new(value: T) -> Watched<T> {
        Watched {
            value: Mutex::new(value),
            bell: Condvar::new(),
        }
    }

    pub fn lock(&self) -> MutexGuard<'_, T> {
        lock(&self.value)
    }

    /// Wakes those who wait, to look at the value again.
    pub fn ring(&self) {
        self.bell.notify_all();
    }

    /// Wakes one of them.
    pub fn ring_one(&self) {
        self.bell.notify_one();
    }

    /// Waits for one ring, or until the given time.
    pub fn sleep<'a>(&self, value: MutexGuard<'a, T>, until: Option<Instant>) -> MutexGuard<'a, T> {
        let Some(at) = until else {
            return self
                .bell
                .wait(value)
                .unwrap_or_else(PoisonError::into_inner);
        };
        let left = at.saturating_duration_since(Instant::now());
        let woken = self.bell.wait_timeout(value, left);
        woken.unwrap_or_else(PoisonError::into_inner).0
    }
}

impl<T: Send + 'static> Watched<T> {
    /// Rings the bell once cancel says stop, until the hook is dropped.
    /// Hang the hook before locking the value.
    pub fn ring_on(self: &Arc<Self>, cancel: &Cancel) -> Hook {
        let me = Arc::clone(self);
        cancel.on_cancel(Arc::new(move || {
            // Taking the lock first means a thread about to sleep is
            // asleep when the bell rings.
            drop(me.lock());
            me.ring();
        }))
    }

    /// Waits until ready finds what it needs in the value, which it is
    /// shown again after each ring. Fails once cancel says stop.
    pub fn wait<R>(
        self: &Arc<Self>,
        cancel: &Cancel,
        mut ready: impl FnMut(&mut T) -> Option<R>,
    ) -> Result<R> {
        if let Some(r) = ready(&mut self.lock()) {
            return Ok(r);
        }
        let _hook = self.ring_on(cancel);
        let mut value = self.lock();
        loop {
            if let Some(r) = ready(&mut value) {
                return Ok(r);
            }
            cancel.check()?;
            value = self.sleep(value, cancel.deadline());
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn a_wait_ends_when_cancelled_or_out_of_time() {
        let w = Arc::new(Watched::new(0));
        let ready = |v: &mut i32| (*v > 0).then_some(*v);
        let cancel = Cancel::new();
        std::thread::scope(|s| {
            let waiting = s.spawn(|| w.wait(&cancel, ready));
            std::thread::sleep(Duration::from_millis(20));
            cancel.cancel();
            assert_eq!(waiting.join().unwrap(), Err(Error::Cancelled));
        });
        assert_eq!(w.wait(&cancel, ready), Err(Error::Cancelled));
        let late = Cancel::until(Instant::now() + Duration::from_millis(20));
        assert_eq!(w.wait(&late, ready), Err(Error::DeadlineExceeded));
        *w.lock() = 7;
        assert_eq!(w.wait(&late, ready), Ok(7));
        assert!(lock(&cancel.0.hooks).list.is_empty());
        assert!(lock(&late.0.hooks).list.is_empty());
    }
}
