// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Turns by name, across every core: two files for one model are taken one
//! after the other, so that rows added by one are never lost to the other.
//! Go keeps a lock per model for as long as it runs; here a name nobody
//! waits for is forgotten.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use kinetio::sync::oneshot;
use kinetio::time::timeout;

/// Who waits for each name that is taken, first come first served.
type Lines = HashMap<String, VecDeque<oneshot::Sender<Turn>>>;

/// The names that are taken now, for every core.
#[derive(Clone, Default)]
pub struct Turns(Arc<Mutex<Lines>>);

impl Turns {
    fn lines(&self) -> MutexGuard<'_, Lines> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Waits for `name` to be free, `most` at most, and holds it until the
    /// turn is dropped. None when it wasn't free in time.
    pub async fn take(&self, name: &str, most: Duration) -> Option<Turn> {
        let turn = {
            let mut lines = self.lines();
            let Some(line) = lines.get_mut(name) else {
                lines.insert(name.to_owned(), VecDeque::new());
                return Some(self.turn(name.to_owned()));
            };
            let (tx, rx) = oneshot::channel();
            line.push_back(tx);
            rx
        };
        timeout(most, turn).await.ok()?.ok()
    }

    fn turn(&self, name: String) -> Turn {
        Turn {
            turns: self.clone(),
            name: Some(name),
        }
    }
}

/// A name held; dropped, it goes to whoever waited longest.
#[must_use = "the name is free again when this goes"]
pub struct Turn {
    turns: Turns,
    /// None once somebody else has it.
    name: Option<String>,
}

impl Drop for Turn {
    fn drop(&mut self) {
        while let Some(name) = self.name.take() {
            let next = {
                let mut lines = self.turns.lines();
                let next = lines.get_mut(&name).and_then(VecDeque::pop_front);
                if next.is_none() {
                    lines.remove(&name);
                }
                next
            };
            // Sent with the list free again: one that is sent and never
            // taken is dropped, and passes the name on in turn.
            let Some(next) = next else { return };
            if let Err(mut back) = next.send(self.turns.turn(name)) {
                // They stopped waiting, so the next in line has it.
                self.name = back.name.take();
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    const LONG: Duration = Duration::from_secs(20);

    #[test]
    fn one_at_a_time_across_threads() {
        let (turns, inside, done) = (
            Turns::default(),
            Arc::new(AtomicUsize::new(0)),
            Arc::new(AtomicUsize::new(0)),
        );
        let threads: Vec<_> = (0..4)
            .map(|_| {
                let (turns, inside, done) = (turns.clone(), inside.clone(), done.clone());
                std::thread::spawn(move || {
                    kinetio::block_on(async move {
                        for _ in 0..200 {
                            let turn = turns.take("m", LONG).await.unwrap();
                            assert_eq!(inside.fetch_add(1, Ordering::SeqCst), 0);
                            kinetio::yield_now().await;
                            inside.fetch_sub(1, Ordering::SeqCst);
                            drop(turn);
                            done.fetch_add(1, Ordering::SeqCst);
                        }
                    });
                })
            })
            .collect();
        for t in threads {
            t.join().unwrap();
        }
        assert_eq!(done.load(Ordering::SeqCst), 800);
        assert!(turns.lines().is_empty());
    }

    #[test]
    fn names_wait_apart_and_not_for_ever() {
        kinetio::block_on(async {
            let turns = Turns::default();
            let one = turns.take("a", LONG).await.unwrap();
            let other = turns.take("b", LONG).await;
            assert!(other.is_some());
            let soon = Duration::from_millis(5);
            // These stop waiting, and are stepped over.
            for _ in 0..3 {
                assert!(turns.take("a", soon).await.is_none());
            }
            let last = kinetio::spawn({
                let turns = turns.clone();
                async move { turns.take("a", LONG).await.is_some() }
            });
            kinetio::yield_now().await;
            drop(one);
            assert!(last.await.unwrap());
            drop(other);
            assert!(turns.lines().is_empty());
        });
    }
}
