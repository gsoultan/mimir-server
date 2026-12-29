// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The models that pull details out of text. All one knows is in its file,
//! so it runs in this process, on the text itself, rather than on a worker
//! or through the cache of loaded models. Go's `pullers`.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use mimir_arch::kinds::details::{Detail, Details};

use super::engine::Engine;
use super::model::Ready;
use crate::files;
use crate::log;

/// Most of them kept read; past it, it starts again empty.
const MOST: usize = 256;

/// One read, and the weights it was read from.
#[derive(Debug)]
struct Read {
    weights: String,
    puller: Arc<Details>,
}

/// Those read so far, by the name the caches know their model by.
#[derive(Debug, Default)]
pub(super) struct Pullers(Mutex<HashMap<String, Read>>);

impl Pullers {
    fn all(&self) -> MutexGuard<'_, HashMap<String, Read>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn get(&self, m: &Ready) -> Option<Arc<Details>> {
        let all = self.all();
        let read = all.get(&m.key).filter(|r| r.weights == m.weights)?;
        Some(read.puller.clone())
    }

    /// Keeps one, in the place of an earlier version's.
    pub fn put(&self, m: &Ready, puller: Arc<Details>) {
        let mut all = self.all();
        if all.len() >= MOST && !all.contains_key(&m.key) {
            all.clear();
        }
        let weights = m.weights.clone();
        all.insert(m.key.clone(), Read { weights, puller });
    }

    pub fn forget(&self, key: &str) {
        self.all().remove(key);
    }
}

/// A model that couldn't be read. The log says why.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Unreadable;

impl Engine {
    /// What pulls the details out of text for model m, read from its file
    /// once for each version of its weights. Go's `puller`.
    pub async fn puller(&self, m: &Ready) -> Result<Arc<Details>, Unreadable> {
        if let Some(p) = self.pullers().get(m) {
            return Ok(p);
        }
        let unreadable = |why: String| {
            log::error(
                "a model that pulls details can't be read",
                &[("model_id", (&m.id).into()), ("error", why.into())],
            );
            Unreadable
        };
        let file = files::read(&m.file).await;
        let file = file.map_err(|e| unreadable(e.to_string()))?;
        let read = files::work(file.len(), move || Details::read(&file)).await;
        let puller = Arc::new(read.map_err(|e| unreadable(e.to_string()))?);
        self.pullers().put(m, puller.clone());
        Ok(puller)
    }
}

/// The details in a text, looked for on a thread of its own: a long text
/// takes milliseconds.
pub async fn pull(puller: Arc<Details>, text: String) -> Vec<Detail> {
    files::aside(move || puller.pull(&text)).await
}
