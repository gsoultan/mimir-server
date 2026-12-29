// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Which models a worker keeps: worker/cache.go. Each counts the size of
//! the file it came as. The least recently used go first when they come
//! to more than the budget; the one added last always stays.

use std::sync::Arc;

use super::Model;

/// The models a link sent, the most recently used last. A worker holds
/// tens of them, so looking through them all is as quick as any index.
#[derive(Debug, Default)]
pub(crate) struct Cache {
    held: Vec<(Arc<Model>, u64)>,
    used: u64,
    /// The most bytes to keep; 0 is no limit.
    limit: u64,
}

impl Cache {
    pub fn new(limit: u64) -> Cache {
        Cache {
            limit,
            ..Cache::default()
        }
    }

    fn take(&mut self, id: &str) -> Option<(Arc<Model>, u64)> {
        let at = self.held.iter().position(|(m, _)| m.id == id)?;
        let taken = self.held.remove(at);
        self.used = self.used.saturating_sub(taken.1);
        Some(taken)
    }

    fn put(&mut self, model: Arc<Model>, size: u64) {
        self.used = self.used.saturating_add(size);
        self.held.push((model, size));
    }

    /// The model with this id, now the most recently used.
    pub fn get(&mut self, id: &str) -> Option<Arc<Model>> {
        let (model, size) = self.take(id)?;
        self.put(model.clone(), size);
        Some(model)
    }

    /// Adds a model in place of any with its id, and returns those that
    /// have to go for it.
    pub fn add(&mut self, model: Arc<Model>, size: u64) -> Vec<Arc<Model>> {
        self.take(&model.id);
        self.put(model, size);
        if self.limit == 0 {
            return Vec::new();
        }
        self.shed(self.limit).0
    }

    /// Drops a model if it is still the one held under its id: its
    /// runtime had let it go already.
    pub fn remove(&mut self, model: &Arc<Model>) {
        if self.held.iter().any(|(m, _)| Arc::ptr_eq(m, model)) {
            self.take(&model.id);
        }
    }

    /// Drops the model with this id, for one the server says is gone.
    pub fn forget(&mut self, id: &str) -> Option<Arc<Model>> {
        self.take(id).map(|(model, _)| model)
    }

    /// Drops the least recently used until at most `keep` bytes are held,
    /// keeping the last one used; those that go and their bytes.
    pub fn shed(&mut self, keep: u64) -> (Vec<Arc<Model>>, u64) {
        let (mut go, mut left, before) = (0, self.used, self.used);
        for (_, size) in self.held.iter().take(self.held.len().saturating_sub(1)) {
            if left <= keep {
                break;
            }
            left = left.saturating_sub(*size);
            go += 1;
        }
        self.used = left;
        let gone = self.held.drain(..go).map(|(m, _)| m).collect();
        (gone, before - left)
    }

    /// Drops every model, for a link that ended: the next one's server
    /// sends them again.
    pub fn shed_all(&mut self) -> Vec<Arc<Model>> {
        self.used = 0;
        self.held.drain(..).map(|(m, _)| m).collect()
    }

    /// The bytes held.
    pub fn used(&self) -> u64 {
        self.used
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn model(id: &str) -> Arc<Model> {
        Arc::new(Model {
            id: id.to_owned(),
            ..Model::default()
        })
    }

    fn ids(gone: &[Arc<Model>]) -> Vec<&str> {
        gone.iter().map(|m| m.id.as_str()).collect()
    }

    /// worker/cache_test.go's TestModelCacheEvictsByBytes.
    #[test]
    fn the_least_recently_used_go_first() {
        let mut c = Cache::new(100);
        assert!(c.add(model("a"), 40).is_empty() && c.add(model("b"), 40).is_empty());
        assert!(c.get("a").is_some());
        assert_eq!(ids(&c.add(model("c"), 40)), ["b"]);
        assert!(c.get("b").is_none() && c.used() == 80);
        // A new version takes the old one's place.
        assert!(c.add(model("a"), 50).is_empty());
        assert_eq!((c.used(), c.held.len()), (90, 2));
        // One over the whole budget stays, alone.
        assert_eq!(ids(&c.add(model("big"), 500)), ["c", "a"]);
        c.remove(&model("big")); // another of its name: not the one held
        let big = c.get("big").unwrap();
        c.remove(&big);
        assert_eq!((c.used(), c.held.len()), (0, 0));
    }

    #[test]
    fn forgetting_and_shedding() {
        let mut c = Cache::new(0);
        for id in ["a", "b", "c", "d"] {
            assert!(c.add(model(id), 10).is_empty());
        }
        assert_eq!(c.forget("a").unwrap().id, "a");
        assert!(c.forget("nobody").is_none());
        let (gone, bytes) = c.shed(15);
        assert_eq!((ids(&gone), bytes), (vec!["b", "c"], 20));
        assert!(c.shed(0).0.is_empty(), "the last one used stays");
    }
}
