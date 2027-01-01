// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! SolutionService's reading, deleting, looking up and pinning. Checking, trying, making, changing, running, cancelling and answering are in [`super::calls`] and [`super::making`].

use std::rc::Rc;
use std::sync::Arc;

use kakarot::grpcx::{self, Named};
use kakarot::{Code, Ctx, Error, Result};
use mimir_api::mimir::v1 as pb;
use mimir_store as tables;
use serde_json::Value;
use stormbreaker::driver::postgres::AsyncPgDb;
use stormbreaker::prelude::*;

use super::heads;
use super::lookup;
use super::names::Names;
use super::sources::Origin;
use super::steps;
use super::store::{self, Deleted, Pin, Pinned, Solution};
use crate::accounts::service::{timestamp, valid_id, Recorder};
use crate::asking::Shelf;
use crate::auth::{self, internal, Guard, Principal};
use crate::datasets::service::Datasets;
use crate::db::Database;
use crate::scorings::files::{self, Opts};
use crate::scorings::models::{self, caller, endpoint, invalid, job_status};
use crate::secret::SecretBox;
use crate::visits::asking::Histories;
use crate::visits::service::Visits;

kakarot::grpc_service!(pub SolutionService = "mimir.v1.SolutionService");

/// How many result rows GetSolution gives.
const SAMPLE: usize = 100;

const MAX_LOOKUP_KEYS: usize = 1000;

/// What the solution calls read from.
#[derive(Clone)]
pub struct Solutions {
    pub(super) db: Database,
    pub(crate) secrets: Option<SecretBox>,
    /// The data folder: solutions/ is in it.
    pub(crate) data: String,
    pub(super) record: Recorder,
    /// The models its questions ask.
    pub(super) shelf: Shelf,
    /// The models from a history its questions ask, made ready.
    pub(super) histories: Arc<Histories>,
}

pub(super) fn no_solution() -> Error {
    Error::new(Code::NOT_FOUND, "No such solution.")
}

pub(crate) fn no_run() -> Error {
    Error::new(Code::NOT_FOUND, "No such run.")
}

fn no_forecast() -> Error {
    Error::new(Code::NOT_FOUND, "That visit forecast doesn't exist.")
}

fn no_plan() -> Error {
    Error::new(Code::NOT_FOUND, "No such visit plan.")
}

fn no_collection() -> Error {
    Error::new(Code::NOT_FOUND, "No such collection.")
}

/// Go's pin kinds.
const PIN_OWN: &str = "own";
const PIN_FORECAST: &str = "forecast";
const PIN_VISITS: &str = "visits";
const PIN_DOCUMENTS: &str = "documents";
const PIN_ASK: &str = "ask";

fn valid_pin_kind(k: &str) -> bool {
    matches!(
        k,
        PIN_OWN | PIN_FORECAST | PIN_VISITS | PIN_DOCUMENTS | PIN_ASK
    )
}

fn team_of(t: &Option<String>) -> &str {
    t.as_deref().unwrap_or("")
}

impl Solutions {
    pub fn new(
        db: Database,
        secrets: Option<SecretBox>,
        data: String,
        record: Recorder,
        shelf: Shelf,
        histories: Arc<Histories>,
    ) -> Solutions {
        Solutions {
            db,
            secrets,
            data,
            record,
            shelf,
            histories,
        }
    }

    /// The datasets and connections it reads rows from.
    pub(super) fn sets(&self) -> Datasets {
        Datasets::new(
            self.db.clone(),
            self.secrets.clone(),
            self.data.clone(),
            self.record.clone(),
        )
    }

    /// The forecasts its questions ask.
    pub(super) fn visits(&self) -> Visits {
        Visits::new(
            self.db.clone(),
            self.secrets.clone(),
            self.data.clone(),
            self.record.clone(),
        )
    }

    pub(crate) async fn db(&self) -> Result<AsyncPgDb> {
        self.db.get().await.map_err(|e| internal("database", e))
    }

    /// The service, behind `guard`.
    pub fn service(&self, guard: &Guard) -> grpcx::Service<SolutionService> {
        let s = Rc::new(self.clone());
        let svc = grpcx::Service::<SolutionService>::new(&[]);
        svc.intercept(guard.interceptor());
        svc.unary("ListSolutions", endpoint(&s, Solutions::list));
        svc.unary("GetSolution", endpoint(&s, Solutions::get));
        svc.unary("CheckSolution", endpoint(&s, Solutions::check));
        svc.unary("ListSolutionRuns", endpoint(&s, Solutions::runs));
        svc.unary("GetSolutionRun", endpoint(&s, Solutions::get_run));
        svc.unary("LookupSolution", endpoint(&s, Solutions::lookup));
        svc.unary("DeleteSolution", endpoint(&s, Solutions::delete));
        svc.unary("ListSolutionPins", endpoint(&s, Solutions::list_pins));
        svc.unary("PinSolution", endpoint(&s, Solutions::pin));
        svc.unary("UnpinSolution", endpoint(&s, Solutions::unpin));
        svc
    }

    /// A solution for a reply, with its newest run and its newest result
    /// when they are known.
    pub(super) async fn reply(
        &self,
        db: &AsyncPgDb,
        sol: &Solution,
        latest: Option<&tables::SolutionRun>,
        result: Option<&tables::SolutionRun>,
    ) -> pb::Solution {
        let names = Names::of(db, self.secrets.as_ref(), [sol]).await;
        self.proto(&names, sol, latest, result, true).await
    }

    /// Sets where `row`'s rows are read from, the connection's secret sealed
    /// for it.
    pub(super) fn read_from(&self, row: &mut tables::Solution, from: Origin) -> Result<()> {
        (row.dataset_id, row.connection_id) = (String::new(), String::new());
        (row.driver, row.dsn, row.source_query) = (String::new(), String::new(), String::new());
        match from {
            Origin::Dataset(d) => row.dataset_id = d.id,
            Origin::Query {
                conn,
                connection_id,
                query,
            } => {
                let broken = |e: String| internal("seal solution dsn", e);
                let secrets = self.secrets.as_ref();
                let secrets = secrets.ok_or_else(|| broken("no secret key".into()))?;
                row.dsn = secrets
                    .seal(conn.dsn.trim(), &store::sealed_for(&row.id))
                    .map_err(|e| broken(e.to_string()))?;
                row.driver = conn.driver;
                row.connection_id = connection_id;
                row.source_query = query;
            }
            Origin::Upload | Origin::Kept => {}
        }
        Ok(())
    }

    /// A row with its connection's secret opened.
    pub(super) fn opened(&self, row: tables::Solution) -> Result<Solution> {
        store::of(self.secrets.as_ref(), row)
    }

    /// One the caller's team owns; others read as missing.
    pub(crate) async fn owned(&self, db: &AsyncPgDb, p: &Principal, id: &str) -> Result<Solution> {
        if !valid_id(id) {
            return Err(no_solution());
        }
        match store::get(db, self.secrets.as_ref(), id).await? {
            Some(sol) if sol.team() == p.team() => Ok(sol),
            _ => Err(no_solution()),
        }
    }

    async fn list(
        &self,
        ctx: Ctx,
        _req: pb::ListSolutionsRequest,
    ) -> Result<pb::ListSolutionsResponse> {
        let p = caller(&ctx)?;
        let db = self.db().await?;
        let sols = store::list(&db, self.secrets.as_ref(), p.team()).await?;
        let ids: Vec<String> = sols.iter().map(|s| s.row.id.clone()).collect();
        let latest = store::latest_runs(&db, &ids).await?;
        let names = Names::of(&db, self.secrets.as_ref(), &sols).await;
        let mut res = pb::ListSolutionsResponse::default();
        for sol in &sols {
            let latest = latest.get(&sol.row.id);
            // This is asked every few seconds while a run goes on, so no list
            // is read for it.
            let sol = self.proto(&names, sol, latest, None, false).await;
            res.solutions.push(sol);
        }
        Ok(res)
    }

    /// Go's `GetSolution`, with the first rows of its newest result.
    async fn get(&self, ctx: Ctx, req: pb::GetSolutionRequest) -> Result<pb::GetSolutionResponse> {
        let p = caller(&ctx)?;
        let db = self.db().await?;
        let sol = self.owned(&db, p, &req.id).await?;
        // The newest run before the newest result.
        let latest = store::latest_run(&db, &sol.row.id).await?;
        let result = store::latest_result(&db, &sol.row.id).await?;
        let sol = self.reply(&db, &sol, latest.as_ref(), result.as_ref());
        let mut res = pb::GetSolutionResponse {
            solution: Some(sol.await),
            ..pb::GetSolutionResponse::default()
        };
        if let Some(r) = &result {
            let o = Opts {
                lazy: true,
                skip_broken: true,
            };
            let path = store::result_path(&self.data, r);
            let head = crate::files::aside(move || files::head(&path, SAMPLE, o));
            if let Some((_, rows)) = head.await {
                res.sample = rows.into_iter().map(|values| pb::Row { values }).collect();
            }
        }
        Ok(res)
    }

    async fn runs(
        &self,
        ctx: Ctx,
        req: pb::ListSolutionRunsRequest,
    ) -> Result<pb::ListSolutionRunsResponse> {
        let p = caller(&ctx)?;
        let db = self.db().await?;
        let sol = self.owned(&db, p, &req.id).await?;
        let runs = store::runs(&db, &sol.row.id).await?;
        Ok(pb::ListSolutionRunsResponse {
            runs: runs.iter().map(run_proto).collect(),
        })
    }

    /// A run of a solution the caller's team owns.
    async fn get_run(
        &self,
        ctx: Ctx,
        req: pb::GetSolutionRunRequest,
    ) -> Result<pb::GetSolutionRunResponse> {
        let p = caller(&ctx)?;
        let db = self.db().await?;
        let (_, run) = self.owned_run(&db, p, &req.id).await?;
        Ok(pb::GetSolutionRunResponse {
            run: Some(run_proto(&run)),
        })
    }

    /// A run and its solution, when the caller's team owns it.
    pub(crate) async fn owned_run(
        &self,
        db: &AsyncPgDb,
        p: &Principal,
        id: &str,
    ) -> Result<(Solution, tables::SolutionRun)> {
        if !valid_id(id) {
            return Err(no_run());
        }
        let Some(run) = store::run(db, id).await? else {
            return Err(no_run());
        };
        let sol =
            self.owned(db, p, &run.solution_id)
                .await
                .map_err(|e| match e.is(Code::NOT_FOUND) {
                    true => no_run(),
                    false => e,
                })?;
        Ok((sol, run))
    }

    async fn delete(
        &self,
        ctx: Ctx,
        req: pb::DeleteSolutionRequest,
    ) -> Result<pb::DeleteSolutionResponse> {
        let p = caller(&ctx)?;
        let db = self.db().await?;
        let sol = self.owned(&db, p, &req.id).await?;
        match store::delete(&db, &self.data, &sol.row.id).await? {
            Deleted::Running => {
                return Err(Error::new(
                    auth::failed_precondition(),
                    "It's running. Stop it first.",
                ))
            }
            Deleted::Missing => return Err(no_solution()),
            Deleted::Done => {}
        }
        self.record
            .audit(p, "solution.deleted", &sol.row.name, "")
            .await;
        Ok(pb::DeleteSolutionResponse::default())
    }

    /// Rows of the newest result by id.
    async fn lookup(
        &self,
        ctx: Ctx,
        req: pb::LookupSolutionRequest,
    ) -> Result<pb::LookupSolutionResponse> {
        let p = caller(&ctx)?;
        let db = self.db().await?;
        let sol = self.owned(&db, p, &req.id).await?;
        self.lookup_keys(&db, &sol, req.keys)
            .await
            .map(|(_, res)| res)
    }

    /// `keys` in the solution's newest result, and the run it is of.
    pub(crate) async fn lookup_keys(
        &self,
        db: &AsyncPgDb,
        sol: &Solution,
        keys: Vec<String>,
    ) -> Result<(tables::SolutionRun, pb::LookupSolutionResponse)> {
        if keys.is_empty() {
            return Err(invalid("Give at least one id."));
        }
        if keys.len() > MAX_LOOKUP_KEYS {
            return Err(invalid(format!(
                "Look up to {MAX_LOOKUP_KEYS} ids at once."
            )));
        }
        let Some(run) = store::latest_result(db, &sol.row.id).await? else {
            return Err(Error::new(
                auth::failed_precondition(),
                "This solution has no results yet.",
            ));
        };
        let picked = steps::s(&sol.steps()["result"], "key");
        let res = lookup::find(&self.data, &run, &picked, &keys).await;
        Ok((run, res.map_err(lookup_failed)?))
    }

    async fn list_pins(
        &self,
        ctx: Ctx,
        _req: pb::ListSolutionPinsRequest,
    ) -> Result<pb::ListSolutionPinsResponse> {
        let p = caller(&ctx)?;
        let db = self.db().await?;
        let pins = store::pins(&db, &p.user.id).await?;
        let (live, _) = self.live(&db, p, pins).await;
        Ok(pb::ListSolutionPinsResponse {
            pins: pins_proto(&live),
        })
    }

    /// Pins gone since are dropped first.
    async fn pin(&self, ctx: Ctx, req: pb::PinSolutionRequest) -> Result<pb::PinSolutionResponse> {
        let p = caller(&ctx)?;
        let Some(want) = req.pin.filter(|w| valid_pin_kind(&w.kind)) else {
            return Err(invalid("Say which solution to pin: one you built, an order forecast, a visit plan, a document collection or Ask your data."));
        };
        let db = self.db().await?;
        let mut pin = Pin {
            kind: want.kind,
            r#ref: want.r#ref,
        };
        if pin.kind == PIN_ASK {
            pin.r#ref.clear();
        }
        self.target(&db, p, &pin).await?;
        let pins = store::pins(&db, &p.user.id).await?;
        let (_, gone) = self.live(&db, p, pins).await;
        let pins = match store::pin(&db, &p.user.id, &pin, &gone).await? {
            Pinned::Pins(pins) => pins,
            Pinned::TooMany => {
                return Err(Error::new(
                    auth::failed_precondition(),
                    format!(
                        "You can pin up to {} solutions. Unpin one first.",
                        store::MAX_PINS
                    ),
                ))
            }
        };
        let (live, _) = self.live(&db, p, pins).await;
        Ok(pb::PinSolutionResponse {
            pins: pins_proto(&live),
        })
    }

    async fn unpin(
        &self,
        ctx: Ctx,
        req: pb::UnpinSolutionRequest,
    ) -> Result<pb::UnpinSolutionResponse> {
        let p = caller(&ctx)?;
        let Some(want) = req.pin.filter(|w| valid_pin_kind(&w.kind)) else {
            return Err(invalid("Say which solution to unpin."));
        };
        let db = self.db().await?;
        let pin = Pin {
            kind: want.kind,
            r#ref: want.r#ref,
        };
        let pins = store::unpin(&db, &p.user.id, &pin).await?;
        let (live, _) = self.live(&db, p, pins).await;
        Ok(pb::UnpinSolutionResponse {
            pins: pins_proto(&live),
        })
    }

    /// Go's `pinOf` and `livePins` check: what a pin points at, read as
    /// the caller may read it.
    async fn target(&self, db: &AsyncPgDb, p: &Principal, pin: &Pin) -> Result<()> {
        match pin.kind.as_str() {
            PIN_OWN => self.owned(db, p, &pin.r#ref).await.map(|_| ()),
            PIN_FORECAST => self.forecast(db, p, &pin.r#ref).await,
            PIN_VISITS => self.plan(db, p, &pin.r#ref).await,
            PIN_DOCUMENTS => collection(db, p, &pin.r#ref).await,
            _ => Ok(()),
        }
    }

    /// Pins whose solution is gone, and the rest. A pin that can't be checked
    /// for another reason stays.
    async fn live(&self, db: &AsyncPgDb, p: &Principal, pins: Vec<Pin>) -> (Vec<Pin>, Vec<Pin>) {
        let (mut live, mut gone) = (Vec::new(), Vec::new());
        for pin in pins {
            match self.target(db, p, &pin).await {
                Err(e) if e.is(Code::NOT_FOUND) => gone.push(pin),
                _ => live.push(pin),
            }
        }
        (live, gone)
    }

    async fn forecast(&self, db: &AsyncPgDb, p: &Principal, id: &str) -> Result<()> {
        if !valid_id(id) {
            return Err(no_forecast());
        }
        let Some(fc) = tables::VisitForecast::query()
            .filter(tables::VisitForecast::ID.eq(id.to_owned()))
            .first_async(db)
            .await
            .map_err(|e| internal("get visit forecast", e))?
        else {
            return Err(no_forecast());
        };
        store::open(
            self.secrets.as_ref(),
            &fc.dsn,
            &format!("visit_forecasts.dsn:{}", fc.id),
        )?;
        if team_of(&fc.team_id) != p.team() {
            return Err(no_forecast());
        }
        Ok(())
    }

    /// Also hidden when its model is one the caller can't reach, though not
    /// when the model is gone.
    async fn plan(&self, db: &AsyncPgDb, p: &Principal, id: &str) -> Result<()> {
        if !valid_id(id) {
            return Err(no_plan());
        }
        let Some(plan) = tables::VisitPlan::query()
            .filter(tables::VisitPlan::ID.eq(id.to_owned()))
            .first_async(db)
            .await
            .map_err(|e| internal("get visit plan", e))?
        else {
            return Err(no_plan());
        };
        store::open(
            self.secrets.as_ref(),
            &plan.dsn,
            &format!("visit_plans.dsn:{}", plan.id),
        )?;
        if team_of(&plan.team_id) != p.team() {
            return Err(no_plan());
        }
        if !plan.model_id.is_empty() {
            if let Err(e) = models::owned(db, p, &plan.model_id).await {
                if e.is(Code::NOT_FOUND)
                    && !matches!(models::get(db, &plan.model_id).await, Ok(None))
                {
                    return Err(no_plan());
                }
            }
        }
        Ok(())
    }

    /// A solution with its newest run and result, where its rows and lists
    /// come from in words, and what answers each question by name. The rows of
    /// its long lists are only counted to be told when `count` says so.
    async fn proto(
        &self,
        names: &Names,
        sol: &Solution,
        latest: Option<&tables::SolutionRun>,
        result: Option<&tables::SolutionRun>,
        count: bool,
    ) -> pb::Solution {
        let r = &sol.row;
        let mut out = pb::Solution {
            id: r.id.clone(),
            name: r.name.clone(),
            about: r.about.clone(),
            dataset_id: r.dataset_id.clone(),
            created_by: r.created_by.clone(),
            create_time: Some(timestamp(r.create_time)),
            latest: latest.map(run_proto),
            result: result.map(run_proto),
            ..pb::Solution::default()
        };
        if !r.driver.is_empty() {
            out.source = "query".to_owned();
            out.source_detail = r.driver.clone();
            out.connection_id = r.connection_id.clone();
            out.query = r.source_query.clone();
            if let Some(name) = names.connection(&r.connection_id) {
                out.source_detail = name.to_owned();
            }
        } else if r.dataset_id.is_empty() {
            out.source = "upload".to_owned();
            out.source_detail = "an uploaded file".to_owned();
        } else {
            out.source = "dataset".to_owned();
            let name = names.dataset(&r.dataset_id);
            out.source_detail = name.unwrap_or("a deleted dataset").to_owned();
        }
        let st = sol.steps();
        let mut questions = Vec::new();
        for q in steps::arr(st, "questions") {
            let mut pq = steps::question(q);
            let (name, answers) = if !pq.solution_id.is_empty() {
                (names.solution(&pq.solution_id, sol.team()), "solution")
            } else if !pq.forecast_id.is_empty() {
                (names.forecast(&pq.forecast_id, sol.team()), "forecast")
            } else {
                let (name, answers) = names.model(&pq.model_id, sol.team()).unzip();
                (name, answers.unwrap_or_default())
            };
            pq.model_name = name.unwrap_or_default().to_owned();
            pq.answers = answers.to_owned();
            questions.push(pq);
        }
        out.steps = Some(pb::SolutionSteps {
            questions,
            combines: steps::combines(st),
            joins: steps::joins(st),
            result: Some(steps::result(st)),
            lists: self.lists(names, sol, count).await,
            schedule: steps::schedule(st),
            main_kind: steps::s(st, "main_kind"),
            adds: steps::adds(st),
        });
        out
    }

    /// Each list with where it comes from in words, and a kept upload's
    /// columns and rows.
    async fn lists(&self, names: &Names, sol: &Solution, mut count: bool) -> Vec<pb::SolutionList> {
        let mut out = Vec::new();
        for l in steps::arr(sol.steps(), "lists") {
            let name = steps::s(l, "name");
            let (dataset, conn, query, sub) = (
                steps::s(l, "dataset_id"),
                steps::s(l, "connection_id"),
                steps::s(l, "query"),
                steps::s(l, "solution_id"),
            );
            let mut pl = pb::SolutionList {
                name: name.clone(),
                ..pb::SolutionList::default()
            };
            let mut rows = pb::SolutionRows::default();
            if !dataset.is_empty() {
                pl.source = "dataset".to_owned();
                let name = names.dataset(&dataset);
                pl.source_detail = name.unwrap_or("a deleted table").to_owned();
                rows.dataset_id = dataset;
            } else if !conn.is_empty() {
                pl.source = "query".to_owned();
                pl.source_detail = names.connection(&conn).unwrap_or_default().to_owned();
                rows.connection = Some(pb::Connection {
                    connection_id: conn,
                    ..pb::Connection::default()
                });
                rows.query = query;
            } else if !sub.is_empty() {
                pl.source = "solution".to_owned();
                let name = names.solution(&sub, sol.team());
                pl.source_detail = name.unwrap_or("a deleted solution").to_owned();
                rows.solution_id = sub;
            } else {
                pl.source = "upload".to_owned();
                pl.source_detail = "an uploaded file".to_owned();
                // The file is here, so say what is in it.
                let path = store::list_path(&self.data, &sol.row.id, &name);
                if let Some(head) = heads::of(path, &mut count).await {
                    pl.columns = head.columns;
                    let rows = head.rows.unwrap_or_default();
                    pl.rows_count = i64::try_from(rows).unwrap_or(i64::MAX);
                }
            }
            pl.rows = Some(rows);
            out.push(pl);
        }
        out
    }
}

/// One in the caller's team whose embedding model the caller reaches.
async fn collection(db: &AsyncPgDb, p: &Principal, id: &str) -> Result<()> {
    if !valid_id(id) {
        return Err(no_collection());
    }
    let Some(c) = tables::Collection::query()
        .filter(tables::Collection::ID.eq(id.to_owned()))
        .first_async(db)
        .await
        .map_err(|e| internal("get collection", e))?
    else {
        return Err(no_collection());
    };
    if team_of(&c.team_id) != p.team() || !p.access.allows(&c.embedding_model_id) {
        return Err(no_collection());
    }
    Ok(())
}

/// Notes are the jsonb as PostgreSQL gives it, none when empty.
pub fn run_proto(r: &tables::SolutionRun) -> pb::SolutionRun {
    let notes = match &r.notes {
        Value::Object(m) if m.is_empty() => String::new(),
        v => store::jsonb_text(v),
    };
    pb::SolutionRun {
        id: r.id.clone(),
        solution_id: r.solution_id.clone(),
        source: r.source.clone(),
        status: job_status(r.status),
        error: r.error.clone(),
        rows: r.rows,
        done: r.done,
        failed: r.failed,
        columns: r.columns.clone(),
        results: r.results,
        keys: r.keys,
        result_bytes: r.result_bytes,
        notes,
        created_by: r.created_by.clone(),
        create_time: Some(timestamp(r.create_time)),
        start_time: r.start_time.map(timestamp),
        end_time: r.end_time.map(timestamp),
    }
}

fn pins_proto(pins: &[Pin]) -> Vec<pb::SolutionPin> {
    pins.iter()
        .map(|p| pb::SolutionPin {
            kind: p.kind.clone(),
            r#ref: p.r#ref.clone(),
        })
        .collect()
}

/// A lookup's failure: a missing file is a result without ids.
fn lookup_failed(e: lookup::Failure) -> Error {
    match e {
        lookup::Failure::Io(e) if e.kind() == std::io::ErrorKind::NotFound => Error::new(
            auth::failed_precondition(),
            "This result has no column of ids to look up. Pick the id column in step 4 of the solution, then run it.",
        ),
        lookup::Failure::Busy => Error::new(
            auth::rate_limited(),
            "The server is busy reading other results. Try again in a moment.",
        ),
        lookup::Failure::Io(e) => internal("look up solution", e),
        lookup::Failure::TooMuch => invalid(
            "Those ids have more rows than can be given at once. Look up fewer ids at a time, or download the whole result.",
        ),
    }
}

/// The paths of the methods served, for the front.
pub fn paths(svc: &grpcx::Service<SolutionService>) -> Vec<String> {
    svc.methods()
        .into_iter()
        .map(|m| format!("/{}/{m}", SolutionService::NAME))
        .collect()
}
