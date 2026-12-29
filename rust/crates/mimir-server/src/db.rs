// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! One core's way to a database, connected on first use.

use std::cell::RefCell;
use std::rc::Rc;

use stormbreaker::driver::postgres::AsyncPgDb;

use crate::dburl::Target;

/// A database this core reaches, through its own pool: a kinetio
/// connection stays on the core that opened it. Clones share the pool.
#[derive(Clone)]
pub struct Database {
    url: Option<Rc<str>>,
    pool: Rc<RefCell<Option<AsyncPgDb>>>,
}

impl Database {
    pub fn new(url: Option<String>) -> Database {
        Database {
            url: url.map(Rc::from),
            pool: Rc::default(),
        }
    }

    /// The URL it connects with.
    pub fn url(&self) -> Option<&str> {
        self.url.as_deref()
    }

    /// Whether a URL was given at all.
    pub fn configured(&self) -> bool {
        self.url.is_some()
    }

    /// The pool, connecting it the first time.
    pub async fn get(&self) -> Result<AsyncPgDb, String> {
        let Some(url) = self.url.as_deref() else {
            return Err("no database configured".into());
        };
        let existing = self.pool.borrow().clone();
        if let Some(db) = existing {
            return Ok(db);
        }
        let target = Target::parse(url)?;
        let cores = mimir_os::serve::cores();
        // Boxed: this is once for each core and large, and every call that
        // asks the database would make room for it.
        let options = target.per_core(cores);
        let db = Box::pin(AsyncPgDb::connect_with(&target.url, options))
            .await
            .map_err(|e| e.to_string())?;
        // Another call on this core may have connected meanwhile; keep the
        // first pool so every caller shares one.
        let mut slot = self.pool.borrow_mut();
        Ok(slot.get_or_insert(db).clone())
    }

    /// Whether the database answers: a connection can be had from the pool.
    pub async fn ping(&self) -> Result<(), String> {
        let db = self.get().await?;
        db.pool().get().await.map(drop).map_err(|e| e.to_string())
    }
}
