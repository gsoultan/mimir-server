// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What the visit calls need from the rest of the server: answers of
//! trained models and of solutions, and training runs. Each is a trait
//! the server gives an implementation of when it has one ([`Partners`]);
//! until then the calls that need it are passed to the Go server.

use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;

use kakarot::{Code, Ctx, Error, Result};
use mimir_store as tables;
use mimir_visits::plan::{Answer, Fields};
use stormbreaker::driver::postgres::AsyncPgDb;

use super::planner::Planner;
use crate::auth::Principal;
use crate::front::pass_to_go;

/// An answer that comes later, on the core that asked.
pub type Later<'a, T> = Pin<Box<dyn Future<Output = T> + 'a>>;

/// Answers with the team's trained models.
pub trait Models {
    /// Asks `model` each question, a few at a time, and answers them in
    /// order: none for one it couldn't answer. Go's `askAll` for one chunk:
    /// each question is encoded as `ask.Encode` does and bounded by the
    /// time a prediction may take.
    fn ask<'a>(
        &'a self,
        model: &'a tables::MlModel,
        questions: Vec<Fields>,
    ) -> Later<'a, Vec<Option<Answer>>>;

    /// Lets go of a model that was deleted, wherever it is kept loaded.
    fn forget(&self, model_id: &str);
}

/// Answers rows with a saved solution.
pub trait Solutions {
    /// Readies `solution` for rows with the columns `header`, or says why
    /// it can't answer them. Go's `planSolution`.
    fn open<'a>(
        &'a self,
        solution: &'a tables::Solution,
        header: &'a [String],
    ) -> Later<'a, Result<std::result::Result<Box<dyn Ranking>, String>>>;
}

/// A solution ready to answer rows.
pub trait Ranking {
    /// The columns of a row it answered.
    fn columns(&self) -> &[String];
    /// The column of its main answer.
    fn main(&self) -> &str;
    /// Whether its steps compare a row with all the others, so the rows
    /// must come in one go.
    fn list_wide(&self) -> bool;
    /// The rows with its columns filled in, one for each and in order.
    fn answer<'a>(&'a self, rows: Vec<Vec<String>>) -> Later<'a, Vec<Vec<String>>>;
}

/// A training run to add to the queue. What isn't here is as the Go
/// server's defaults for a table are.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct NewRun {
    pub name: String,
    pub description: String,
    pub architecture: String,
    pub dataset_id: String,
    /// The rows of the dataset, which set how big its batches are.
    pub rows: i64,
    pub hold_out: f64,
    /// Who started it, as the audit log names them.
    pub created_by: String,
    pub team: String,
    /// The order forecast it is taught for, if one.
    pub forecast_id: String,
}

/// The queue of training runs.
pub trait Runs {
    /// Refuses when the caller already has as many runs waiting or
    /// learning as the limits allow. Go's `checkTrainingLimit`.
    fn room<'a>(&'a self, db: &'a AsyncPgDb, p: &'a Principal) -> Later<'a, Result<()>>;
    /// Adds a run to the queue and gives its id. Go's `CreateJob`.
    fn add<'a>(&'a self, db: &'a AsyncPgDb, run: NewRun) -> Later<'a, Result<String>>;
    /// Says there is something new to learn. Go's `KickTraining`.
    fn kick(&self);
}

/// Tells the admins something, with a subject and a text: Go's
/// `Notifier.Notify`.
pub type Alert = Rc<dyn Fn(&str, &str)>;

/// What the rest of the server gives the visit calls. What isn't given
/// leaves the calls that need it to the Go server.
#[derive(Clone, Default)]
pub struct Partners {
    pub models: Option<Rc<dyn Models>>,
    pub solutions: Option<Rc<dyn Solutions>>,
    pub runs: Option<Rc<dyn Runs>>,
    /// The loop that makes plans, where this server runs it.
    pub planner: Option<Planner>,
    pub alert: Option<Alert>,
    /// The memory there is for training, in bytes, which limits how many
    /// rows of a big query are kept.
    pub memory: Option<i64>,
}

/// Who does what this server can't: the Go server for a call, no one for
/// work done between calls.
#[derive(Clone, Copy)]
pub enum Fallback<'a> {
    Go(&'a Ctx),
    None,
}

impl Fallback<'_> {
    /// The error that hands the work over; `why` is for people where there
    /// is no one to hand it to.
    pub fn pass(self, why: &str) -> Error {
        match self {
            Fallback::Go(ctx) => pass_to_go(ctx, why),
            Fallback::None => Error::new(Code::INVALID, why),
        }
    }
}
