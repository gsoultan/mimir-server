// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The memory that what is sent to workers takes.
//!
//! A server keeps within a budget. It tells its pool what is left of it
//! ([`Pool::within`](crate::Pool::within)), and from then on something large
//! is made only once there is room for it. It waits while others have that
//! room, for as long as its caller lets it, and what could never have it is
//! refused at once: either way the server says so rather than run out of
//! memory. What the server only keeps for later is asked to make way
//! meanwhile ([`Memory::ease`]), for that wouldn't end by itself.
//!
//! What was allowed but isn't made yet is added up here, so that two don't
//! count on the same room. From when it is made it is part of the memory in
//! use, which is measured, and it stays that until its last piece has been
//! sent. A worker that takes its time over a run keeps that much from others
//! meanwhile, and they take turns.

use std::fmt;
use std::pin::pin;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use kinetio::future::select;
use kinetio::time::sleep_until;

use crate::error::Error;
use crate::event::{lock, Bell};
use crate::parcel::LARGE;

/// How often memory is looked at while someone waits for it. What was sent
/// frees it without a word.
pub(crate) const LOOK: Duration = Duration::from_millis(250);

/// How long something waits before the rest of the process is asked to make
/// way for it, as others may be done in a moment, and how long before it is
/// asked again.
const MOMENT: Duration = Duration::from_secs(1);
const AGAIN: Duration = Duration::from_secs(5);

/// Who waits for something that is to be sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Need {
    /// Nobody does yet: it is a run, or a model ahead of its first question.
    /// It leaves room for what people wait for.
    Later,
    /// Someone who asked a model does, the workers that share a run, or all
    /// that comes after it on its link.
    Now,
}

/// How much memory may be taken, in bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Spare {
    /// Now.
    pub free: u64,
    /// At best, with everything else gone.
    pub most: u64,
}

/// The memory of the process a pool runs in.
pub trait Memory: Send + Sync {
    /// What there is for something of this need. It is measured then and
    /// there, by a core or any other thread, so it may not take long.
    fn spare(&self, need: Need) -> Spare;

    /// Says that something of this need has found no room for so many bytes
    /// for a while. What is only kept for later should make way for it. This
    /// returns at once, whatever comes of it: memory is measured again soon.
    fn ease(&self, _need: Need, _bytes: u64) {}
}

/// Lets what is large in, one after another when there isn't room for all.
#[derive(Default)]
pub(crate) struct Room {
    /// Without one there is always room.
    memory: Option<Arc<dyn Memory>>,
    /// The bytes that were promised and aren't in use yet.
    promised: Mutex<u64>,
    /// Rings when a promise ends.
    eased: Bell,
}

impl fmt::Debug for Room {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Room")
            .field("bounded", &self.memory.is_some())
            .field("promised", &self.promised)
            .finish_non_exhaustive()
    }
}

/// Room that someone may take. It is dropped once the memory is in use, and
/// measured from then on, or won't be needed.
#[derive(Debug)]
pub(crate) struct Promise {
    room: Arc<Room>,
    bytes: u64,
}

impl Drop for Promise {
    fn drop(&mut self) {
        if self.bytes > 0 {
            let mut promised = lock(&self.room.promised);
            *promised = promised.saturating_sub(self.bytes);
            drop(promised);
            self.room.eased.ring();
        }
    }
}

impl Room {
    /// Room within what `memory` says there is.
    pub fn within(memory: Arc<dyn Memory>) -> Room {
        Room {
            memory: Some(memory),
            ..Room::default()
        }
    }

    fn promise(self: &Arc<Self>, bytes: u64) -> Promise {
        let room = self.clone();
        Promise { room, bytes }
    }

    /// Takes room if there is some now. An error is that there never will
    /// be.
    fn take(self: &Arc<Self>, bytes: u64, need: Need) -> Result<Option<Promise>, Error> {
        let Some(memory) = &self.memory else {
            return Ok(Some(self.promise(0)));
        };
        let mut promised = lock(&self.promised);
        // Measured while no promise ends: what each of them was about is
        // either still promised or in use already.
        let Spare { free, most } = memory.spare(need);
        if bytes > most {
            return Err(Error::OverBudget { need: bytes, most });
        }
        let all = promised.saturating_add(bytes);
        if all > free {
            return Ok(None);
        }
        *promised = all;
        Ok(Some(self.promise(bytes)))
    }

    /// Waits until there is room for `bytes`, until `until` at most. Those
    /// that wait don't stand in line: a small model that someone asks goes
    /// ahead of a large run, which may have to wait for long. What takes
    /// next to nothing isn't counted.
    pub async fn wait(
        self: &Arc<Self>,
        bytes: usize,
        need: Need,
        until: Instant,
    ) -> Result<Promise, Error> {
        if bytes < LARGE {
            return Ok(self.promise(0));
        }
        let bytes = bytes as u64;
        let mut asks = Instant::now() + MOMENT;
        loop {
            let heard = self.eased.rings();
            if let Some(promise) = self.take(bytes, need)? {
                return Ok(promise);
            }
            let now = Instant::now();
            if now >= until {
                return Err(Error::NoRoom(bytes));
            }
            if now >= asks {
                asks = now + AGAIN;
                self.ease(bytes, need);
            }
            let look = sleep_until(until.min(now + LOOK));
            select(pin!(self.eased.after(heard)), pin!(look)).await;
        }
    }

    /// Has what is only kept for later make way for `bytes` beside all that
    /// was promised.
    fn ease(&self, bytes: u64, need: Need) {
        let Some(memory) = &self.memory else {
            return;
        };
        let promised = *lock(&self.promised);
        memory.ease(need, promised.saturating_add(bytes));
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::future::{poll_fn, Future};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::task::Poll;

    use super::*;

    const MB: usize = 1 << 20;

    /// Ten megabytes, or twelve for what someone waits for.
    #[derive(Default)]
    struct Ten {
        used: AtomicU64,
        /// How much of it is only kept for later.
        kept: AtomicU64,
    }

    impl Memory for Ten {
        fn spare(&self, need: Need) -> Spare {
            let most = match need {
                Need::Later => 10 << 20,
                Need::Now => 12 << 20,
            };
            let free = most - self.used.load(Ordering::Relaxed);
            Spare { free, most }
        }

        fn ease(&self, need: Need, bytes: u64) {
            let missing = bytes.saturating_sub(self.spare(need).free);
            if missing <= self.kept.load(Ordering::Relaxed) {
                self.kept.fetch_sub(missing, Ordering::Relaxed);
                self.used.fetch_sub(missing, Ordering::Relaxed);
            }
        }
    }

    impl Ten {
        fn used(&self, megabytes: u64) {
            self.used.store(megabytes << 20, Ordering::Relaxed);
        }

        fn kept(&self, megabytes: u64) {
            self.kept.store(megabytes << 20, Ordering::Relaxed);
        }
    }

    fn room() -> (Arc<Ten>, Arc<Room>) {
        let memory = Arc::new(Ten::default());
        (memory.clone(), Arc::new(Room::within(memory)))
    }

    /// Whether there is room for this many megabytes now.
    async fn there_is(room: &Arc<Room>, megabytes: usize, need: Need) -> bool {
        let bytes = megabytes * MB;
        match room.wait(bytes, need, Instant::now()).await {
            Ok(_) => true,
            Err(why) => {
                assert_eq!(why, Error::NoRoom(bytes as u64));
                false
            }
        }
    }

    #[test]
    fn what_is_promised_counts_until_it_is_in_use() {
        kinetio::block_on(async {
            let (memory, room) = room();
            let soon = Instant::now();
            let first = room.wait(6 * MB, Need::Later, soon).await.unwrap();
            assert!(!there_is(&room, 6, Need::Later).await);
            assert!(there_is(&room, 4, Need::Later).await);
            memory.used(6);
            drop(first);
            assert!(!there_is(&room, 6, Need::Later).await);
            assert!(there_is(&room, 4, Need::Later).await);
            // Someone who waits for it may take a little more.
            assert!(there_is(&room, 6, Need::Now).await);
            memory.used(0);
            assert!(there_is(&room, 10, Need::Later).await);
        });
    }

    #[test]
    fn who_waits_goes_on_once_there_is_room() {
        kinetio::block_on(async {
            let (memory, room) = room();
            let long = Instant::now() + Duration::from_secs(60);
            let first = room.wait(6 * MB, Need::Later, long).await.unwrap();
            let mut second = pin!(room.wait(6 * MB, Need::Later, long));
            let pending = poll_fn(|cx| Poll::Ready(second.as_mut().poll(cx).is_pending()));
            assert!(pending.await);
            drop(first);
            drop(second.await.unwrap());
            // What was sent leaves without a word.
            memory.used(6);
            let freed = async {
                kinetio::time::sleep(Duration::from_millis(20)).await;
                memory.used(0);
                std::future::pending::<()>().await;
            };
            let third = select(pin!(room.wait(6 * MB, Need::Later, long)), pin!(freed)).await;
            assert!(matches!(third, kinetio::future::Either::Left(Ok(_))));
        });
    }

    /// It takes what it needs and no more, and only once it has waited a
    /// moment.
    #[test]
    fn what_is_only_kept_makes_way_for_who_waits() {
        kinetio::block_on(async {
            let (memory, room) = room();
            let began = Instant::now();
            let long = began + Duration::from_secs(60);
            memory.used(9);
            memory.kept(8);
            let first = room.wait(MB, Need::Later, long).await.unwrap();
            assert!(!there_is(&room, 2, Need::Later).await);
            let second = room.wait(2 * MB, Need::Later, long).await.unwrap();
            assert!(began.elapsed() >= MOMENT);
            // One megabyte was promised, two more were asked for and only
            // one was free.
            assert_eq!(memory.kept.load(Ordering::Relaxed), 6 << 20);
            drop((first, second));
            // All of it wouldn't do, so it stays.
            memory.used(9);
            memory.kept(4);
            let soon = Instant::now() + 2 * MOMENT;
            let why = room.wait(6 * MB, Need::Later, soon).await.unwrap_err();
            assert_eq!(why, Error::NoRoom(6 << 20));
            assert_eq!(memory.kept.load(Ordering::Relaxed), 4 << 20);
        });
    }

    #[test]
    fn what_never_fits_is_refused_and_what_is_small_never_waits() {
        kinetio::block_on(async {
            let (memory, room) = room();
            let long = Instant::now() + Duration::from_secs(60);
            let why = room.wait(11 * MB, Need::Later, long).await.unwrap_err();
            let (need, most) = (11 << 20, 10 << 20);
            assert_eq!(why, Error::OverBudget { need, most });
            memory.used(10);
            assert!(room.wait(MB - 1, Need::Later, long).await.is_ok());
            assert!(!there_is(&room, 1, Need::Later).await);
            // Without a budget there is room for anything.
            let any = Arc::new(Room::default());
            assert!(any.wait(usize::MAX, Need::Later, long).await.is_ok());
        });
    }
}
