// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! `SetVisitForecastQuery`: a query a forecast or a model from a history is
//! taught by put right. The rows are read by the new query before anything is
//! kept, so one that fails or gives too little changes nothing.

use kakarot::{Code, Ctx, Error, Result};
use mimir_api::mimir::v1 as pb;
use mimir_store::VisitForecast as Forecast;

use super::history::Spec;
use super::records::{self, capital};
use super::service::{caller, from_history, invalid, Visits};
use super::teaching::taught_now;
use super::{example, forecast, forecast_store};
use crate::accounts::service::actor;
use crate::auth::MODELS_WRITE;
use crate::files;

/// `fc` reading a table by query `q` instead; none when it doesn't read that
/// table by a query. A list of a history may run its query on a connection of
/// its own.
fn with_query(fc: &Forecast, table: &str, log: i32, q: &str) -> Option<Forecast> {
    let mut fc = fc.clone();
    if from_history(&fc) {
        let mut spec = Spec::of(&fc.spec).normal();
        let (query, from) = match table {
            "log" => {
                let l = spec.logs.get_mut(usize::try_from(log).ok()?)?;
                (&mut l.query, &l.from)
            }
            "details" => {
                let d = spec.details.as_mut()?;
                (&mut d.query, &d.from)
            }
            _ => return None,
        };
        let own = !from.connection_id.is_empty();
        if !from.dataset_id.is_empty() || (!own && fc.driver.is_empty()) {
            return None;
        }
        change(query, q)?;
        if table == "log" && log == 0 && !own {
            q.clone_into(&mut fc.orders_query); // kept beside the spec, as when it was made
        }
        fc.spec = spec.to_json();
        return Some(fc);
    }
    if fc.driver.is_empty() {
        return None;
    }
    let query = match table {
        "orders" => &mut fc.orders_query,
        "visits" => &mut fc.visits_query,
        "promos" => &mut fc.promos_query,
        "days_off" => &mut fc.days_off_query,
        _ => return None,
    };
    change(query, q)?;
    Some(fc)
}

/// Puts `q` in place of a query, when there is one.
fn change(query: &mut String, q: &str) -> Option<()> {
    if query.is_empty() {
        return None;
    }
    q.clone_into(query);
    Some(())
}

/// The history a forecast is taught from.
enum History {
    Orders(Box<forecast::History>),
    Records(Box<records::History>),
}

/// What the new query's rows show, and why they can't be learned from, ""
/// when they can.
type Shown = (History, serde_json::Value, String);

/// Why examples can't be made, as a sentence.
fn or_why<T>(examples: std::result::Result<T, String>) -> String {
    examples
        .err()
        .map(|e| capital(&e) + ".")
        .unwrap_or_default()
}

impl Visits {
    pub(super) async fn set_visit_forecast_query(
        &self,
        ctx: Ctx,
        req: pb::SetVisitForecastQueryRequest,
    ) -> Result<pb::SetVisitForecastQueryResponse> {
        let p = caller(&ctx)?;
        if !p.can(MODELS_WRITE) {
            return Err(Error::new(
                Code::FORBIDDEN,
                "Only people who may change models can change this.",
            ));
        }
        let partners = req.teach.then(|| self.partners()).transpose()?;
        let runs = partners.as_ref().map(|p| &p.training);
        let db = self.db().await?;
        let fc = self.forecast_for(&db, p, &req.id).await?;
        let q = req.query.trim();
        if q.is_empty() {
            return Err(invalid("Give the new query."));
        }
        let next = with_query(&fc, &req.table, req.log, q).ok_or_else(|| {
            invalid("It doesn't read that table by a query, so there is no query to change.")
        })?;
        if self.being_taught(&db, &fc).await {
            return Err(taught_now());
        }
        if let Some(runs) = runs {
            runs.check_limit(&db, p).await?;
        }
        let (h, findings, problem) = self.shown_by(&next).await?;
        if !problem.is_empty() {
            return Err(invalid(format!("Nothing was changed, because the new query's rows can't be learned from. {problem}")));
        }
        forecast_store::set_queries(&db, &next, findings).await?;
        let table = req.table.replace('_', " ");
        self.record
            .audit(
                p,
                "visit_forecast.query",
                &fc.name,
                &format!("reads the {table} by a new query"),
            )
            .await;
        let fc = match (runs, h) {
            (None, _) => self.read_again(&db, &fc.id).await?,
            (Some(runs), History::Orders(h)) => {
                self.teach_forecast(&db, runs, next, *h, &actor(p)).await?
            }
            (Some(runs), History::Records(h)) => {
                self.teach_history(&db, runs, next, *h, &actor(p)).await?
            }
        };
        Ok(pb::SetVisitForecastQueryResponse {
            forecast: Some(self.forecast_proto(&db, p, fc).await),
        })
    }

    /// Reads a forecast's rows by its queries, and tries to make examples
    /// of them.
    async fn shown_by(&self, fc: &Forecast) -> Result<Shown> {
        let today = example::today();
        if from_history(fc) {
            let (h, found) = self.model_history(fc).await?.map_err(invalid)?;
            return Ok(files::aside(move || {
                let mut problem = found.problem.clone();
                if problem.is_empty() {
                    problem = or_why(h.examples(today));
                }
                (History::Records(Box::new(h)), found.to_json(None), problem)
            })
            .await);
        }
        let h = self.forecast_history(fc).await?.map_err(invalid)?;
        Ok(files::aside(move || {
            let found = h.find(today);
            let mut problem = found.problem.clone();
            if problem.is_empty() {
                problem = or_why(h.examples(today, found.order_delay));
            }
            (History::Orders(Box::new(h)), found.to_json(0, 0.0), problem)
        })
        .await)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_query_is_changed_only_where_there_is_one() {
        let mut fc = forecast_store::blank();
        fc.orders_query = "SELECT o".into();
        fc.days_off_query = "SELECT d".into();
        assert!(with_query(&fc, "orders", 0, "new").is_none(), "an upload");
        fc.driver = "postgres".into();
        let next = |table| with_query(&fc, table, 0, "new");
        assert_eq!(next("orders").unwrap().orders_query, "new");
        assert_eq!(next("days_off").unwrap().days_off_query, "new");
        assert!(next("visits").is_none());
        assert!(next("log").is_none());
    }

    #[test]
    fn a_historys_queries_are_changed_in_its_spec() {
        let mut fc = forecast_store::blank();
        fc.driver = "postgres".into();
        fc.orders_query = "SELECT a".into();
        fc.spec = json!({"logs": [
            {"name": "a", "who": "id", "when": "day", "query": "SELECT a"},
            {"name": "b", "who": "id", "when": "day"},
            {"name": "c", "who": "id", "when": "day", "query": "SELECT c"},
        ]});
        let next = |table, log| with_query(&fc, table, log, "new");
        let first = next("log", 0).unwrap();
        assert_eq!(first.orders_query, "new");
        assert_eq!(Spec::of(&first.spec).logs[0].query, "new");
        let third = next("log", 2).unwrap();
        assert_eq!(third.orders_query, "SELECT a");
        assert_eq!(Spec::of(&third.spec).logs[2].query, "new");
        // A list with a connection of its own may change its query even
        // when the model has none; saved data has no query.
        let mut own = fc.clone();
        own.driver.clear();
        own.spec = json!({"logs": [
            {"name": "a", "who": "id", "when": "day", "query": "SELECT a"},
            {"name": "b", "who": "id", "when": "day", "query": "SELECT b", "from": {"connection_id": "c"}},
            {"name": "c", "who": "id", "when": "day", "from": {"dataset_id": "d"}},
        ]});
        assert!(with_query(&own, "log", 0, "new").is_none());
        let b = with_query(&own, "log", 1, "new").unwrap();
        assert_eq!(Spec::of(&b.spec).logs[1].query, "new");
        assert_eq!(Spec::of(&b.spec).logs[1].from.connection_id, "c");
        assert!(with_query(&own, "log", 2, "new").is_none());
        for (table, log) in [
            ("log", 1),
            ("log", 3),
            ("log", -1),
            ("details", 0),
            ("orders", 0),
        ] {
            assert!(next(table, log).is_none(), "{table} {log}");
        }
    }
}
