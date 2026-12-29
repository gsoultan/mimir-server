// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Rows one core remembers between questions, so that the same ones aren't
//! read again for each.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use kakarot::Result;

use crate::seen::Changes;

/// Most things remembered; past it, it starts again empty.
const MOST: usize = 10_000;

struct Entry<T> {
    what: Rc<T>,
    state: u64,
    at: Instant,
}

/// Things by id, each trusted until something changes on this server, and
/// for a while at most: how late a change made by another server on the
/// same database is seen.
pub(super) struct Remembered<T> {
    keep: Duration,
    changes: Arc<Changes>,
    things: RefCell<HashMap<String, Entry<T>>>,
}

impl<T> Remembered<T> {
    pub fn new(keep: Duration, changes: Arc<Changes>) -> Remembered<T> {
        Remembered {
            keep,
            changes,
            things: RefCell::default(),
        }
    }

    /// The thing with this id, from before or read now.
    pub async fn get(&self, id: &str, read: impl AsyncFnOnce() -> Result<T>) -> Result<Rc<T>> {
        let state = self.changes.count();
        if let Some(e) = self.things.borrow().get(id) {
            if e.state == state && e.at.elapsed() < self.keep {
                return Ok(e.what.clone());
            }
        }
        // Boxed: this is rare and large, and every question makes room for
        // what it awaits.
        let what = Rc::new(Box::pin(read()).await?);
        let mut things = self.things.borrow_mut();
        if things.len() >= MOST {
            things.clear();
        }
        // Kept under the count from before it was read: if something
        // changed meanwhile it is read again.
        let entry = Entry {
            what: what.clone(),
            state,
            at: Instant::now(),
        };
        things.insert(id.to_owned(), entry);
        Ok(what)
    }

    /// What was last read for this id, however old.
    pub fn last(&self, id: &str) -> Option<Rc<T>> {
        self.things.borrow().get(id).map(|e| e.what.clone())
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn a_thing_is_read_again_once_something_changed() {
        kinetio::block_on(async {
            let changes = Arc::new(Changes::default());
            let r = Remembered::new(Duration::from_secs(60), changes.clone());
            assert!(r.last("a").is_none());
            assert_eq!(*r.get("a", async || Ok(1)).await.unwrap(), 1);
            assert_eq!(*r.get("a", async || Ok(2)).await.unwrap(), 1);
            changes.bump();
            assert_eq!(*r.get("a", async || Ok(3)).await.unwrap(), 3);
            assert_eq!(r.last("a").as_deref(), Some(&3));
        });
    }

    #[test]
    fn a_thing_is_read_again_after_a_while() {
        kinetio::block_on(async {
            let r = Remembered::new(Duration::ZERO, Arc::default());
            assert_eq!(*r.get("a", async || Ok(1)).await.unwrap(), 1);
            assert_eq!(*r.get("a", async || Ok(2)).await.unwrap(), 2);
        });
    }
}
