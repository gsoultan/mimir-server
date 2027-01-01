// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What the history of a run says in a few numbers. A list of runs shows how
//! well each did, and a guess of how long another takes goes by how long they
//! took; neither needs every pass each made.

use std::collections::HashMap;

use kakarot::Result;
use mimir_training::Epoch;
use serde_json::Value;
use stormbreaker::driver::postgres::AsyncPgDb;

use super::ended::Run;
use super::proto::last_accuracy;
use super::service::Models;
use super::store::{db_err, histories};
use crate::files;
use crate::training::rows::read;

/// The passes a run made.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Passes {
    pub count: usize,
    /// What they took together.
    pub millis: i64,
    /// How well the last one did.
    pub accuracy: f64,
}

impl Passes {
    fn of(history: Value) -> Passes {
        let accuracy = last_accuracy(&history);
        let all: Vec<Epoch> = read(history);
        let took = all.iter().map(|e| e.millis);
        Passes {
            count: all.len(),
            millis: took.fold(0, i64::saturating_add),
            accuracy,
        }
    }
}

impl Models {
    /// What the histories of these runs say, by the runs' ids. That of a run
    /// that is over is read once.
    pub(crate) async fn passes(
        &self,
        db: &AsyncPgDb,
        runs: &[Run<'_>],
    ) -> Result<HashMap<String, Passes>> {
        let told = async |ids: Vec<String>| {
            let read = histories(db, ids).await.map_err(db_err("read histories"))?;
            let each = |(id, history)| (id, Passes::of(history));
            Ok(files::aside(move || read.into_iter().map(each).collect()).await)
        };
        self.ended.of(runs, told).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_history_is_added_up() {
        let three = json!([
            {"epoch": 1, "loss": 0.9, "accuracy": 0.5, "val_loss": 0.8, "millis": 200},
            {"epoch": 2, "loss": 0.7, "accuracy": 0.9, "val_loss": 0.6, "millis": 300},
            {"epoch": 3, "loss": 0.6, "accuracy": 0.8, "val_loss": 0.7, "millis": 100},
        ]);
        let want = Passes {
            count: 3,
            millis: 600,
            accuracy: 0.8,
        };
        assert_eq!(Passes::of(three), want);
        for none in [json!([]), json!({}), Value::Null] {
            assert_eq!(Passes::of(none), Passes::default());
        }
        let long = json!([{"millis": i64::MAX}, {"millis": 1}]);
        assert_eq!(Passes::of(long).millis, i64::MAX);
    }
}
