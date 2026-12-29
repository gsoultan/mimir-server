// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! SolutionService's reading, deleting, looking up and pinning, as
//! internal/api's solutionsbuilt.go, solutionfiles.go, solutionlists.go and
//! solutions.go answer them. Checking, trying, making, changing, running,
//! cancelling and answering stay with the Go server, which plans and runs
//! the steps with its models.

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use kakarot::grpcx::{self, Named};
use kakarot::{Code, Ctx, Error, Result};
use mimir_api::mimir::v1 as pb;
use mimir_arch::Architecture;
use mimir_store as tables;
use serde_json::Value;
use stormbreaker::driver::postgres::AsyncPgDb;
use stormbreaker::prelude::*;

use super::lookup::{self, KeyAt};
use super::sources::Origin;
use super::steps;
use super::store::{self, Deleted, Pin, Pinned, Solution};
use crate::accounts::service::{timestamp, valid_id, Recorder};
use crate::asking::Shelf;
use crate::auth::{self, internal, Guard, Principal};
use crate::connections::store as connections;
use crate::datasets::service::Datasets;
use crate::datasets::store as datasets;
use crate::db::Database;
use crate::scorings::files::{self, Opts};
use crate::scorings::models::{self, caller, endpoint, invalid, job_status};
use crate::secret::SecretBox;
use crate::visits::asking::Histories;
use crate::visits::service::Visits;

kakarot::grpc_service!(pub SolutionService = "mimir.v1.SolutionService");

/// Go's `solutionSample`: how many result rows GetSolution gives.
const SAMPLE: usize = 100;

/// Go's `maxLookupKeys`.
const MAX_LOOKUP_KEYS: usize = 1000;

/// Go's `maxListRows`: a kept list with more rows says nothing of itself.
const MAX_LIST_ROWS: usize = 1_000_000;

/// What the solution calls read from.
#[derive(Clone)]
pub struct Solutions {
    pub(super) db: Database,
    pub(crate) secrets: Option<SecretBox>,
    /// The Go server's data directory: solutions/ is in it.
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
        let mut names = Names::new(db).await;
        self.proto(db, &mut names, sol, latest, result).await
    }

    /// Sets where `row`'s rows are read from, the connection's secret
    /// sealed for it. Go's `querySource`.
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

    /// Go's `getSolution`: one the caller's team owns; others read as
    /// missing.
    pub(crate) async fn owned(&self, db: &AsyncPgDb, p: &Principal, id: &str) -> Result<Solution> {
        if !valid_id(id) {
            return Err(no_solution());
        }
        match store::get(db, self.secrets.as_ref(), id).await? {
            Some(sol) if sol.team() == p.team() => Ok(sol),
            _ => Err(no_solution()),
        }
    }

    /// Go's `ListSolutions`.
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
        let mut names = Names::new(&db).await;
        let mut res = pb::ListSolutionsResponse::default();
        for sol in &sols {
            let l = latest.get(&sol.row.id);
            res.solutions
                .push(self.proto(&db, &mut names, sol, l, None).await);
        }
        Ok(res)
    }

    /// Go's `GetSolution`, with the first rows of its newest result.
    async fn get(&self, ctx: Ctx, req: pb::GetSolutionRequest) -> Result<pb::GetSolutionResponse> {
        let p = caller(&ctx)?;
        let db = self.db().await?;
        let sol = self.owned(&db, p, &req.id).await?;
        // The newest run before the newest result, as Go reads them.
        let latest = store::latest_run(&db, &sol.row.id).await.ok().flatten();
        let result = store::latest_result(&db, &sol.row.id).await.ok().flatten();
        let mut names = Names::new(&db).await;
        let mut res = pb::GetSolutionResponse {
            solution: Some(
                self.proto(&db, &mut names, &sol, latest.as_ref(), result.as_ref())
                    .await,
            ),
            ..pb::GetSolutionResponse::default()
        };
        if let Some(r) = &result {
            let o = Opts {
                lazy: true,
                skip_broken: true,
            };
            if let Some((_, rows)) = files::head(&store::result_path(&self.data, r), SAMPLE, o) {
                res.sample = rows.into_iter().map(|values| pb::Row { values }).collect();
            }
        }
        Ok(res)
    }

    /// Go's `ListSolutionRuns`.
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

    /// Go's `GetSolutionRun`: a run of a solution the caller's team owns.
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

    /// Go's `getRun`: a run and its solution, when the caller's team owns
    /// it.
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
        let sol = self
            .owned(db, p, &run.solution_id)
            .await
            .map_err(|_| no_run())?;
        Ok((sol, run))
    }

    /// Go's `DeleteSolution`.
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

    /// Go's `LookupSolution`: rows of the newest result by id.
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

    /// Go's `lookupKeys`: `keys` in the solution's newest result, and the
    /// run it is of.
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
        // The files can be large, so they are read off the serving core.
        let data = self.data.clone();
        crate::files::aside(move || {
            let res = find_keys(&data, &run, &picked, &keys).map_err(lookup_failed)?;
            Ok((run, res))
        })
        .await
    }

    /// Go's `ListSolutionPins`.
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

    /// Go's `PinSolution`: pins gone since are dropped first.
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

    /// Go's `UnpinSolution`.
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

    /// Go's `livePins`: pins whose solution is gone, and the rest. A pin
    /// that can't be checked for another reason stays.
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

    /// Go's `getVisitForecast`.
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

    /// Go's `getVisitPlan`: also hidden when its model is one the caller
    /// can't reach, though not when the model is gone.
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

    /// Go's `solutionProto`: a solution with its newest run and result,
    /// where its rows and lists come from in words, and what answers each
    /// question by name.
    async fn proto(
        &self,
        db: &AsyncPgDb,
        names: &mut Names,
        sol: &Solution,
        latest: Option<&tables::SolutionRun>,
        result: Option<&tables::SolutionRun>,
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
            if let Some(n) = self.connection_name(db, &r.connection_id).await {
                out.source_detail = n;
            }
        } else if r.dataset_id.is_empty() {
            out.source = "upload".to_owned();
            out.source_detail = "an uploaded file".to_owned();
        } else {
            out.source = "dataset".to_owned();
            out.source_detail = match datasets::get(db, &r.dataset_id).await {
                Ok(Some(d)) => d.name,
                _ => "a deleted dataset".to_owned(),
            };
        }
        let st = sol.steps();
        let mut questions = Vec::new();
        for q in steps::arr(st, "questions") {
            let mut pq = steps::question(q);
            if !pq.solution_id.is_empty() {
                pq.answers = "solution".to_owned();
                if let Ok(Some(sub)) = store::get(db, self.secrets.as_ref(), &pq.solution_id).await
                {
                    if sub.team() == sol.team() {
                        pq.model_name = sub.row.name;
                    }
                }
            } else if !pq.forecast_id.is_empty() {
                pq.answers = "forecast".to_owned();
                if let Some(n) = self.forecast_name(db, &pq.forecast_id, sol.team()).await {
                    pq.model_name = n;
                }
            } else if let Ok(Some(m)) = models::get(db, &pq.model_id).await {
                if team_of(&m.team_id) == sol.team() {
                    pq.model_name = m.name.clone();
                    if let Ok(t) = models::scorable(models::lookup(&m.architecture, &names.customs))
                    {
                        pq.answers = models::answers_of(t).to_owned();
                    }
                }
            }
            questions.push(pq);
        }
        out.steps = Some(pb::SolutionSteps {
            questions,
            combines: steps::combines(st),
            joins: steps::joins(st),
            result: Some(steps::result(st)),
            lists: self.lists(db, sol).await,
            schedule: steps::schedule(st),
            main_kind: steps::s(st, "main_kind"),
            adds: steps::adds(st),
        });
        out
    }

    /// Go's `GetConnection` for a name, whichever team it is in.
    async fn connection_name(&self, db: &AsyncPgDb, id: &str) -> Option<String> {
        if id.is_empty() {
            return None;
        }
        let b = self.secrets.as_ref()?;
        match connections::get(db, b, id).await {
            Ok(Some(c)) => Some(c.name),
            _ => None,
        }
    }

    /// A forecast's name when it is in `team` and reads. Go's
    /// `GetVisitForecast` for a question.
    async fn forecast_name(&self, db: &AsyncPgDb, id: &str, team: &str) -> Option<String> {
        let fc = tables::VisitForecast::query()
            .filter(tables::VisitForecast::ID.eq(id.to_owned()))
            .first_async(db)
            .await
            .ok()??;
        store::open(
            self.secrets.as_ref(),
            &fc.dsn,
            &format!("visit_forecasts.dsn:{}", fc.id),
        )
        .ok()?;
        (team_of(&fc.team_id) == team).then_some(fc.name)
    }

    /// Go's `listsProto`: each list with where it comes from in words, and
    /// a kept upload's columns and rows.
    async fn lists(&self, db: &AsyncPgDb, sol: &Solution) -> Vec<pb::SolutionList> {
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
                pl.source_detail = match datasets::get(db, &dataset).await {
                    Ok(Some(d)) => d.name,
                    _ => "a deleted table".to_owned(),
                };
                rows.dataset_id = dataset;
            } else if !conn.is_empty() {
                pl.source = "query".to_owned();
                if let Some(n) = self.connection_name(db, &conn).await {
                    pl.source_detail = n;
                }
                rows.connection = Some(pb::Connection {
                    connection_id: conn,
                    ..pb::Connection::default()
                });
                rows.query = query;
            } else if !sub.is_empty() {
                pl.source = "solution".to_owned();
                pl.source_detail = "a deleted solution".to_owned();
                if let Ok(Some(s)) = store::get(db, self.secrets.as_ref(), &sub).await {
                    if s.team() == sol.team() {
                        pl.source_detail = s.row.name;
                    }
                }
                rows.solution_id = sub;
            } else {
                pl.source = "upload".to_owned();
                pl.source_detail = "an uploaded file".to_owned();
                // A kept file is small and here, so say what is in it.
                if let Ok(b) =
                    crate::files::read(store::list_path(&self.data, &sol.row.id, &name)).await
                {
                    let kept = crate::files::work(b.len(), move || read_list(&b)).await;
                    if let Some((header, n)) = kept {
                        pl.columns = header;
                        pl.rows_count = i64::try_from(n).unwrap_or(i64::MAX);
                    }
                }
            }
            pl.rows = Some(rows);
            out.push(pl);
        }
        out
    }
}

/// What a solution's proto reads once a call: the model types people
/// described.
struct Names {
    customs: Vec<Architecture>,
}

impl Names {
    async fn new(db: &AsyncPgDb) -> Names {
        Names {
            customs: datasets::customs(db).await.unwrap_or_default(),
        }
    }
}

/// Go's `getCollection`: one in the caller's team whose embedding model
/// the caller reaches.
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

/// Go's `readList` for what a kept list holds: its header, trimmed, and
/// how many rows; none when it has no header or too many rows.
fn read_list(b: &[u8]) -> Option<(Vec<String>, usize)> {
    let mut r = crate::csv::Reader::new(b);
    r.lazy_quotes = true;
    let mut header = match r.read() {
        crate::csv::Read::Record(h) => h,
        _ => return None,
    };
    if let Some(first) = header.first_mut() {
        if let Some(rest) = first.strip_prefix('\u{feff}') {
            *first = rest.to_owned();
        }
    }
    for h in &mut header {
        *h = h.trim().to_owned();
    }
    let mut n = 0usize;
    loop {
        match r.read() {
            crate::csv::Read::End => return Some((header, n)),
            crate::csv::Read::Broken(_) => continue,
            crate::csv::Read::Record(_) => {
                if n >= MAX_LIST_ROWS {
                    return None;
                }
                n += 1;
            }
        }
    }
}

/// Go's `runProto`. Notes are the jsonb as PostgreSQL gives it, none when
/// empty.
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

/// The rows of `run`'s result for each of `keys`.
fn find_keys(
    data: &str,
    run: &tables::SolutionRun,
    picked: &str,
    keys: &[String],
) -> std::io::Result<pb::LookupSolutionResponse> {
    let mut index = Index::open(data, run, picked)?;
    let mut res = pb::LookupSolutionResponse {
        columns: run.columns.clone(),
        run: Some(run_proto(run)),
        ..pb::LookupSolutionResponse::default()
    };
    for k in keys {
        let k = k.trim();
        let rows = index.rows(k)?;
        if rows.is_empty() {
            res.missing.push(k.to_owned());
            continue;
        }
        let mut found = pb::SolutionLookup {
            key: k.to_owned(),
            ..pb::SolutionLookup::default()
        };
        for row in rows {
            let mut fields = HashMap::new();
            for (i, c) in run.columns.iter().enumerate() {
                fields.insert(c.clone(), lookup::cell(&row, i));
            }
            found.rows.push(pb::SolutionInput { fields });
        }
        res.found.push(found);
    }
    Ok(res)
}

/// A lookup's failure: a missing file is a result without ids.
fn lookup_failed(e: std::io::Error) -> Error {
    if e.kind() == std::io::ErrorKind::NotFound {
        return Error::new(
            auth::failed_precondition(),
            "This result has no column of ids to look up. Pick the id column in step 4 of the solution, then run it.",
        );
    }
    internal("look up solution", e)
}

/// How a result's rows are found by id: the run's keys file, or else the
/// columns that look like ids, each read once a call.
enum Index {
    Keys {
        path: std::path::PathBuf,
        keys: Vec<KeyAt>,
    },
    Scan {
        path: std::path::PathBuf,
        cols: Vec<usize>,
        read: HashMap<usize, Vec<KeyAt>>,
    },
}

impl Index {
    fn open(data: &str, run: &tables::SolutionRun, picked: &str) -> std::io::Result<Index> {
        let path = store::result_path(data, run);
        match lookup::read_keys(&store::keys_path(data, run)) {
            Ok(keys) => Ok(Index::Keys { path, keys }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Index::Scan {
                path,
                cols: lookup::id_columns(&run.columns, picked),
                read: HashMap::new(),
            }),
            Err(e) => Err(e),
        }
    }

    /// Go's `lookup`: the rows with `key`.
    fn rows(&mut self, key: &str) -> std::io::Result<Vec<Vec<String>>> {
        match self {
            Index::Keys { path, keys } => lookup::rows_at(path, keys, key),
            Index::Scan { path, cols, read } => {
                if cols.is_empty() {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::NotFound,
                        "no id column",
                    ));
                }
                for &c in cols.iter() {
                    let ks = match read.entry(c) {
                        std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
                        std::collections::hash_map::Entry::Vacant(e) => {
                            e.insert(lookup::scan_keys(path, c)?)
                        }
                    };
                    let rows = lookup::rows_at(path, ks, key)?;
                    if !rows.is_empty() {
                        return Ok(rows);
                    }
                }
                Ok(Vec::new())
            }
        }
    }
}

/// The paths of the methods served, for the front.
/// The calls answered here that pass some requests to the Go server:
/// `CheckSolution` with rows, lists or steps only it reads.
pub fn partly() -> Vec<String> {
    vec![format!("/{}/CheckSolution", SolutionService::NAME)]
}

pub fn paths(svc: &grpcx::Service<SolutionService>) -> Vec<String> {
    svc.methods()
        .into_iter()
        .map(|m| format!("/{}/{m}", SolutionService::NAME))
        .collect()
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn reads_kept_lists_as_go_does() {
        let (h, n) = read_list("\u{feff} code , name\n1,a\n\n2,\"b\nc\"\n".as_bytes()).unwrap();
        assert_eq!(h, ["code", "name"]);
        assert_eq!(n, 2);
        assert!(read_list(b"").is_none());
    }
}
