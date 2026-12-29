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
//! - [`exams`]: a version's answers to a model's test questions.
//! - [`trials`]: a version tried on part of the questions, or on copies.

mod ask;
mod exams;
mod known;
mod remembered;
mod trials;

use std::rc::Rc;
use std::sync::atomic::AtomicUsize;
use std::sync::Arc;

use kakarot::grpcx::{self, Named};
use kakarot::{Ctx, Endpoint, Result};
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
use remembered::Remembered;

kakarot::grpc_service!(pub PredictService = "mimir.v1.PredictService");

/// What the cores of one server share for these calls.
#[derive(Debug, Default)]
pub struct Together {
    /// How many shadow answers are being worked out.
    shadows: AtomicUsize,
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
        })
    }

    /// `PredictService` behind `guard`, without its `SendFeedback`.
    pub fn service(self: &Rc<Self>, guard: &Guard) -> grpcx::Service<PredictService> {
        let svc = grpcx::Service::<PredictService>::new(&[]);
        svc.intercept(guard.interceptor());
        svc.unary("Predict", endpoint(self, Asks::predict));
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
