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
    all: usize,
    free: usize,
    /// Who waits, and for how many places, first come first.
    waiting: VecDeque<(usize, oneshot::Sender<Place>)>,
}

impl Room {
    /// Whoever is next, once there is room for them, which is then theirs.
    fn next(&mut self) -> Option<(usize, oneshot::Sender<Place>)> {
        self.waiting.retain(|(_, w)| !w.is_closed());
        let (size, _) = self.waiting.front()?;
        self.free = self.free.checked_sub(*size)?;
        self.waiting.pop_front()
    }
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

/// A place taken, or several, given on when dropped.
#[derive(Debug)]
pub(crate) struct Place {
    room: Option<Arc<Mutex<Room>>>,
    size: usize,
}

impl Drop for Place {
    fn drop(&mut self) {
        let Some(room) = self.room.take() else {
            return;
        };
        let mut back = self.size;
        loop {
            let next = {
                let mut r = lock(&room);
                r.free += back;
                r.next()
            };
            let Some((size, next)) = next else { return };
            back = 0;
            let place = Place {
                room: Some(room.clone()),
                size,
            };
            if let Err(mut place) = next.send(place) {
                // Whoever waited is gone: it goes to the next.
                place.room = None;
                back = size;
            }
        }
    }
}

impl Places {
    pub fn new(most: usize) -> Places {
        Places(Arc::new(Mutex::new(Room {
            all: most,
            free: most,
            waiting: VecDeque::new(),
        })))
    }

    /// A place, waiting for one while there is none.
    pub async fn take(&self) -> Place {
        self.take_many(1).await
    }

    /// So many places at once, or all there are when that is fewer. Whoever
    /// came before is served before, so that one who needs many gets them.
    pub async fn take_many(&self, size: usize) -> Place {
        let (size, wait) = {
            let mut r = lock(&self.0);
            let size = size.min(r.all);
            // Those who left don't pile up.
            r.waiting.retain(|(_, w)| !w.is_closed());
            match r.free.checked_sub(size) {
                Some(left) if r.waiting.is_empty() => {
                    r.free = left;
                    (size, None)
                }
                _ => {
                    let (tx, rx) = oneshot::channel();
                    r.waiting.push_back((size, tx));
                    (size, Some(rx))
                }
            }
        };
        match wait {
            None => Place {
                room: Some(self.0.clone()),
                size,
            },
            Some(rx) => {
                // Whoever leaves before their turn hands on as one who gives
                // places back does: there may be room for those behind where
                // there was none for them. It is dropped after `rx`, and so
                // once they are out of the line.
                let _leaving = Place {
                    room: Some(self.0.clone()),
                    size: 0,
                };
                // A sender is only dropped by sending, so this never fails;
                // if it did, the call would go ahead without a place.
                let given = rx.await;
                given.unwrap_or(Place { room: None, size })
            }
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

    #[test]
    fn one_who_needs_many_places_isnt_passed_over() {
        kinetio::block_on(async {
            let places = Places::new(4);
            let few = places.take_many(2).await;
            let there = |n| {
                let places = places.clone();
                kinetio::spawn(async move { places.take_many(n).await })
            };
            let many = there(9);
            sleep(SOON).await;
            // There is room for this one, but the other came first.
            let mut late = there(1);
            assert!(timeout(SOON, &mut late).await.is_err());
            drop(few);
            let many = timeout(SOON * 100, many).await.unwrap();
            assert_eq!(lock(&places.0).free, 0);
            assert!(timeout(SOON, &mut late).await.is_err());
            drop(many);
            let late = timeout(SOON * 100, late).await.unwrap();
            assert_eq!(lock(&places.0).free, 3);
            // Whoever left is in nobody's way.
            assert!(timeout(SOON, places.take_many(4)).await.is_err());
            drop(timeout(SOON, places.take_many(3)).await.unwrap());
            // Nor in that of those who came while they waited.
            let leaves = {
                let places = places.clone();
                kinetio::spawn(async move { timeout(SOON * 3, places.take_many(4)).await })
            };
            sleep(SOON).await;
            let mut behind = there(1);
            assert!(timeout(SOON, &mut behind).await.is_err());
            drop(timeout(SOON * 100, behind).await.unwrap());
            assert!(leaves.await.unwrap().is_err());
            drop(late);
            assert_eq!(lock(&places.0).free, 4);
        });
    }
}
