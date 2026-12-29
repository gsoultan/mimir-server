// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Asking models questions through the API: `PredictService`, and what
//! else of the API asks them. [`Asks`] holds what these calls need on one
//! core; the calls themselves are in one file per subject:
//!
//! - [`ask`]: `Predict`, and what a person reads when a model can't answer.
//! - [`known`]: answers people gave a model to give without being asked.
//! - [`details`]: models that pull details out of text.
//! - [`exams`]: a version's answers to a model's test questions.
//! - [`trials`]: a version tried on part of the questions, or on copies.
//! - [`explain`]: how much each column moved an answer.
//! - [`flips`]: the smallest change that gives another answer.
//! - [`writing`]: language models writing, whole or piece by piece.
//! - [`search`]: embeddings, and passages put in order.
//! - [`media`]: recordings written down, photos matched with words.
//! - [`device`]: a model for a browser to answer with.
//! - [`finding`]: which model one of these calls means.
//!
//! Documents and the OpenAI-style API have models write, embed, rank and
//! listen through the public methods of [`Asks`].

mod ask;
mod details;
pub mod device;
mod exams;
mod explain;
pub mod finding;
mod flips;
mod known;
pub mod media;
mod places;
mod remembered;
pub mod search;
mod trials;
pub mod writing;

use std::rc::Rc;
use std::sync::atomic::AtomicUsize;
use std::sync::Arc;

use kakarot::grpcx::{self, Named};
use kakarot::{Ctx, Endpoint, Result, ServerStream};
use mimir_runtime::{Cache, Cancel};
use mimir_store as tables;
use stormbreaker::driver::postgres::AsyncPgDb;

use crate::accounts::service::{valid_id, Recorder};
use crate::app::Core;
use crate::asking::{Engine, Ready, Shelf, Shelved};
use crate::auth::{internal, Guard, Principal};
use crate::db::Database;
use crate::models::service::{not_found, ModelService};
use crate::models::Models;
use crate::quality::answers::Answers;
use crate::usage::Meter;

pub use trials::forget;

use known::Known;
use places::Places;
use remembered::Remembered;
use writing::Files;

kakarot::grpc_service!(pub PredictService = "mimir.v1.PredictService");

/// What the cores of one server share for these calls.
#[derive(Debug, Default)]
pub struct Together {
    /// How many shadow answers are being worked out.
    shadows: AtomicUsize,
    /// Room for the models that hold a thread while they work.
    places: Places,
    /// Whether language models answer with a smaller one guessing ahead.
    helpers: bool,
}

impl Together {
    /// `helper_models` is the flag of that name: only "on" uses helpers
    /// here, since they are slower on a processor.
    pub fn new(helper_models: &str) -> Together {
        Together {
            helpers: helper_models == "on",
            ..Together::default()
        }
    }
}

/// Who has a model asked, for the limits on predictions.
#[derive(Clone, Copy)]
pub enum Asker<'a> {
    /// The caller of a call. When they are over a limit, the answer to the
    /// call says when to try again.
    Caller(&'a Ctx, &'a Principal),
    /// The server itself, which no limit counts.
    Server,
}

/// Tells work to stop when whoever waits for it is gone.
struct Stopping(Cancel);

impl Stopping {
    fn new() -> Stopping {
        Stopping(Cancel::new())
    }
}

impl Drop for Stopping {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

/// What asking models takes on one core.
pub struct Asks {
    db: Database,
    /// The models this core remembers, and the engine that runs them.
    shelf: Shelf,
    meter: Arc<Meter>,
    answers: Arc<Answers>,
    record: Recorder,
    together: Arc<Together>,
    /// The known answers of the models asked lately.
    known: Remembered<Vec<Known>>,
    /// The versions on trial of the models asked lately.
    tried: Remembered<Option<Rc<Ready>>>,
    /// The models of the teams that asked by name lately.
    teams: Remembered<Vec<tables::MlModel>>,
    /// The helpers of the language models asked lately.
    helpers: Remembered<Option<Files>>,
}

impl Asks {
    pub fn new(c: &Core) -> Rc<Asks> {
        let changes = &c.shared.changes;
        Rc::new(Asks {
            db: c.db.clone(),
            shelf: c.shelf.clone(),
            meter: c.shared.meter.clone(),
            answers: c.shared.answers.clone(),
            record: c.record.clone(),
            together: c.shared.together.clone(),
            known: Remembered::new(known::KEEP, changes.clone()),
            tried: Remembered::new(trials::KEEP, changes.clone()),
            teams: Remembered::new(finding::KEEP, changes.clone()),
            helpers: Remembered::new(writing::HELPER_KEEP, changes.clone()),
        })
    }

    /// `PredictService` behind `guard`, without its `SendFeedback`.
    pub fn service(self: &Rc<Self>, guard: &Guard) -> grpcx::Service<PredictService> {
        let svc = grpcx::Service::<PredictService>::new(&[]);
        svc.intercept(guard.interceptor());
        svc.unary("Predict", endpoint(self, Asks::predict));
        svc.unary("Explain", endpoint(self, Asks::explain));
        svc.unary("ExplainModel", endpoint(self, Asks::explain_model));
        svc.unary("FindFlips", endpoint(self, Asks::find_flips));
        svc.unary("Generate", endpoint(self, Asks::generate));
        let asks = self.clone();
        svc.server_stream(
            "GenerateStream",
            ServerStream::new(move |ctx, req| asks.generate_stream(ctx, req)),
        );
        let asks = self.clone();
        svc.server_stream(
            "Chat",
            ServerStream::new(move |ctx, req| asks.chat(ctx, req)),
        );
        svc
    }

    /// Adds the calls about a model that are answered from what this
    /// process keeps in memory.
    pub fn add_model_calls(self: &Rc<Self>, svc: &grpcx::Service<ModelService>, models: &Models) {
        known::add_calls(self, svc, models);
        exams::add_calls(self, svc, models);
        trials::add_calls(self, svc, models);
    }

    async fn db(&self) -> Result<AsyncPgDb> {
        self.db.get().await.map_err(|e| internal("database", e))
    }

    /// The engine the models are asked through.
    pub fn engine(&self) -> &Engine {
        self.shelf.engine()
    }

    /// Counts one more prediction of whoever asks, unless they are over a
    /// limit.
    async fn admit_asker(&self, db: &AsyncPgDb, by: Asker<'_>) -> Result<()> {
        match by {
            Asker::Caller(ctx, p) => self.admit(ctx, db, p).await,
            Asker::Server => Ok(()),
        }
    }

    /// Has the models of the console work on a thread that may block. The
    /// work is told to stop when this is dropped, as when the caller goes
    /// away.
    async fn blocking<T: Send + 'static>(
        &self,
        work: impl FnOnce(&Cache, &Cancel) -> mimir_runtime::Result<T> + Send + 'static,
    ) -> mimir_runtime::Result<T> {
        let place = self.together.places.take().await;
        let stop = Stopping::new();
        let (cache, cancel) = (self.engine().cache().clone(), stop.0.clone());
        kinetio::spawn_blocking(move || {
            let _place = place;
            work(&cache, &cancel)
        })
        .await
    }

    /// Go's `getForAnswer`: a model of the caller's team that the caller
    /// may reach, remembered from a moment ago. Any other reads as
    /// missing, so the ids don't leak.
    async fn model(&self, db: &AsyncPgDb, p: &Principal, id: &str) -> Result<Rc<Shelved>> {
        if !valid_id(id) {
            return Err(not_found(id));
        }
        match self.shelf.get(db, id).await? {
            Some(m) if reaches(p, &m.row) => Ok(m),
            _ => Err(not_found(id)),
        }
    }
}

/// Whether the model is one of p's team that p may use.
fn reaches(p: &Principal, m: &tables::MlModel) -> bool {
    m.team_id.as_deref().unwrap_or("") == p.team() && p.access.allows(&m.id)
}

/// An endpoint answered by a method of [`Asks`].
fn endpoint<Req, Resp, F>(asks: &Rc<Asks>, f: F) -> Endpoint<Req, Resp>
where
    Req: 'static,
    Resp: 'static,
    F: AsyncFn(&Rc<Asks>, Ctx, Req) -> Result<Resp> + 'static,
{
    let (asks, f) = (asks.clone(), Rc::new(f));
    Endpoint::new(async move |ctx: Ctx, req: Req| f(&asks, ctx, req).await)
}

/// The paths of the methods served, for the front.
pub fn paths<N: Named + 'static>(svc: &grpcx::Service<N>) -> Vec<String> {
    svc.methods()
        .into_iter()
        .map(|m| format!("/{}/{m}", N::NAME))
        .collect()
}
