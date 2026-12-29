// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What the visit calls use of the rest of the server: its models and
//! solutions, its queue of training runs, and the loop that makes plans.

use std::rc::Rc;

use kakarot::Error;
use mimir_arch::ask::{encode, Files};
use mimir_runtime::Cancel;
use mimir_visits::plan::{Answer, Fields};
use stormbreaker::driver::postgres::AsyncPgDb;

use crate::alerts::Notifier;
use crate::app::Core;
use crate::asking::{Ready, Shelf};
use crate::background::Queue;
use crate::solutions::service::Solutions;
use crate::training::calls::Training;

/// The parts of the server that the visit calls use.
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

    /// The model `id`, to be asked with [`Partners::ask`]; none when it is
    /// gone or can't answer. It is read once for all the questions there are,
    /// so that they are answered even while the database is away.
    pub(super) async fn model(&self, db: &AsyncPgDb, id: &str) -> Result<Option<Rc<Ready>>, Error> {
        let kept = self.shelf.get(db, id).await?;
        Ok(kept.and_then(|s| s.ready.clone()))
    }

    /// Asks a model each question and answers them in order: none for one it
    /// couldn't answer.
    pub(super) async fn ask(
        &self,
        model: Option<&Ready>,
        questions: &[Fields],
    ) -> Vec<Option<Answer>> {
        let mut out: Vec<Option<Answer>> = questions.iter().map(|_| None).collect();
        let Some(m) = model else {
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
        let answers = self.shelf.engine().answer_all(m, inputs, &stop).await;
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
