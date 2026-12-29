// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Room for long work. A model that writes, listens or embeds takes one
//! call at a time, or a few, and whoever waits for it holds a thread. So
//! only so many are let in at once: the others wait without a thread, and
//! never keep files from being read.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use kinetio::sync::oneshot;

/// How many calls are with the models of the console at once.
const MOST: usize = 128;

#[derive(Debug)]
struct Room {
    free: usize,
    /// Who waits, first come first.
    waiting: VecDeque<oneshot::Sender<Place>>,
}

/// The places the cores share.
#[derive(Clone, Debug)]
pub(crate) struct Places(Arc<Mutex<Room>>);

impl Default for Places {
    fn default() -> Places {
        Places::new(MOST)
    }
}

fn lock(room: &Mutex<Room>) -> MutexGuard<'_, Room> {
    // Every change under the lock is complete in itself.
    room.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A place taken, given on when dropped.
#[derive(Debug)]
pub(crate) struct Place(Option<Arc<Mutex<Room>>>);

impl Drop for Place {
    fn drop(&mut self) {
        let Some(room) = self.0.take() else { return };
        loop {
            let next = {
                let mut r = lock(&room);
                let next = r.waiting.pop_front();
                if next.is_none() {
                    r.free += 1;
                }
                next
            };
            let Some(next) = next else { return };
            match next.send(Place(Some(room.clone()))) {
                Ok(()) => return,
                // Whoever waited is gone: the place goes to the next.
                Err(mut place) => drop(place.0.take()),
            }
        }
    }
}

impl Places {
    pub fn new(most: usize) -> Places {
        Places(Arc::new(Mutex::new(Room {
            free: most,
            waiting: VecDeque::new(),
        })))
    }

    /// A place, waiting for one while there is none.
    pub async fn take(&self) -> Place {
        let wait = {
            let mut r = lock(&self.0);
            if r.free > 0 {
                r.free -= 1;
                None
            } else {
                let (tx, rx) = oneshot::channel();
                // Those who left don't pile up.
                r.waiting.retain(|w| !w.is_closed());
                r.waiting.push_back(tx);
                Some(rx)
            }
        };
        match wait {
            None => Place(Some(self.0.clone())),
            // A sender is only dropped by sending, so this never fails; if
            // it did, the call would go ahead without a place.
            Some(rx) => rx.await.unwrap_or(Place(None)),
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use std::pin::pin;
    use std::time::Duration;

    use kinetio::time::{sleep, timeout};

    const SOON: Duration = Duration::from_millis(10);

    #[test]
    fn a_place_goes_to_whoever_waited_longest() {
        kinetio::block_on(async {
            let places = Places::new(1);
            let first = places.take().await;
            assert!(timeout(SOON, places.take()).await.is_err());
            let next = places.clone();
            let waiting = kinetio::spawn(async move { next.take().await });
            sleep(SOON).await;
            // The one that gave up isn't given the place.
            drop(first);
            let second = timeout(SOON * 100, waiting).await.unwrap();
            assert!(timeout(SOON, places.take()).await.is_err());
            drop(second);
            drop(timeout(SOON, places.take()).await.unwrap());
            assert_eq!(lock(&places.0).free, 1);
        });
    }

    #[test]
    fn a_place_given_to_one_who_left_isnt_lost() {
        kinetio::block_on(async {
            let places = Places::new(1);
            let first = places.take().await;
            {
                let mut left = pin!(places.take());
                assert!(timeout(SOON, left.as_mut()).await.is_err());
                drop(first);
                // Given, but never taken up.
            }
            assert_eq!(lock(&places.0).free, 1);
        });
    }
}
