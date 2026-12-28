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
use crate::connections::{conns, fetch, own, source};
use crate::front::pass_to_go;
use crate::text::go_quote;

/// Go's `training.MaxRows`: the most rows a dataset holds.
pub const MAX_ROWS: usize = 1_000_000;

/// Go's `dbsource.Timeout`: how long a query to learn from may take.
const QUERY_TIMEOUT: Duration = Duration::from_secs(5 * 60);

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
    if fc.team_id.as_deref() != Some(p.team()) || fc.driver.is_empty() {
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
    pub(super) async fn use_connection(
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

    /// Go's `fetchUpTo`: a query read for a dataset, up to `limit` rows,
    /// never from the server's own database or files. PostgreSQL and
    /// MySQL are read here; the rest by the Go server.
    pub(super) async fn fetch(
        &self,
        ctx: &Ctx,
        conn: &pb::Connection,
        query: &str,
        limit: usize,
    ) -> Result<fetch::Fetched> {
        let dsn = conn.dsn.trim();
        self.conns.check_source(&conn.driver, dsn)?;
        if conn.driver != "postgres" && conn.driver != "mysql" {
            return Err(pass_to_go(
                ctx,
                "Reading this kind of database isn't served here yet.",
            ));
        }
        let ours = self.db.url().and_then(own::OwnDatabase::new);
        match fetch::run(
            &conn.driver,
            dsn,
            ours.as_ref(),
            query,
            limit,
            2,
            QUERY_TIMEOUT,
        )
        .await
        {
            Ok(r) => Ok(r),
            Err(source::Failure::Bad(msg)) => Err(invalid(msg)),
            Err(source::Failure::TimedOut) => Err(invalid("context deadline exceeded")),
            Err(source::Failure::NotHere(why)) => Err(pass_to_go(
                ctx,
                &format!("Reading this database isn't served here yet ({why})."),
            )),
        }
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
        let r = self.fetch(&ctx, &conn, req.query.trim(), MAX_ROWS).await?;
        Ok(pb::TestQueryResponse {
            columns: r.columns,
            rows: i64::try_from(r.rows.len()).unwrap_or(i64::MAX),
            sample: r
                .rows
                .into_iter()
                .take(5)
                .map(|values| pb::Row { values })
                .collect(),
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
        let models = tables::MlModel::query()
            .filter(tables::MlModel::TEAM_ID.eq(team.clone()))
            .order_by(tables::MlModel::CREATE_TIME.desc())
            .order_by(tables::MlModel::ID.desc())
            .limit(1000)
            .all_async(&db)
            .await
            .map_err(db_err("list models"))?;
        let secrets = self.secrets.as_ref().ok_or_else(|| {
            internal(
                "connection secret",
                "no secret key: start the Go server once to make it",
            )
        })?;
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
        let jobs = tables::TrainingJob::query()
            .filter(tables::TrainingJob::TEAM_ID.eq(team.clone()))
            .filter(tables::TrainingJob::STUDY_OF.eq(String::new()))
            .order_by(tables::TrainingJob::CREATE_TIME.desc())
            .order_by(tables::TrainingJob::ID.desc())
            .limit(1000)
            .all_async(&db)
            .await
            .map_err(db_err("list jobs"))?;
        let dataset_of: HashMap<String, String> =
            jobs.into_iter().map(|j| (j.id, j.dataset_id)).collect();
        let datasets: HashMap<String, tables::Dataset> = super::store::list(&db, p.team())
            .await?
            .into_iter()
            .map(|d| (d.id.clone(), d))
            .collect();
        let fcs = tables::VisitForecast::query()
            .filter(tables::VisitForecast::TEAM_ID.eq(team))
            .order_by(tables::VisitForecast::CREATE_TIME.desc())
            .order_by(tables::VisitForecast::ID.desc())
            .limit(1000)
            .all_async(&db)
            .await
            .map_err(db_err("list visit forecasts"))?;
        // A model a forecast or a history teaches reads the forecast's
        // raw records, not the examples made from them.
        let mut forecast_of: HashMap<String, &tables::VisitForecast> = HashMap::new();
        for fc in &fcs {
            for id in [&fc.chance_model_id, &fc.amount_model_id] {
                if !id.is_empty() {
                    forecast_of.insert(id.clone(), fc);
                }
            }
        }
        let mut seen = HashSet::new();
        for m in &models {
            if !p.access.allows(&m.id) {
                continue;
            }
            let d = if let Some(fc) = forecast_of.get(&m.id) {
                forecast_data(fc)
            } else if m.job_id.is_empty() {
                None
            } else {
                dataset_of
                    .get(&m.job_id)
                    .and_then(|id| datasets.get(id))
                    .and_then(dataset_data)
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
            d.model_id = m.id.clone();
            d.model_name = m.name.clone();
            d.connection_name = c.name.clone();
            d.connection_kind = c.kind.clone();
            d.create_time = Some(timestamp(m.create_time));
            res.data.push(d);
        }
        Ok(res)
    }
}

/// Go's `datasetData`: where a table dataset's rows came from, when they
/// were read from a saved database connection.
fn dataset_data(d: &tables::Dataset) -> Option<pb::ModelData> {
    if d.kind != super::archs::TABLE || d.connection_id.is_empty() || d.source_query.is_empty() {
        return None;
    }
    Some(pb::ModelData {
        connection_id: d.connection_id.clone(),
        query: d.source_query.clone(),
        answer: d.target.clone(),
        ..pb::ModelData::default()
    })
}

/// Go's `forecastData`: where a forecast's or a history's main records
/// came from, when they weren't uploaded.
fn forecast_data(fc: &tables::VisitForecast) -> Option<pb::ModelData> {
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
