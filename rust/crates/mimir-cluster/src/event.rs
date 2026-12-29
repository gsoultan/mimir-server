// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Waking tasks on other cores. A worker's stream lives on the core that
//! accepted it while calls come in on all of them, and kinetio's own
//! `Notify` stays on one core, so what a call waits for besides its
//! replies (a free slot, a stop) is told with these.

use std::future::Future;
use std::pin::{pin, Pin};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::{Context, Poll, Wake, Waker};
use std::thread::Thread;

/// `m` locked; a panic elsewhere while it was held changes nothing here.
pub(crate) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Rings for every task that listens, on any core. A listener says how
/// many rings it has heard, so one that rings between its look at the
/// world and its wait is not missed.
#[derive(Debug, Default)]
pub struct Bell {
    state: Mutex<Ears>,
}

#[derive(Debug, Default)]
struct Ears {
    rings: u64,
    next: u64,
    /// Bounded by the calls waiting: each takes itself out when dropped.
    waiting: Vec<(u64, Waker)>,
}

impl Bell {
    /// How often it rang so far.
    pub fn rings(&self) -> u64 {
        lock(&self.state).rings
    }

    /// Wakes everyone who listens.
    pub fn ring(&self) {
        let waiting = {
            let mut ears = lock(&self.state);
            ears.rings = ears.rings.wrapping_add(1);
            std::mem::take(&mut ears.waiting)
        };
        for (_, waker) in waiting {
            waker.wake();
        }
    }

    /// Waits until it has rung more often than `heard`.
    pub fn after(&self, heard: u64) -> Listen<'_> {
        Listen {
            bell: self,
            heard,
            ear: None,
        }
    }
}

/// The future of [`Bell::after`].
#[derive(Debug)]
#[must_use = "futures do nothing unless polled"]
pub struct Listen<'a> {
    bell: &'a Bell,
    heard: u64,
    ear: Option<u64>,
}

impl Future for Listen<'_> {
    type Output = ();

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        let mut ears = lock(&self.bell.state);
        if ears.rings != self.heard {
            return Poll::Ready(());
        }
        let known = self
            .ear
            .and_then(|id| ears.waiting.iter_mut().find(|(i, _)| *i == id));
        if let Some((_, waker)) = known {
            waker.clone_from(cx.waker());
            return Poll::Pending;
        }
        let id = ears.next;
        ears.next = ears.next.wrapping_add(1);
        ears.waiting.push((id, cx.waker().clone()));
        drop(ears);
        self.ear = Some(id);
        Poll::Pending
    }
}

impl Drop for Listen<'_> {
    fn drop(&mut self) {
        if let Some(id) = self.ear {
            lock(&self.bell.state).waiting.retain(|(i, _)| *i != id);
        }
    }
}

/// Why something was told to stop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    /// Someone asked, or the program is ending.
    Asked,
    /// Memory is running out: the work can be done again later.
    LowMemory,
    /// The machine has had nothing to do for as long as it may.
    Idle,
}

/// Tells work on any thread to stop, once: the first reason stays.
/// Clones share the word.
#[derive(Debug, Clone, Default)]
pub struct Stop(Arc<Word>);

#[derive(Debug, Default)]
struct Word {
    why: AtomicU8,
    bell: Bell,
}

impl Stop {
    /// A word nobody has given yet.
    pub fn new() -> Stop {
        Stop::default()
    }

    /// Tells everyone who holds this to stop.
    pub fn stop(&self, why: Why) {
        let code = match why {
            Why::Asked => 1,
            Why::LowMemory => 2,
            Why::Idle => 3,
        };
        let first = self
            .0
            .why
            .compare_exchange(0, code, Ordering::AcqRel, Ordering::Acquire);
        if first.is_ok() {
            self.0.bell.ring();
        }
    }

    /// Why to stop, or `None` to go on. Cheap enough to ask at every step
    /// of a computation.
    pub fn asked(&self) -> Option<Why> {
        match self.0.why.load(Ordering::Acquire) {
            0 => None,
            2 => Some(Why::LowMemory),
            3 => Some(Why::Idle),
            _ => Some(Why::Asked),
        }
    }

    /// Waits until told to stop.
    pub async fn wait(&self) -> Why {
        loop {
            let heard = self.0.bell.rings();
            if let Some(why) = self.asked() {
                return why;
            }
            self.0.bell.after(heard).await;
        }
    }
}

struct Unpark(Thread);

impl Wake for Unpark {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }
}

/// Waits for `future` on a thread that isn't a core's, such as the one a
/// model is taught on. The future must bound its own wait.
pub(crate) fn wait_here<F: Future>(future: F) -> F::Output {
    let waker = Waker::from(Arc::new(Unpark(std::thread::current())));
    let mut cx = Context::from_waker(&waker);
    let mut future = pin!(future);
    loop {
        if let Poll::Ready(done) = future.as_mut().poll(&mut cx) {
            return done;
        }
        std::thread::park();
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn a_bell_wakes_listeners_on_other_threads() {
        let bell = Arc::new(Bell::default());
        let heard = bell.rings();
        let threads: Vec<_> = (0..4)
            .map(|_| {
                let bell = bell.clone();
                std::thread::spawn(move || wait_here(bell.after(heard)))
            })
            .collect();
        std::thread::sleep(Duration::from_millis(20));
        bell.ring();
        for t in threads {
            t.join().unwrap();
        }
        // A ring before the wait counts too.
        wait_here(bell.after(heard));
        assert!(lock(&bell.state).waiting.is_empty());
    }

    #[test]
    fn a_dropped_listener_leaves_nothing_behind() {
        let bell = Bell::default();
        {
            let mut listen = pin!(bell.after(bell.rings()));
            let mut cx = Context::from_waker(Waker::noop());
            assert!(listen.as_mut().poll(&mut cx).is_pending());
            assert!(listen.as_mut().poll(&mut cx).is_pending());
            assert_eq!(lock(&bell.state).waiting.len(), 1);
        }
        assert!(lock(&bell.state).waiting.is_empty());
    }

    #[test]
    fn the_first_reason_to_stop_stays() {
        let stop = Stop::new();
        assert_eq!(stop.asked(), None);
        let other = stop.clone();
        let t = std::thread::spawn(move || wait_here(other.wait()));
        stop.stop(Why::LowMemory);
        stop.stop(Why::Asked);
        assert_eq!(t.join().unwrap(), Why::LowMemory);
        assert_eq!(stop.asked(), Some(Why::LowMemory));
    }
}
