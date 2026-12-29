// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What every runner of queued work reads and tells: scorings, solutions
//! and documents.

use std::path::Path;

use kakarot::Error;
use stormbreaker::driver::postgres::AsyncPgDb;

use crate::accounts::service::Recorder;
use crate::alerts::Notifier;
use crate::app::Core;
use crate::asking::Shelf;
use crate::db::Database;
use crate::models::event::{emit_in, Json};
use crate::secret::SecretBox;

/// Who does what a runner did, in the audit log.
const SERVER: &str = "server";

/// What failed when the server itself did: Go's `panicFailure`.
pub const BROKE: &str = "Something went wrong on the server. It's been logged; try again.";

/// How often work going on writes its progress and looks for a cancel:
/// Go's `scoringCheck`.
pub const CHECK: std::time::Duration = std::time::Duration::from_secs(2);

/// How many rows are answered together before they are written: Go's
/// `scoringChunk`.
pub const PAGE: usize = 512;

#[derive(Clone)]
pub struct Runs {
    pub db: Database,
    pub secrets: Option<SecretBox>,
    /// The data folder.
    pub data: String,
    pub record: Recorder,
    pub notifier: Option<Notifier>,
    /// The models to ask.
    pub shelf: Shelf,
}

/// How a piece of work ended, for the team's log, its webhooks and the
/// server's owners.
pub struct Ended<'a> {
    pub team: &'a str,
    /// The kind of work: "scoring".
    pub what: &'a str,
    pub name: &'a str,
    /// Why it failed, for people.
    pub failure: Option<&'a str>,
    /// What the log says when it didn't.
    pub detail: String,
    pub event: Vec<(&'static str, Json)>,
}

impl Runs {
    /// What the runners of one thread do their work with.
    pub fn of(core: &Core) -> Runs {
        let shared = &core.shared;
        Runs {
            db: core.db.clone(),
            secrets: shared.secrets.clone(),
            data: shared.data.clone(),
            record: core.record.clone(),
            notifier: Some(Notifier::new(core.db.clone(), shared.secrets.clone())),
            shelf: core.shelf.clone(),
        }
    }

    pub async fn db(&self) -> Result<AsyncPgDb, Error> {
        self.db
            .get()
            .await
            .map_err(|e| crate::auth::internal("database", e))
    }

    /// Records how work ended, announces it, and tells the owners of one
    /// that failed.
    pub async fn tell(&self, db: &AsyncPgDb, e: Ended<'_>) {
        let (how, detail) = match e.failure {
            None => ("finished", e.detail.as_str()),
            Some(why) => ("failed", why),
        };
        let kind = format!("{}.{how}", e.what);
        self.record
            .audit_in(e.team, SERVER, &kind, e.name, detail)
            .await;
        emit_in(db, e.team, &kind, e.event).await;
        if let (Some(why), Some(notifier)) = (e.failure, &self.notifier) {
            let what = capital(e.what);
            notifier
                .notify(&format!("{what} failed: {}", e.name), why)
                .await;
        }
    }
}

fn capital(s: &str) -> String {
    let mut rest = s.chars();
    match rest.next() {
        Some(c) => c.to_uppercase().chain(rest).collect(),
        None => String::new(),
    }
}

/// Removes a file; one that isn't there is as well.
pub async fn remove(path: &Path) {
    let at = path.to_owned();
    crate::files::aside(move || {
        let _ = std::fs::remove_file(at);
    })
    .await;
}
