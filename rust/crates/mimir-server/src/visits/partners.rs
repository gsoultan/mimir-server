// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What the visit calls use of the rest of a server on its own: its models
//! and solutions, its queue of training runs, and the loop that makes
//! plans. A server with a Go server behind it has none of it, and leaves
//! the calls that need it to that one.

use kakarot::{Code, Ctx, Error};
use mimir_arch::ask::{encode, Files};
use mimir_runtime::Cancel;
use mimir_visits::plan::{Answer, Fields};
use stormbreaker::driver::postgres::AsyncPgDb;

use crate::alerts::Notifier;
use crate::app::Core;
use crate::asking::Shelf;
use crate::background::Queue;
use crate::front::pass_to_go;
use crate::solutions::service::Solutions;
use crate::training::calls::Training;

/// The parts of a server on its own that the visit calls use.
#[derive(Clone)]
pub struct Partners {
    pub(super) shelf: Shelf,
    pub(super) solutions: Solutions,
    pub(super) training: Training,
    /// Wakes the loop that makes plans, and cuts one short.
    pub(super) plans: Queue,
    pub(super) notifier: Notifier,
}

impl Partners {
    pub fn of(core: &Core) -> Partners {
        Partners {
            shelf: core.shelf.clone(),
            solutions: core.solutions(),
            training: Training::new(core),
            plans: core.shared.plans.clone(),
            notifier: Notifier::new(core.db.clone(), core.shared.secrets.clone()),
        }
    }

    /// Asks the model `id` each question and answers them in order: none
    /// for one it couldn't answer. Go's `askAll` for one lot.
    pub(super) async fn ask(
        &self,
        db: &AsyncPgDb,
        id: &str,
        questions: &[Fields],
    ) -> Vec<Option<Answer>> {
        let mut out: Vec<Option<Answer>> = questions.iter().map(|_| None).collect();
        let kept = self.shelf.get(db, id).await.ok().flatten();
        let Some(m) = kept.and_then(|s| s.ready.clone()) else {
            return out;
        };
        let (mut inputs, mut asked) = (Vec::with_capacity(questions.len()), Vec::new());
        for (slot, q) in out.iter_mut().zip(questions) {
            if let Ok(x) = encode(&m.kind, &m.columns, &m.features, q, Files::default()) {
                inputs.push(x);
                asked.push(slot);
            }
        }
        // Whoever asks lets go of the answers by dropping this.
        let stop = Cancel::new();
        let answers = self.shelf.engine().answer_all(&m, inputs, &stop).await;
        for (slot, a) in asked.into_iter().zip(answers) {
            *slot = a.ok().map(|a| Answer {
                output: a.output,
                probability: a.probability,
            });
        }
        out
    }

    /// Lets go of a model that was deleted, wherever it is kept loaded.
    pub(super) fn forget(&self, model_id: &str) {
        self.shelf.engine().forget(model_id);
    }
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
