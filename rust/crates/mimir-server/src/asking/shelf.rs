// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The models one core remembers between questions, so that asking the same
//! one again reads nothing from the database (Go's `GetForAnswer`).

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use kakarot::Result;
use mimir_arch::Architecture;
use mimir_store as tables;
use stormbreaker::driver::postgres::AsyncPgDb;
use stormbreaker::prelude::*;

use super::engine::Engine;
use super::model::Ready;
use crate::auth::internal;
use crate::models::store;
use crate::seen::Changes;

/// How long a model's row is trusted: how late a change made by another
/// server on the same database is seen. One made here is seen at once.
const KEEP: Duration = Duration::from_secs(2);
/// Most models remembered; past it, it starts again empty.
const MOST: usize = 10_000;

/// A model's row and, unless its type is gone from this server, the model
/// ready to be asked.
#[derive(Debug)]
pub struct Shelved {
    pub row: tables::MlModel,
    pub ready: Option<Rc<Ready>>,
}

struct Entry {
    model: Rc<Shelved>,
    state: u64,
    at: Instant,
}

/// The models one core remembers, and the engine that answers with them:
/// what a service needs to ask models.
#[derive(Clone)]
pub struct Shelf {
    engine: Engine,
    changes: Arc<Changes>,
    models: Rc<RefCell<HashMap<String, Entry>>>,
}

/// The type a model's row names: a built-in one, or one people described
/// to this server. Go's `arch.Lookup`.
pub async fn kind(db: &AsyncPgDb, name: &str) -> Result<Option<Architecture>> {
    if let Some(a) = mimir_arch::lookup(name) {
        return Ok(Some(a.clone()));
    }
    let row = tables::Architecture::query()
        .filter(tables::Architecture::NAME.eq(name.to_owned()))
        .first_async(db)
        .await
        .map_err(|e| internal("get architecture", e))?;
    Ok(row.as_ref().map(custom))
}

/// A type someone described. Go's `customArch`.
pub fn custom(a: &tables::Architecture) -> Architecture {
    Architecture {
        name: a.name.clone(),
        title: a.title.clone(),
        description: a.description.clone(),
        input: a.input.clone(),
        answers: if a.output.is_empty() {
            mimir_arch::registry::output::CLASS.to_owned()
        } else {
            a.output.clone()
        },
        items: a.items,
        custom: true,
        ..Architecture::default()
    }
}

impl Shelf {
    pub fn new(engine: Engine, changes: Arc<Changes>) -> Shelf {
        Shelf {
            engine,
            changes,
            models: Rc::default(),
        }
    }

    /// The engine the models are asked through.
    pub fn engine(&self) -> &Engine {
        &self.engine
    }

    /// The model with this id, from a moment ago or read now; `None` when
    /// there is none. The caller checks whose it is.
    pub async fn get(&self, db: &AsyncPgDb, id: &str) -> Result<Option<Rc<Shelved>>> {
        let state = self.changes.count();
        if let Some(e) = self.models.borrow().get(id) {
            if e.state == state && e.at.elapsed() < KEEP {
                return Ok(Some(e.model.clone()));
            }
        }
        let Some(row) = store::model(db, id).await? else {
            return Ok(None);
        };
        let ready = kind(db, &row.architecture)
            .await?
            .map(|k| Rc::new(Ready::live(self.engine.data(), &row, &k)));
        let model = Rc::new(Shelved { row, ready });
        let mut models = self.models.borrow_mut();
        if models.len() >= MOST {
            models.clear();
        }
        // Kept under the count from before it was read: if something
        // changed meanwhile it is read again.
        models.insert(
            id.to_owned(),
            Entry {
                model: model.clone(),
                state,
                at: Instant::now(),
            },
        );
        Ok(Some(model))
    }
}
