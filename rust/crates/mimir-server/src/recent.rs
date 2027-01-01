// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What one core read a moment ago, so that it isn't read again for each
//! question.

use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

/// Most things remembered; past it, it starts again empty.
const MOST: usize = 10_000;

struct Entry<T> {
    what: Rc<T>,
    /// The count of changes on this server from before it was read: if
    /// something changed meanwhile, it is read again.
    state: u64,
    at: Instant,
}

/// Things by id. One that isn't read again for a while is let go, or what is
/// known of models deleted long ago would stay until there are [`MOST`].
pub(crate) struct Recent<T> {
    things: HashMap<String, Entry<T>>,
    /// How long that while is.
    held: Duration,
    /// When it last looked for them.
    looked: Instant,
}

impl<T> Recent<T> {
    pub fn new(held: Duration) -> Recent<T> {
        Recent {
            things: HashMap::new(),
            held,
            looked: Instant::now(),
        }
    }

    /// The thing with this id, if it was read no longer than `keep` ago and
    /// nothing has changed since.
    pub fn get(&self, id: &str, state: u64, keep: Duration) -> Option<Rc<T>> {
        let e = self.things.get(id)?;
        (e.state == state && e.at.elapsed() < keep).then(|| e.what.clone())
    }

    /// What was last read for this id, unless it was let go.
    pub fn last(&self, id: &str) -> Option<Rc<T>> {
        self.things.get(id).map(|e| e.what.clone())
    }

    /// Remembers what was read now, and the count from before that.
    pub fn put(&mut self, id: &str, state: u64, what: Rc<T>) {
        if self.looked.elapsed() >= self.held {
            self.things.retain(|_, e| e.at.elapsed() < self.held);
            self.looked = Instant::now();
        }
        if self.things.len() >= MOST {
            self.things.clear();
        }
        let at = Instant::now();
        self.things.insert(id.to_owned(), Entry { what, state, at });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LONG: Duration = Duration::from_secs(60);

    #[test]
    fn a_thing_is_trusted_for_a_while_and_until_something_changes() {
        let mut r = Recent::new(LONG);
        r.put("a", 1, Rc::new(7));
        assert_eq!(r.get("a", 1, LONG).as_deref(), Some(&7));
        assert!(r.get("a", 2, LONG).is_none());
        assert!(r.get("a", 1, Duration::ZERO).is_none());
        assert!(r.get("b", 1, LONG).is_none());
        assert_eq!(r.last("a").as_deref(), Some(&7));
    }

    #[test]
    fn what_isnt_read_again_is_let_go() {
        let mut r = Recent::new(Duration::from_millis(200));
        for id in ["a", "b"] {
            r.put(id, 1, Rc::new(()));
        }
        std::thread::sleep(Duration::from_millis(250));
        r.put("b", 1, Rc::new(()));
        assert!(r.last("a").is_none() && r.last("b").is_some());
        assert_eq!(r.things.len(), 1);
    }

    #[test]
    fn stays_small() {
        let mut r = Recent::new(LONG);
        for i in 0..=MOST {
            r.put(&i.to_string(), 1, Rc::new(()));
        }
        assert_eq!(r.things.len(), 1);
    }
}
