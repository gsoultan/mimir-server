// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Where datasets' rows come from: trying a query (`TestQuery`), the
//! database tables models were taught from (`ListModelData`, Go's
//! modeldata.go), and the queries of the history or order forecast a
//! dataset was made from (Go's `historyOfDataset` and `madeFromQueries`).

use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::Duration;

use kakarot::{Code, Ctx, Error, Result};
use mimir_api::mimir::v1 as pb;
use mimir_store as tables;
use serde_json::Value;
use stormbreaker::driver::postgres::AsyncPgDb;
use stormbreaker::prelude::*;

use super::service::{caller, Datasets};
use super::store::Use;
use crate::accounts::service::timestamp;
use crate::auth::{self, internal, Principal};
use crate::connections::fetch::{self, Most};
use crate::connections::{conns, own};
use crate::text::go_quote;

/// Go's `training.MaxRows`: the most rows a dataset holds.
pub const MAX_ROWS: usize = 1_000_000;

/// Go's `dbsource.Timeout`: how long a query to learn from may take.
pub(super) const QUERY_TIMEOUT: Duration = Duration::from_secs(5 * 60);

/// How many rows trying a query shows.
const SHOWN: usize = 5;

fn invalid(msg: impl Into<String>) -> Error {
    Error::new(Code::INVALID, msg)
}

fn db_err(what: &'static str) -> impl Fn(stormbreaker::Error) -> Error {
    move |e| internal(what, e)
}

/// One record of a history: Go's `history.Log`, the part read here.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct HistoryLog {
    pub name: String,
    pub who: String,
    pub also: Vec<String>,
    pub when: String,
    pub query: String,
}

/// What a history's spec says about where its tables come from: its logs,
/// and the query of its details when it has some (Go's `specOf`, the
/// part read here).
#[derive(Debug, Default, PartialEq)]
pub struct HistorySpec {
    pub logs: Vec<HistoryLog>,
    pub details: Option<String>,
}

fn json_str(v: &Value, k: &str) -> String {
    v.get(k).and_then(Value::as_str).unwrap_or("").to_owned()
}

/// Go's `specOf`: a forecast's spec as JSON reads, its logs and details.
pub fn spec_of(spec: &Value) -> HistorySpec {
    let mut out = HistorySpec::default();
    if let Some(logs) = spec.get("logs").and_then(Value::as_array) {
        for l in logs {
            out.logs.push(HistoryLog {
                name: json_str(l, "name"),
                who: json_str(l, "who"),
                also: l
                    .get("also")
                    .and_then(Value::as_array)
                    .map(|a| {
                        a.iter()
                            .map(|x| x.as_str().unwrap_or("").to_owned())
                            .collect()
                    })
                    .unwrap_or_default(),
                when: json_str(l, "when"),
                query: json_str(l, "query"),
            });
        }
    }
    if let Some(d) = spec.get("details").filter(|d| d.is_object()) {
        out.details = Some(json_str(d, "query"));
    }
    out
}

/// Go's `VisitForecast.FromHistory`: a spec longer than `{}`.
pub fn from_history(spec: &Value) -> bool {
    serde_json::to_string(spec)
        .map(|s| s.len() > 2)
        .unwrap_or(false)
}

/// Go's `sourceQueries`: the database queries a forecast reads, as it
/// reads them now; none when it reads uploaded files.
fn source_queries(res: &mut pb::GetDatasetResponse, p: &Principal, fc: &tables::VisitForecast) {
    // A history's lists may run their queries on connections of their own,
    // when the model has none.
    if fc.team_id.as_deref() != Some(p.team()) || fc.driver.is_empty() && !from_history(&fc.spec) {
        return;
    }
    let mut add = |what: &str, name: String, q: &str| {
        let q = q.trim();
        if !q.is_empty() {
            res.made_from_queries.push(pb::SourceQuery {
                what: what.to_owned(),
                name,
                query: q.to_owned(),
            });
        }
    };
    if from_history(&fc.spec) {
        let spec = spec_of(&fc.spec);
        for l in &spec.logs {
            add("history", l.name.replace('_', " "), &l.query);
        }
        if let Some(q) = &spec.details {
            add("details", String::new(), q);
        }
    } else {
        add("orders", String::new(), &fc.orders_query);
        add("visits", String::new(), &fc.visits_query);
        add("promos", String::new(), &fc.promos_query);
        add("days_off", String::new(), &fc.days_off_query);
    }
    if !res.made_from_queries.is_empty() {
        res.made_from_driver = fc.driver.clone();
    }
}

async fn forecast(db: &AsyncPgDb, id: &str) -> Result<Option<tables::VisitForecast>> {
    tables::VisitForecast::query()
        .filter(tables::VisitForecast::ID.eq(id.to_owned()))
        .first_async(db)
        .await
        .map_err(db_err("get visit forecast"))
}

/// Go's `historyOfDataset`: the model from a history whose examples d
/// holds, and the queries it reads them with.
pub async fn history_of_dataset(
    db: &AsyncPgDb,
    p: &Principal,
    res: &mut pb::GetDatasetResponse,
    d: &tables::Dataset,
) -> Result<()> {
    let Some(fc) = forecast(db, &d.forecast_id).await? else {
        return Ok(());
    };
    if fc.team_id.as_deref() != Some(p.team()) {
        return Ok(());
    }
    let id = if fc.chance_model_id.is_empty() {
        &fc.amount_model_id
    } else {
        &fc.chance_model_id
    };
    if !id.is_empty() {
        let m = tables::MlModel::query()
            .filter(tables::MlModel::ID.eq(id.clone()))
            .first_async(db)
            .await
            .map_err(db_err("get model"))?;
        if let Some(m) = m {
            res.history_model_id = m.id;
            res.history_model_name = m.name;
        }
    }
    source_queries(res, p, &fc);
    Ok(())
}

/// Go's `madeFromQueries`: the queries of the order forecast that saved
/// the dataset, if it reads any.
pub async fn made_from_queries(
    db: &AsyncPgDb,
    p: &Principal,
    res: &mut pb::GetDatasetResponse,
    uses: &[Use],
) -> Result<()> {
    let Some(u) = uses.iter().find(|u| u.kind == "visit_forecast") else {
        return Ok(());
    };
    if let Some(fc) = forecast(db, &u.id).await? {
        source_queries(res, p, &fc);
    }
    Ok(())
}

impl Datasets {
    /// Go's `useConnection`: the driver and DSN of the saved connection a
    /// request names, or the connection as the request gives it, and the
    /// saved one's id.
    pub(crate) async fn use_connection(
        &self,
        p: &Principal,
        conn: Option<&pb::Connection>,
    ) -> Result<(pb::Connection, String)> {
        let given = conn.cloned().unwrap_or_default();
        if given.connection_id.is_empty() {
            return Ok((given, String::new()));
        }
        let db = self.db().await?;
        let c = self.conns.owned(&db, p, &given.connection_id).await?;
        if !conns::is_database(&c.kind) && c.kind != "webapi" {
            return Err(invalid(format!(
                "{} is storage. Pick a database or a web API.",
                go_quote(&c.name)
            )));
        }
        let (driver, dsn) = conns::source(&c.kind, &c.settings, &c.secret);
        Ok((
            pb::Connection {
                driver,
                dsn,
                connection_id: c.id.clone(),
            },
            c.id,
        ))
    }

    /// Go's `fetchUpTo`: a query's rows as CSV, up to `most` of them, never
    /// from the server's own database or files.
    pub(crate) async fn fetch_csv(
        &self,
        conn: &pb::Connection,
        query: &str,
        most: Most,
    ) -> Result<Vec<u8>> {
        let dsn = conn.dsn.trim();
        self.conns.check_source(&conn.driver, dsn)?;
        fetch::as_csv(self.db.url(), &conn.driver, dsn, query, most)
            .await
            .map_err(|why| invalid(why.to_string()))
    }

    /// Go's `TestQuery`: a query's columns, how many rows it gives and
    /// the first five.
    pub(super) async fn test_query(
        &self,
        ctx: Ctx,
        req: pb::TestQueryRequest,
    ) -> Result<pb::TestQueryResponse> {
        let p = caller(&ctx)?;
        let (conn, _) = self.use_connection(p, req.connection.as_ref()).await?;
        let (driver, dsn) = (&conn.driver, conn.dsn.trim());
        self.conns.check_source(driver, dsn)?;
        let ours = self.db.url().and_then(own::OwnDatabase::new);
        let query = req.query.trim();
        let got = fetch::count(driver, dsn, ours.as_ref(), query, SHOWN, 2, QUERY_TIMEOUT)
            .await
            .map_err(|e| invalid(e.of_query()))?;
        let row = |values| pb::Row { values };
        Ok(pb::TestQueryResponse {
            columns: got.columns,
            rows: i64::try_from(got.rows).unwrap_or(i64::MAX),
            sample: got.first.into_iter().map(row).collect(),
        })
    }

    /// Go's `ListModelData`: the database tables the caller's models were
    /// taught from, newest first and once per query, on saved
    /// connections only. People who can't query a database get none.
    pub(super) async fn list_model_data(
        &self,
        ctx: Ctx,
        _req: pb::ListModelDataRequest,
    ) -> Result<pb::ListModelDataResponse> {
        let p = caller(&ctx)?;
        let mut res = pb::ListModelDataResponse::default();
        if !p.can(auth::DATABASE_QUERY) {
            return Ok(res);
        }
        let team = Some(p.team().to_owned());
        let db = self.db().await?;
        // Only what is needed of each: people open this page often, and a
        // dataset's sample and a run's report are large.
        type M = tables::MlModel;
        let models = M::query()
            .filter(M::TEAM_ID.eq(team.clone()))
            .order_by(M::CREATE_TIME.desc())
            .order_by(M::ID.desc())
            .limit(1000)
            .project_async(&db, (M::ID, M::NAME, M::JOB_ID, M::CREATE_TIME))
            .await
            .map_err(db_err("list models"))?;
        let secrets = self
            .secrets
            .as_ref()
            .ok_or_else(|| internal("connection secret", "no secret key"))?;
        let saved: HashMap<String, crate::connections::store::Connection> =
            crate::connections::store::list(&db, secrets, p.team())
                .await?
                .into_iter()
                .filter(|c| conns::is_database(&c.kind))
                .map(|c| (c.id.clone(), c))
                .collect();
        if saved.is_empty() {
            return Ok(res);
        }
        type J = tables::TrainingJob;
        let dataset_of: HashMap<String, String> = J::query()
            .filter(J::TEAM_ID.eq(team.clone()))
            .filter(J::STUDY_OF.eq(String::new()))
            .order_by(J::CREATE_TIME.desc())
            .order_by(J::ID.desc())
            .limit(1000)
            .project_async(&db, (J::ID, J::DATASET_ID))
            .await
            .map_err(db_err("list jobs"))?
            .into_iter()
            .collect();
        // The tables read from a saved connection, with what they were read by.
        type D = tables::Dataset;
        let datasets: HashMap<String, pb::ModelData> = D::query()
            .filter(D::TEAM_ID.eq(team.clone()))
            .filter(D::KIND.eq(super::archs::TABLE))
            .filter(D::CONNECTION_ID.ne(String::new()))
            .filter(D::SOURCE_QUERY.ne(String::new()))
            .order_by(D::CREATE_TIME.desc())
            .order_by(D::ID.desc())
            .limit(1000)
            .project_async(&db, (D::ID, D::CONNECTION_ID, D::SOURCE_QUERY, D::TARGET))
            .await
            .map_err(db_err("list datasets"))?
            .into_iter()
            .map(|(id, connection_id, query, answer)| {
                let read = pb::ModelData {
                    connection_id,
                    query,
                    answer,
                    ..pb::ModelData::default()
                };
                (id, read)
            })
            .collect();
        type F = tables::VisitForecast;
        let kept = (
            F::CHANCE_MODEL_ID,
            F::AMOUNT_MODEL_ID,
            F::DRIVER,
            F::CONNECTION_ID,
            F::SPEC,
            F::ORDERS_QUERY,
        );
        let fcs = F::query()
            .filter(F::TEAM_ID.eq(team))
            .order_by(F::CREATE_TIME.desc())
            .order_by(F::ID.desc())
            .limit(1000)
            .project_async(&db, kept)
            .await
            .map_err(db_err("list visit forecasts"))?;
        // A model a forecast or a history teaches reads the forecast's
        // raw records, not the examples made from them.
        let mut forecast_of: HashMap<String, Rc<Records>> = HashMap::new();
        for (chance, amount, driver, connection_id, spec, orders_query) in fcs {
            let records = Rc::new(Records {
                driver,
                connection_id,
                spec,
                orders_query,
            });
            for id in [chance, amount] {
                if !id.is_empty() {
                    forecast_of.insert(id, records.clone());
                }
            }
        }
        let mut seen = HashSet::new();
        for (id, name, job, made) in models {
            if !p.access.allows(&id) {
                continue;
            }
            let d = match forecast_of.get(&id) {
                Some(records) => forecast_data(records),
                None => dataset_of
                    .get(&job)
                    .and_then(|id| datasets.get(id))
                    .cloned(),
            };
            let Some(mut d) = d else {
                continue;
            };
            let Some(c) = saved.get(&d.connection_id) else {
                continue;
            };
            if d.query.trim().is_empty() {
                continue;
            }
            if !seen.insert(format!("{}\0{}", d.connection_id, d.query.trim())) {
                continue;
            }
            d.model_id = id;
            d.model_name = name;
            d.connection_name = c.name.clone();
            d.connection_kind = c.kind.clone();
            d.create_time = Some(timestamp(made));
            res.data.push(d);
        }
        Ok(res)
    }
}

/// Where the records of a forecast or a history came from.
struct Records {
    driver: String,
    connection_id: String,
    spec: Value,
    orders_query: String,
}

/// Go's `forecastData`: where a forecast's or a history's main records
/// came from, when they weren't uploaded.
fn forecast_data(fc: &Records) -> Option<pb::ModelData> {
    if fc.driver.is_empty() || fc.connection_id.is_empty() {
        return None;
    }
    if from_history(&fc.spec) {
        let spec = spec_of(&fc.spec);
        let l = spec.logs.into_iter().next()?;
        return Some(pb::ModelData {
            connection_id: fc.connection_id.clone(),
            query: l.query,
            who: l.who,
            also: l.also,
            when: l.when,
            ..pb::ModelData::default()
        });
    }
    Some(pb::ModelData {
        connection_id: fc.connection_id.clone(),
        query: fc.orders_query.clone(),
        ..pb::ModelData::default()
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reads_a_history_spec() {
        let s = json!({"logs":[{"name":"store_visits","who":"c","also":["p"],"when":"at","query":" q1 "},
            {"name":"x","who":"c","when":"t"}],"details":{"query":"d"},"question":{}});
        let spec = spec_of(&s);
        assert_eq!(spec.logs.len(), 2);
        assert_eq!(spec.logs[0].also, vec!["p"]);
        assert_eq!(spec.logs[0].query, " q1 ");
        assert_eq!(spec.details.as_deref(), Some("d"));
        assert!(from_history(&s));
        assert!(!from_history(&json!({})));
        assert_eq!(spec_of(&json!({})), HistorySpec::default());
    }
}
