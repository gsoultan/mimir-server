// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Handing models to workers ahead of any question, so that the first
//! prediction after a run finishes is as quick as the rest. A worker keeps
//! answering with the version it has until the new one is loaded. A failure is
//! only logged: the weights then travel with the first question. What this
//! process answers with itself, it loads itself ([`super::Around::load`]).

use crate::log;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use kinetio::time::timeout;
use mimir_cluster::Handout;
use mimir_os::cpus;
use mimir_runtime::{open_weights, Map};
use mimir_store as tables;
use stormbreaker::driver::postgres::AsyncPgDb;

use super::{store, Workers};
use crate::models::archs::{self, Registry};
use crate::models::keep::live_weights;
use crate::models::store as models;

/// How long handing the models over may take.
pub const LIMIT: Duration = Duration::from_secs(5 * 60);

/// A model's file, for the pool to send. A large one is mapped, so all there
/// is of it in memory is what is written for the worker.
pub(crate) struct Weights(Map);

impl AsRef<[u8]> for Weights {
    fn as_ref(&self) -> &[u8] {
        self.0.bytes()
    }
}

/// Opens a model's file to send it to a worker.
pub(crate) async fn weights(file: PathBuf) -> Result<Weights, String> {
    let opened = cpus::aside(move || open_weights(&file)).await;
    opened.map(Weights).map_err(|e| e.to_string())
}

impl Workers {
    /// Hands a model to the workers that answer for it, in the background:
    /// for the moments a model appears or changes, such as a run
    /// finishing, an upload or a new placement.
    pub fn warm_model(&self, id: &str) {
        let (workers, id) = (self.clone(), id.to_owned());
        drop(kinetio::spawn(async move {
            // What it doesn't finish in time travels with a question.
            let _ = timeout(LIMIT, async {
                let deadline = Instant::now() + LIMIT;
                let db = workers.db().await.ok()?;
                let m = models::model(&db, &id).await.ok()??;
                let reg = models::registry(&db).await.ok()?;
                workers.warm(&m, &reg, deadline).await;
                Some(())
            })
            .await;
        }));
    }

    /// Hands a worker that just connected the models placed on it, so it
    /// answers with them at once.
    pub(super) async fn warm_worker(&self, id: &str) {
        let _ = timeout(LIMIT, async {
            let deadline = Instant::now() + LIMIT;
            let db = self.db().await.ok()?;
            let placed = store::models_on(&db, id).await.ok()?;
            if placed.is_empty() {
                return None;
            }
            let reg = models::registry(&db).await.ok()?;
            for item in placed {
                if let Some(m) = model(&db, &item.id).await {
                    self.warm(&m, &reg, deadline).await;
                }
            }
            Some(())
        })
        .await;
    }

    /// Hands one model over, to whoever would answer for it: workers take
    /// it when this server runs no models, when it is placed on one, or
    /// when only a worker's own code runs it. This process loads the others.
    async fn warm(&self, m: &tables::MlModel, reg: &Registry, deadline: Instant) {
        // Language, speech and photo search models run on the console,
        // loaded on first use.
        let Some(a) = reg.lookup(&m.architecture).filter(|a| !a.on_console) else {
            return;
        };
        if self.shared().options().local && m.worker_id.is_empty() && !a.custom {
            self.shared().0.around.load(m);
            return;
        }
        let (input_shape, labels) = archs::resolve(Some(a), &m.input_shape, &m.labels);
        let handout = Handout {
            model_id: &m.id,
            version: &m.sha256,
            worker_id: &m.worker_id,
            architecture: &a.name,
            input_shape: &input_shape,
            labels,
        };
        let file = live_weights(&self.data, m).await;
        let (took, failed) = self
            .pool()
            .warm(&handout, deadline, async || weights(file).await)
            .await;
        let id = &m.id;
        if let Some(why) = failed {
            log::warn(
                "warm: a worker couldn't load the model; it gets the weights with its first prediction",
                &[("model_id", id.into()), ("error", why.to_string().into())],
            );
        } else if took > 0 {
            log::info(
                "warm: workers loaded the model",
                &[("model_id", id.into()), ("workers", took.into())],
            );
        }
    }
}

/// A model that is still there.
async fn model(db: &AsyncPgDb, id: &str) -> Option<tables::MlModel> {
    models::model(db, id).await.ok()?
}
