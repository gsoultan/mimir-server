// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What solutions name only by its id: the tables and connections their rows
//! come from, the solutions and forecasts they ask and their models. A page
//! shows up to a thousand solutions, so the names for all of them are read
//! together, each kind at once.

use std::collections::{HashMap, HashSet};
use std::future::Future;

use mimir_arch::Architecture;
use mimir_store as tables;
use stormbreaker::driver::postgres::AsyncPgDb;
use stormbreaker::prelude::*;

use super::steps::{arr, s};
use super::store::{open, sealed_for, Solution};
use crate::datasets::store as datasets;
use crate::scorings::models;
use crate::secret::SecretBox;

/// The most ids asked for at once.
const PART: usize = 1000;

/// The names, by id. What was deleted has none, nor has what can't be read.
#[derive(Default)]
pub(super) struct Names {
    datasets: HashMap<String, String>,
    connections: HashMap<String, String>,
    solutions: HashMap<String, Owned>,
    forecasts: HashMap<String, Owned>,
    models: HashMap<String, (Owned, String)>,
    /// The kinds of model that people described.
    customs: Vec<Architecture>,
}

/// A name that is only for one team.
struct Owned {
    team: String,
    name: String,
}

impl Owned {
    fn of(team: Option<String>, name: String) -> Owned {
        let team = team.unwrap_or_default();
        Owned { team, name }
    }

    fn for_team(&self, team: &str) -> Option<&str> {
        (self.team == team).then_some(self.name.as_str())
    }
}

#[derive(Default)]
struct Ids {
    datasets: HashSet<String>,
    connections: HashSet<String>,
    solutions: HashSet<String>,
    forecasts: HashSet<String>,
    models: HashSet<String>,
}

impl Ids {
    fn add(&mut self, sol: &Solution) {
        self.datasets.insert(sol.row.dataset_id.clone());
        self.connections.insert(sol.row.connection_id.clone());
        for l in arr(sol.steps(), "lists") {
            self.datasets.insert(s(l, "dataset_id"));
            self.connections.insert(s(l, "connection_id"));
            self.solutions.insert(s(l, "solution_id"));
        }
        for q in arr(sol.steps(), "questions") {
            self.solutions.insert(s(q, "solution_id"));
            self.forecasts.insert(s(q, "forecast_id"));
            self.models.insert(s(q, "model_id"));
        }
    }
}

/// What `ask` gives for `ids`, a part of them at a time.
async fn all<T, F>(ids: HashSet<String>, ask: impl Fn(Vec<String>) -> F) -> Vec<T>
where
    F: Future<Output = Result<Vec<T>, stormbreaker::Error>>,
{
    let ids: Vec<String> = ids.into_iter().filter(|id| !id.is_empty()).collect();
    let mut out = Vec::new();
    for part in ids.chunks(PART) {
        out.extend(ask(part.to_vec()).await.unwrap_or_default());
    }
    out
}

impl Names {
    /// Those that `sols` need.
    pub async fn of(
        db: &AsyncPgDb,
        secrets: Option<&SecretBox>,
        sols: impl IntoIterator<Item = &Solution>,
    ) -> Names {
        use tables::{Connection as C, Dataset as D, MlModel as M, VisitForecast as F};
        type S = tables::Solution;
        let mut ids = Ids::default();
        for sol in sols {
            ids.add(sol);
        }
        let mut out = Names {
            customs: datasets::customs(db).await.unwrap_or_default(),
            ..Names::default()
        };
        let ask = |ids| async {
            let rows = D::query().filter(D::ID.is_in(ids));
            rows.project_async(db, (D::ID, D::NAME)).await
        };
        out.datasets.extend(all(ids.datasets, ask).await);
        if let Some(secrets) = secrets {
            let ask = |ids| async {
                let rows = C::query().filter(C::ID.is_in(ids));
                rows.project_async(db, (C::ID, C::NAME, C::SECRET)).await
            };
            for (id, name, secret) in all(ids.connections, ask).await {
                let sealed_for = format!("connections.secret:{id}");
                if secrets.open(&secret, &sealed_for).is_ok() {
                    out.connections.insert(id, name);
                }
            }
        }
        let ask = |ids| async {
            let rows = S::query().filter(S::ID.is_in(ids));
            let wanted = (S::ID, S::NAME, S::TEAM_ID, S::DSN);
            rows.project_async(db, wanted).await
        };
        for (id, name, team, dsn) in all(ids.solutions, ask).await {
            if open(secrets, &dsn, &sealed_for(&id)).is_ok() {
                out.solutions.insert(id, Owned::of(team, name));
            }
        }
        let ask = |ids| async {
            let rows = F::query().filter(F::ID.is_in(ids));
            let wanted = (F::ID, F::NAME, F::TEAM_ID, F::DSN);
            rows.project_async(db, wanted).await
        };
        for (id, name, team, dsn) in all(ids.forecasts, ask).await {
            let sealed_for = format!("visit_forecasts.dsn:{id}");
            if open(secrets, &dsn, &sealed_for).is_ok() {
                out.forecasts.insert(id, Owned::of(team, name));
            }
        }
        let ask = |ids| async {
            let rows = M::query().filter(M::ID.is_in(ids));
            let wanted = (M::ID, M::NAME, M::TEAM_ID, M::ARCHITECTURE);
            rows.project_async(db, wanted).await
        };
        for (id, name, team, kind) in all(ids.models, ask).await {
            out.models.insert(id, (Owned::of(team, name), kind));
        }
        out
    }

    pub fn dataset(&self, id: &str) -> Option<&str> {
        self.datasets.get(id).map(String::as_str)
    }

    pub fn connection(&self, id: &str) -> Option<&str> {
        self.connections.get(id).map(String::as_str)
    }

    /// A solution of `team`.
    pub fn solution(&self, id: &str, team: &str) -> Option<&str> {
        self.solutions.get(id)?.for_team(team)
    }

    /// A forecast of `team`.
    pub fn forecast(&self, id: &str, team: &str) -> Option<&str> {
        self.forecasts.get(id)?.for_team(team)
    }

    /// A model of `team`, and what it answers with; "" when it can't answer
    /// rows.
    pub fn model(&self, id: &str, team: &str) -> Option<(&str, &'static str)> {
        let (owned, kind) = self.models.get(id)?;
        let kind = models::scorable(models::lookup(kind, &self.customs));
        Some((owned.for_team(team)?, kind.map_or("", models::answers_of)))
    }
}
