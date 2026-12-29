// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! `VisitService`, answered as internal/api's visits.go, visitplans.go
//! and visitforecasts.go answer it: planning routes (`PlanVisits`),
//! listing, viewing, scheduling and deleting saved plans, and listing,
//! viewing, scheduling and deleting order forecasts. Making plans,
//! teaching forecasts and anything that asks a model stay with the Go
//! server, which runs them (see docs/rust-port.md, "Visit plans and
//! forecasts").

use std::collections::HashMap;
use std::rc::Rc;

use chrono::{DateTime, Datelike, Duration, NaiveTime, Utc};
use kakarot::grpcx::{self, Named};
use kakarot::{Code, Ctx, Endpoint, Error, Result};
use mimir_api::mimir::v1 as pb;
use mimir_store as tables;
use serde_json::{json, Value};
use stormbreaker::driver::postgres::AsyncPgDb;

use super::example;
use super::history::{self, Spec};
use super::reasons::{self, Part};
use super::route;
use super::store::{self, PeopleQuery};
use super::zone::{self, Zone};
use crate::accounts::service::{timestamp, valid_id, Recorder};
use crate::auth::{self, internal, Guard, Principal, DATABASE_QUERY};
use crate::db::Database;
use crate::front::pass_to_go;
use crate::secret::SecretBox;

kakarot::grpc_service!(pub VisitService = "mimir.v1.VisitService");

/// What the visit calls read from.
#[derive(Clone)]
pub struct Visits {
    pub(super) db: Database,
    pub(super) secrets: Option<SecretBox>,
    /// The Go server's data directory (`-data`): visit_plans/ and
    /// visit_forecasts/ hold their files.
    pub(super) data: String,
    record: Recorder,
}

/// Go's `minScoringRepeat` and `maxScoringRepeat`: how often a plan may
/// be made again.
const MIN_PLAN_REPEAT: i64 = 3600;
const MAX_PLAN_REPEAT: i64 = 30 * 24 * 3600;

/// Go's `maxTeachings`: how many teachings a forecast's proof remembers.
const MAX_TEACHINGS: usize = 52;

fn no_plan() -> Error {
    Error::new(Code::NOT_FOUND, "No such visit plan.")
}

fn no_forecast() -> Error {
    Error::new(Code::NOT_FOUND, "That visit forecast doesn't exist.")
}

pub(super) fn invalid(msg: impl Into<String>) -> Error {
    Error::new(Code::INVALID, msg)
}

impl Visits {
    pub fn new(db: Database, secrets: Option<SecretBox>, data: String, record: Recorder) -> Visits {
        Visits {
            db,
            secrets,
            data,
            record,
        }
    }

    pub(crate) async fn db(&self) -> Result<AsyncPgDb> {
        self.db.get().await.map_err(|e| internal("database", e))
    }

    /// The service, behind `guard`.
    pub fn service(&self, guard: &Guard) -> grpcx::Service<VisitService> {
        let s = Rc::new(self.clone());
        let svc = grpcx::Service::<VisitService>::new(&[]);
        svc.intercept(guard.interceptor());
        svc.unary("PlanVisits", endpoint(&s, Visits::plan_visits));
        svc.unary("ListVisitPlans", endpoint(&s, Visits::list_visit_plans));
        svc.unary("GetVisitPlan", endpoint(&s, Visits::get_visit_plan));
        svc.unary(
            "ListPlanSalespeople",
            endpoint(&s, Visits::list_plan_salespeople),
        );
        svc.unary(
            "GetSalespersonPlan",
            endpoint(&s, Visits::get_salesperson_plan),
        );
        svc.unary(
            "SetVisitPlanRepeat",
            endpoint(&s, Visits::set_visit_plan_repeat),
        );
        svc.unary("DeleteVisitPlan", endpoint(&s, Visits::delete_visit_plan));
        svc.unary(
            "GetVisitPlanResults",
            endpoint(&s, Visits::get_visit_plan_results),
        );
        svc.unary(
            "ListVisitForecasts",
            endpoint(&s, Visits::list_visit_forecasts),
        );
        svc.unary("GetVisitForecast", endpoint(&s, Visits::get_visit_forecast));
        svc.unary(
            "SetVisitForecastRepeat",
            endpoint(&s, Visits::set_visit_forecast_repeat),
        );
        svc.unary(
            "DeleteVisitForecast",
            endpoint(&s, Visits::delete_visit_forecast),
        );
        svc.unary(
            "GetVisitPlanExample",
            endpoint(&s, Visits::get_visit_plan_example),
        );
        svc.unary(
            "GetVisitForecastExample",
            endpoint(&s, Visits::get_visit_forecast_example),
        );
        svc.unary(
            "GetHistoryExample",
            endpoint(&s, Visits::get_history_example),
        );
        svc.unary(
            "GetForecastCustomer",
            endpoint(&s, Visits::get_forecast_customer),
        );
        svc.unary("PeekHistory", endpoint(&s, Visits::peek_history));
        svc.unary("CheckHistory", endpoint(&s, Visits::check_history));
        svc
    }

    /// Go's `openSecret` on a row's connection string: a row whose string
    /// can't be opened reads as a failure, as in Go.
    fn check_dsn(&self, dsn: &str, context: &str) -> Result<()> {
        match &self.secrets {
            Some(b) if !dsn.is_empty() => b
                .open(dsn, context)
                .map(|_| ())
                .map_err(|e| internal("open connection string", format!("{e:?}"))),
            _ => Ok(()),
        }
    }

    fn check_plan(&self, plan: &tables::VisitPlan) -> Result<()> {
        self.check_dsn(&plan.dsn, &format!("visit_plans.dsn:{}", plan.id))
    }

    fn forecast_opens(&self, fc: &tables::VisitForecast) -> bool {
        self.check_dsn(&fc.dsn, &format!("visit_forecasts.dsn:{}", fc.id))
            .is_ok()
    }

    /// Go's `PlanVisits`.
    async fn plan_visits(
        &self,
        _ctx: Ctx,
        req: pb::PlanVisitsRequest,
    ) -> Result<pb::PlanVisitsResponse> {
        let input = route::Request {
            days: i64::from(req.days),
            speed_kmh: req.speed_kmh,
            road_factor: req.road_factor,
            stops: req
                .stops
                .iter()
                .map(|s| route::Stop {
                    id: s.id.clone(),
                    name: s.name.clone(),
                    lat: s.latitude,
                    lon: s.longitude,
                    priority: s.priority,
                    minutes: i64::from(s.visit_minutes),
                    open: i64::from(s.open_minute),
                    close: i64::from(s.close_minute),
                    salesperson: s.salesperson_id.clone(),
                    must: s.must_visit,
                    ..route::Stop::default()
                })
                .collect(),
            salespeople: req
                .salespeople
                .iter()
                .map(|p| route::Salesperson {
                    id: p.id.clone(),
                    name: p.name.clone(),
                    lat: p.start_latitude,
                    lon: p.start_longitude,
                    start: i64::from(p.day_start_minute),
                    end: i64::from(p.day_end_minute),
                    max_visits: i64::from(p.max_visits),
                    off: Vec::new(),
                })
                .collect(),
            kind_max: HashMap::new(),
        };
        let plan = route::make(&input).map_err(|msg| {
            let mut c = msg.chars();
            let first = c.next().map(|f| f.to_uppercase().collect::<String>());
            invalid(format!("{}{}.", first.unwrap_or_default(), c.as_str()))
        })?;
        Ok(pb::PlanVisitsResponse {
            unplanned_stop_ids: plan.unplanned,
            total_km: plan.km,
            planned_priority: plan.planned,
            total_priority: plan.total_priority,
            routes: plan
                .routes
                .into_iter()
                .map(|r| pb::Route {
                    salesperson_id: r.salesperson,
                    day: i32_of(r.day),
                    km: r.km,
                    end_minute: i32_of(r.end),
                    visits: r
                        .visits
                        .into_iter()
                        .map(|v| pb::PlannedVisit {
                            stop_id: v.stop,
                            arrive_minute: i32_of(v.arrive),
                            leave_minute: i32_of(v.leave),
                            km_from_previous: v.km,
                        })
                        .collect(),
                })
                .collect(),
        })
    }

    /// Go's `get` on a model: missing unless it is the caller's team's
    /// and their access reaches it. Ok(None) is Go's NotFound.
    async fn model_for(
        &self,
        db: &AsyncPgDb,
        p: &Principal,
        id: &str,
    ) -> Result<Option<tables::MlModel>> {
        if !valid_id(id) {
            return Ok(None);
        }
        Ok(store::model(db, id)
            .await?
            .filter(|m| m.team_id.as_deref() == Some(p.team()) && p.access.allows(&m.id)))
    }

    /// Go's `getVisitPlan`: a plan the caller may see; others read as
    /// missing, a plan whose model they may not see too.
    pub(crate) async fn plan_for(
        &self,
        db: &AsyncPgDb,
        p: &Principal,
        id: &str,
    ) -> Result<tables::VisitPlan> {
        if !valid_id(id) {
            return Err(no_plan());
        }
        let Some(plan) = store::plan(db, id).await? else {
            return Err(no_plan());
        };
        self.check_plan(&plan)?;
        if plan.team_id.as_deref() != Some(p.team()) {
            return Err(no_plan());
        }
        if !plan.model_id.is_empty() {
            if let Ok(None) = self.model_for(db, p, &plan.model_id).await {
                // A deleted model leaves the plan to see; one they may not
                // see hides it.
                if !matches!(store::model(db, &plan.model_id).await, Ok(None)) {
                    return Err(no_plan());
                }
            }
        }
        Ok(plan)
    }

    /// Go's `visitPlanProto` method: with the model's, dataset's,
    /// solution's and forecast's names.
    async fn plan_proto_full(&self, db: &AsyncPgDb, plan: &tables::VisitPlan) -> pb::VisitPlan {
        let mut name = String::new();
        if !plan.model_id.is_empty() {
            if let Ok(Some(m)) = store::model(db, &plan.model_id).await {
                name = m.name;
            }
        }
        let mut dataset = String::new();
        if !plan.dataset_id.is_empty() {
            if let Ok(Some(d)) = store::dataset_name(db, &plan.dataset_id).await {
                dataset = d;
            }
        }
        let set = &plan.settings;
        let mut out = plan_proto(plan, &name, plan_source(plan, &dataset));
        let solution = js(set, "solution_id");
        if !solution.is_empty() {
            out.solution_id = solution.clone();
            out.solution_name = "a deleted solution".into();
            out.solution_column = js(set, "solution_column");
            if let Ok(Some(sol)) = store::solution(db, &solution).await {
                if self
                    .check_dsn(&sol.dsn, &format!("solutions.dsn:{}", sol.id))
                    .is_ok()
                {
                    out.solution_name = sol.name;
                }
            }
        }
        let forecast = js(set, "forecast_id");
        if !forecast.is_empty() {
            out.forecast_id = forecast.clone();
            out.forecast_name = "a deleted forecast".into();
            if let Ok(Some(fc)) = store::forecast(db, &forecast).await {
                if self.forecast_opens(&fc) {
                    out.forecast_name = fc.name;
                }
            }
        }
        out
    }

    /// Go's `ListVisitPlans`: a plan whose model is outside the caller's
    /// access is left out.
    async fn list_visit_plans(
        &self,
        ctx: Ctx,
        _req: pb::ListVisitPlansRequest,
    ) -> Result<pb::ListVisitPlansResponse> {
        let p = caller(&ctx)?;
        let db = self.db().await?;
        let plans = store::plans(&db, p.team()).await?;
        for plan in &plans {
            self.check_plan(plan)?;
        }
        let names: HashMap<String, String> = store::team_models(&db, p.team())
            .await?
            .into_iter()
            .filter(|m| p.access.allows(&m.id))
            .map(|m| (m.id, m.name))
            .collect();
        let datasets = store::dataset_names(&db, p.team()).await?;
        let mut res = pb::ListVisitPlansResponse::default();
        for plan in &plans {
            let name = names.get(&plan.model_id);
            if !plan.model_id.is_empty() && name.is_none() {
                continue; // a model outside the caller's access
            }
            let dataset = datasets.get(&plan.dataset_id).map_or("", String::as_str);
            res.plans.push(plan_proto(
                plan,
                name.map_or("", String::as_str),
                plan_source(plan, dataset),
            ));
        }
        Ok(res)
    }

    /// Go's `GetVisitPlan`.
    async fn get_visit_plan(
        &self,
        ctx: Ctx,
        req: pb::GetVisitPlanRequest,
    ) -> Result<pb::GetVisitPlanResponse> {
        let p = caller(&ctx)?;
        let db = self.db().await?;
        let plan = self.plan_for(&db, p, &req.id).await?;
        Ok(pb::GetVisitPlanResponse {
            plan: Some(self.plan_proto_full(&db, &plan).await),
        })
    }

    /// Go's `ListPlanSalespeople`.
    async fn list_plan_salespeople(
        &self,
        ctx: Ctx,
        req: pb::ListPlanSalespeopleRequest,
    ) -> Result<pb::ListPlanSalespeopleResponse> {
        let p = caller(&ctx)?;
        let db = self.db().await?;
        let plan = self.plan_for(&db, p, &req.plan_id).await?;
        if !req.order.is_empty()
            && !["name", "covered", "visits", "left"].contains(&req.order.as_str())
        {
            return Err(invalid("Order by name, covered, visits or left."));
        }
        if req.page_size < 0 || req.page_size > 200 || req.offset < 0 {
            return Err(invalid("Ask for up to 200 salespeople a page."));
        }
        let (people, total) = store::plan_people(
            &db,
            &plan.id,
            &PeopleQuery {
                area: &req.area,
                search: &req.search,
                need_look: req.need_look,
                order: &req.order,
                limit: i64::from(req.page_size),
                offset: i64::from(req.offset),
            },
        )
        .await?;
        Ok(pb::ListPlanSalespeopleResponse {
            total: i32_of(total),
            salespeople: people.iter().map(person_proto).collect(),
        })
    }

    /// Go's `GetSalespersonPlan`: from the plan asked for, or else the
    /// caller's team's plan made most recently that has them.
    async fn get_salesperson_plan(
        &self,
        ctx: Ctx,
        req: pb::GetSalespersonPlanRequest,
    ) -> Result<pb::GetSalespersonPlanResponse> {
        let p = caller(&ctx)?;
        let who = req.salesperson_id.trim();
        if who.is_empty() {
            return Err(invalid("Say which salesperson."));
        }
        let db = self.db().await?;
        if req.plan_id.is_empty() {
            return self
                .latest_salesperson_plan(&db, p, who, &req.language)
                .await;
        }
        let plan = self.plan_for(&db, p, &req.plan_id).await?;
        let Some(sp) = store::plan_person(&db, &plan.id, who).await? else {
            return Err(Error::new(
                Code::NOT_FOUND,
                "That salesperson isn't in this plan.",
            ));
        };
        Ok(pb::GetSalespersonPlanResponse {
            plan: Some(self.plan_proto_full(&db, &plan).await),
            salesperson: Some(salesperson_plan_proto(&sp, &req.language)),
        })
    }

    /// Go's `latestSalespersonPlan`.
    async fn latest_salesperson_plan(
        &self,
        db: &AsyncPgDb,
        p: &Principal,
        who: &str,
        lang: &str,
    ) -> Result<pb::GetSalespersonPlanResponse> {
        let mut plans = store::plans(db, p.team()).await?;
        for plan in &plans {
            self.check_plan(plan)?;
        }
        plans.retain(|v| v.runs != 0 && v.end_time.is_some());
        plans.sort_by_key(|v| std::cmp::Reverse(v.end_time));
        for v in &plans {
            let Some(sp) = store::plan_person(db, &v.id, who).await? else {
                continue;
            };
            let Ok(plan) = self.plan_for(db, p, &v.id).await else {
                continue; // a plan whose model the caller may not see
            };
            return Ok(pb::GetSalespersonPlanResponse {
                plan: Some(self.plan_proto_full(db, &plan).await),
                salesperson: Some(salesperson_plan_proto(&sp, lang)),
            });
        }
        Err(Error::new(
            Code::NOT_FOUND,
            "No plan made so far has that salesperson.",
        ))
    }

    /// Go's `SetVisitPlanRepeat`. A schedule in a time zone whose clocks
    /// change within the next days (or one this host can't read) goes to
    /// the Go server, which has every zone built in.
    async fn set_visit_plan_repeat(
        &self,
        ctx: Ctx,
        req: pb::SetVisitPlanRepeatRequest,
    ) -> Result<pb::SetVisitPlanRepeatResponse> {
        let p = caller(&ctx)?;
        let db = self.db().await?;
        let plan = self.plan_for(&db, p, &req.id).await?;
        let (seconds, sched) = plan_repeat(&plan, req.repeat_seconds, req.schedule.as_ref())?;
        let sched = if seconds <= 0 { None } else { sched };
        let after = store::now();
        let next = match &sched {
            _ if seconds <= 0 => None,
            None => Some(after + Duration::seconds(seconds)),
            Some(sc) => {
                let tz = js(&plan.settings, "time_zone");
                let off = match zone::load(&tz, after, 16) {
                    Zone::Fixed(off) => off,
                    Zone::Unknown => 0, // Go plans an unknown zone in UTC
                    Zone::Other => {
                        return Err(pass_to_go(
                            &ctx,
                            "A schedule in a time zone whose clocks change isn't served here yet.",
                        ));
                    }
                };
                Some(next_visit_run(sc, off, after))
            }
        };
        let schedule = match &sched {
            None => json!({}),
            Some(sc) if sc.weekdays.is_empty() => json!({ "at_minute": sc.at_minute }),
            Some(sc) => json!({ "at_minute": sc.at_minute, "weekdays": sc.weekdays }),
        };
        if !store::set_plan_repeat(&db, &plan.id, seconds, schedule, next).await? {
            return Err(no_plan());
        }
        let detail = match &sched {
            Some(sc) => schedule_text(sc),
            None if seconds > 0 => format!("every {}", go_duration(seconds)),
            None => "stopped".to_owned(),
        };
        self.record
            .audit(p, "visit_plan.repeat", &plan.name, &detail)
            .await;
        let Some(plan) = store::plan(&db, &plan.id).await? else {
            return Err(internal("get visit plan", "gone"));
        };
        self.check_plan(&plan)?;
        Ok(pb::SetVisitPlanRepeatResponse {
            plan: Some(self.plan_proto_full(&db, &plan).await),
        })
    }

    /// Go's `DeleteVisitPlan`: not while it is being made.
    async fn delete_visit_plan(
        &self,
        ctx: Ctx,
        req: pb::DeleteVisitPlanRequest,
    ) -> Result<pb::DeleteVisitPlanResponse> {
        let p = caller(&ctx)?;
        let db = self.db().await?;
        let plan = self.plan_for(&db, p, &req.id).await?;
        if !store::delete_plan(&db, &self.data, &plan.id).await? {
            return Err(Error::new(
                auth::failed_precondition(),
                "Cancel this plan before deleting it.",
            ));
        }
        self.record
            .audit(p, "visit_plan.deleted", &plan.name, "")
            .await;
        Ok(pb::DeleteVisitPlanResponse::default())
    }

    /// Go's `GetVisitPlanResults`: how a plan's visits went, by the
    /// orders of the forecast it was made with (see `reading.rs`).
    async fn get_visit_plan_results(
        &self,
        ctx: Ctx,
        req: pb::GetVisitPlanResultsRequest,
    ) -> Result<pb::GetVisitPlanResultsResponse> {
        let p = caller(&ctx)?;
        let db = self.db().await?;
        let plan = self.plan_for(&db, p, &req.plan_id).await?;
        let say = |why: &str| {
            Ok(pb::GetVisitPlanResultsResponse {
                results: Some(pb::VisitPlanResults {
                    problem: why.to_owned(),
                    ..pb::VisitPlanResults::default()
                }),
            })
        };
        let forecast = js(&plan.settings, "forecast_id");
        if forecast.is_empty() {
            return say(
                "Results need a plan made with a sales forecast: the forecast's orders show who ordered after the visits.",
            );
        }
        if plan.runs == 0 {
            return say("The plan isn't made yet.");
        }
        let Ok(fc) = self.forecast_for(&db, p, &forecast).await else {
            return say("The plan's sales forecast was deleted, so its orders can't be read.");
        };
        drop(db);
        Ok(pb::GetVisitPlanResultsResponse {
            results: Some(self.plan_results(&ctx, &plan, &fc).await?),
        })
    }

    /// Go's `GetVisitPlanExample`. An example for a model adds the
    /// columns the model reads, which isn't served here yet.
    async fn get_visit_plan_example(
        &self,
        ctx: Ctx,
        req: pb::GetVisitPlanExampleRequest,
    ) -> Result<pb::GetVisitPlanExampleResponse> {
        if !req.model_id.is_empty() {
            return Err(pass_to_go(
                &ctx,
                "An example for a model reads the model's columns, which isn't served here yet.",
            ));
        }
        let (customers, people) = example::visits("");
        Ok(pb::GetVisitPlanExampleResponse {
            customers_csv: customers,
            salespeople_csv: people,
            salespeople: example::TEAM
                .iter()
                .map(|sp| pb::Salesperson {
                    id: sp.id.to_owned(),
                    name: sp.name.to_owned(),
                    area: sp.area.to_owned(),
                    start_latitude: sp.lat,
                    start_longitude: sp.lon,
                    day_start_minute: i32_of(sp.start),
                    day_end_minute: i32_of(sp.end),
                    max_visits: i32_of(sp.max_visits),
                    monthly_target: sp.target,
                    ..Default::default()
                })
                .collect(),
            customers_name: "example-customers.csv".to_owned(),
            salespeople_name: "example-salespeople.csv".to_owned(),
        })
    }

    /// Go's `GetVisitForecastExample`: orders, visits, promotions and days
    /// off up to today.
    async fn get_visit_forecast_example(
        &self,
        _ctx: Ctx,
        _req: pb::GetVisitForecastExampleRequest,
    ) -> Result<pb::GetVisitForecastExampleResponse> {
        let today = example::today();
        let (orders, visits, promos) = example::orders(today);
        Ok(pb::GetVisitForecastExampleResponse {
            orders_csv: orders,
            visits_csv: visits,
            promos_csv: promos,
            orders_name: "example-orders.csv".to_owned(),
            visits_name: "example-visits.csv".to_owned(),
            promos_name: "example-promos.csv".to_owned(),
            days_off_csv: example::days_off(today),
            days_off_name: "example-days-off.csv".to_owned(),
        })
    }

    /// Go's `GetHistoryExample`: invoices, visits and companies up to today,
    /// with the spec that reads them.
    async fn get_history_example(
        &self,
        _ctx: Ctx,
        _req: pb::GetHistoryExampleRequest,
    ) -> Result<pb::GetHistoryExampleResponse> {
        let (invoices, visits, companies) = example::history(example::today());
        let spec = serde_json::from_str::<Value>(example::HISTORY_SPEC).unwrap_or(Value::Null);
        Ok(pb::GetHistoryExampleResponse {
            log_csvs: vec![invoices, visits],
            log_names: vec![
                "example-invoices.csv".to_owned(),
                "example-visits.csv".to_owned(),
            ],
            details_csv: companies,
            details_name: "example-companies.csv".to_owned(),
            spec: Some(history::spec_proto(&Spec::of(&spec).normal())),
        })
    }

    /// Go's `getVisitForecast`: one of the caller's team's forecasts.
    pub(super) async fn forecast_for(
        &self,
        db: &AsyncPgDb,
        p: &Principal,
        id: &str,
    ) -> Result<tables::VisitForecast> {
        if !valid_id(id) {
            return Err(no_forecast());
        }
        let Some(fc) = store::forecast(db, id).await? else {
            return Err(no_forecast());
        };
        self.check_dsn(&fc.dsn, &format!("visit_forecasts.dsn:{}", fc.id))?;
        if fc.team_id.as_deref() != Some(p.team()) {
            return Err(no_forecast());
        }
        Ok(fc)
    }

    /// Go's `forecastJobs`: the last teaching's runs; a missing one is
    /// the zero run.
    async fn forecast_jobs(&self, db: &AsyncPgDb, fc: &tables::VisitForecast) -> (Job, Job) {
        let get = async |id: &str| {
            if id.is_empty() {
                return Job::default();
            }
            match store::job(db, id).await {
                Ok(Some(j)) => Job::of(&j),
                _ => Job::default(),
            }
        };
        (get(&fc.chance_job_id).await, get(&fc.amount_job_id).await)
    }

    /// Go's `settleForecast`: the models of a finished teaching put in
    /// use, once every run it needs made one.
    pub(crate) async fn settle(
        &self,
        db: &AsyncPgDb,
        mut fc: tables::VisitForecast,
    ) -> tables::VisitForecast {
        let (c, a) = self.forecast_jobs(db, &fc).await;
        let (need_c, need_a) = needs(&fc);
        if teaching_status(&fc, &c, &a) != store::JOB_SUCCEEDED
            || (need_c && c.model_id.is_empty())
            || (need_a && a.model_id.is_empty())
        {
            return fc;
        }
        if c.model_id == fc.chance_model_id && a.model_id == fc.amount_model_id {
            return fc;
        }
        if let Err(e) = store::set_forecast_models(db, &fc.id, &c.model_id, &a.model_id).await {
            eprintln!(
                "mimir-server-rs: visit forecast {}: set models: {}",
                fc.id, e.message
            );
            return fc;
        }
        fc.chance_model_id = c.model_id;
        fc.amount_model_id = a.model_id;
        self.note_teaching(db, &fc).await;
        fc
    }

    /// Go's `noteTeaching`: the teaching that made the forecast's current
    /// models added to its proof, once.
    async fn note_teaching(&self, db: &AsyncPgDb, fc: &tables::VisitForecast) {
        if fc.chance_model_id.is_empty() {
            return;
        }
        let mut proof = if fc.proof.is_object() {
            fc.proof.clone()
        } else {
            json!({})
        };
        let mut teachings = proof["teachings"].as_array().cloned().unwrap_or_default();
        if teachings
            .iter()
            .any(|t| t["model_id"].as_str() == Some(fc.chance_model_id.as_str()))
        {
            return;
        }
        let (c, a) = self.forecast_jobs(db, fc).await;
        let time = c.ended.unwrap_or_else(Utc::now);
        let examples = fc.findings["examples"].as_i64().unwrap_or(0);
        teachings.push(json!({
            "time": go_time(time),
            "model_id": fc.chance_model_id,
            "chance": c.report.as_ref().map_or(0.0, |r| r.accuracy),
            "baseline": c.report.as_ref().map_or(0.0, |r| r.baseline),
            "amount_mae": a.report.as_ref().map_or(0.0, |r| r.mae),
            "examples": examples,
        }));
        if teachings.len() > MAX_TEACHINGS {
            teachings.drain(..teachings.len() - MAX_TEACHINGS);
        }
        if let Some(o) = proof.as_object_mut() {
            o.insert("teachings".into(), Value::Array(teachings));
        }
        if let Err(e) = store::set_forecast_proof(db, &fc.id, proof).await {
            eprintln!(
                "mimir-server-rs: visit forecast {}: note teaching: {}",
                fc.id, e.message
            );
        }
    }

    /// Go's `visitForecastProto`: the forecast settled first.
    async fn forecast_proto(
        &self,
        db: &AsyncPgDb,
        p: &Principal,
        fc: tables::VisitForecast,
    ) -> pb::VisitForecast {
        let fc = self.settle(db, fc).await;
        let (c, a) = self.forecast_jobs(db, &fc).await;
        let status = if fc.chance_job_id.is_empty() && fc.amount_job_id.is_empty() {
            store::JOB_CANCELLED
        } else {
            teaching_status(&fc, &c, &a)
        };
        let f = &fc.findings;
        let mut out = pb::VisitForecast {
            id: fc.id.clone(),
            name: fc.name.clone(),
            source: "upload".into(),
            source_detail: "uploaded files".into(),
            status: job_status(status),
            ready: ready(&fc),
            question: fc.question.clone(),
            recent_days: i32_of(fc.recent_days),
            longer_days: i32_of(fc.longer_days),
            average_days: i32_of(fc.average_days),
            ahead_days: i32_of(fc.ahead_days),
            chance_job_id: fc.chance_job_id.clone(),
            amount_job_id: fc.amount_job_id.clone(),
            chance_model_id: fc.chance_model_id.clone(),
            amount_model_id: fc.amount_model_id.clone(),
            error: fc.error.clone(),
            created_by: fc.created_by.clone(),
            create_time: Some(timestamp(fc.create_time)),
            teaches: i32_of(fc.teaches),
            repeat_seconds: fc.repeat_seconds,
            history_months: i32_of(fc.history_months),
            findings: Some(findings_proto(f)),
            promos_query: fc.promos_query.clone(),
            promos: jn(f, "Promos") > 0,
            days_off_query: fc.days_off_query.clone(),
            days_off: f.get("DaysOff").is_some_and(|d| !d.is_null()),
            ..pb::VisitForecast::default()
        };
        if !fc.driver.is_empty() {
            out.source = "database".into();
            out.source_detail = self
                .connection_label(db, &fc.connection_id, &fc.driver)
                .await;
        }
        let from_history = from_history(&fc);
        let spec = from_history.then(|| Spec::of(&fc.spec));
        if p.can(DATABASE_QUERY) {
            out.queries = forecast_queries(&fc, spec.as_ref());
            out.connection_id = fc.connection_id.clone();
        }
        if let Some(spec) = &spec {
            out.history = Some(history::spec_proto(spec));
            out.history_findings = Some(history::findings_proto(f, spec));
            out.findings = Some(pb::VisitForecastFindings {
                from: js(f, "From"),
                to: js(f, "To"),
                days: i32_of(jn(f, "Days")),
                customers: i32_of(jn(f, "Entities")),
                problem: js(f, "Problem"),
                examples: jn(f, "examples"),
                bought: jf(f, "happened"),
                ..pb::VisitForecastFindings::default()
            });
        }
        if let Some(r) = &c.report {
            out.chance_score = r.accuracy;
            out.chance_baseline = r.baseline;
        }
        if let Some(r) = &a.report {
            out.amount_mae = r.mae;
            out.amount_baseline_mae = r.base_mae;
        }
        out.taught_time = fc.taught_at.map(timestamp);
        if fc.repeat_seconds > 0 {
            out.next_run_time = fc.next_run.map(timestamp);
        }
        out
    }

    /// Go's `connectionLabel`: the saved connection's name, or the driver.
    async fn connection_label(&self, db: &AsyncPgDb, id: &str, driver: &str) -> String {
        if !id.is_empty() {
            if let Ok(Some(c)) = store::connection(db, id).await {
                if !c.name.is_empty() {
                    return c.name;
                }
            }
        }
        driver.to_owned()
    }

    /// Go's `ListVisitForecasts`.
    async fn list_visit_forecasts(
        &self,
        ctx: Ctx,
        _req: pb::ListVisitForecastsRequest,
    ) -> Result<pb::ListVisitForecastsResponse> {
        let p = caller(&ctx)?;
        let db = self.db().await?;
        let list = store::forecasts(&db, p.team()).await?;
        for fc in &list {
            self.check_dsn(&fc.dsn, &format!("visit_forecasts.dsn:{}", fc.id))?;
        }
        let mut out = pb::ListVisitForecastsResponse::default();
        for fc in list {
            out.forecasts.push(self.forecast_proto(&db, p, fc).await);
        }
        Ok(out)
    }

    /// Go's `GetVisitForecast`.
    async fn get_visit_forecast(
        &self,
        ctx: Ctx,
        req: pb::GetVisitForecastRequest,
    ) -> Result<pb::GetVisitForecastResponse> {
        let p = caller(&ctx)?;
        let db = self.db().await?;
        let fc = self.forecast_for(&db, p, &req.id).await?;
        Ok(pb::GetVisitForecastResponse {
            forecast: Some(self.forecast_proto(&db, p, fc).await),
        })
    }

    /// Go's `SetVisitForecastRepeat`.
    async fn set_visit_forecast_repeat(
        &self,
        ctx: Ctx,
        req: pb::SetVisitForecastRepeatRequest,
    ) -> Result<pb::SetVisitForecastRepeatResponse> {
        let p = caller(&ctx)?;
        let db = self.db().await?;
        let fc = self.forecast_for(&db, p, &req.id).await?;
        let seconds = req.repeat_seconds;
        if seconds != 0 {
            if fc.driver.is_empty() {
                return Err(invalid(
                    "Uploaded files don't change, so they can't be taught again on a schedule. Read the orders from a database to keep learning.",
                ));
            }
            if !(3600..=90 * 24 * 3600).contains(&seconds) {
                return Err(invalid(
                    "Keep learning every hour at most often, and at least every 90 days.",
                ));
            }
        }
        if !store::set_forecast_repeat(&db, &fc.id, seconds).await? {
            return Err(internal("set visit forecast repeat", "not found"));
        }
        let words = if seconds == 0 {
            "taught only when asked".to_owned()
        } else {
            format!("taught again every {}", go_duration(seconds))
        };
        self.record
            .audit(p, "visit_forecast.repeat", &fc.name, &words)
            .await;
        let Some(fc) = store::forecast(&db, &fc.id).await? else {
            return Err(internal("get visit forecast", "gone"));
        };
        self.check_dsn(&fc.dsn, &format!("visit_forecasts.dsn:{}", fc.id))?;
        Ok(pb::SetVisitForecastRepeatResponse {
            forecast: Some(self.forecast_proto(&db, p, fc).await),
        })
    }

    /// Go's `DeleteVisitForecast`, for a forecast that taught no models:
    /// one that did goes to the Go server, which deletes its models and
    /// forgets them where it keeps them loaded.
    async fn delete_visit_forecast(
        &self,
        ctx: Ctx,
        req: pb::DeleteVisitForecastRequest,
    ) -> Result<pb::DeleteVisitForecastResponse> {
        let p = caller(&ctx)?;
        let db = self.db().await?;
        let fc = self.forecast_for(&db, p, &req.id).await?;
        let (c, a) = self.forecast_jobs(&db, &fc).await;
        let models = [
            &fc.chance_model_id,
            &fc.amount_model_id,
            &c.model_id,
            &a.model_id,
        ];
        if models.iter().any(|m| !m.is_empty()) {
            return Err(pass_to_go(
                &ctx,
                "Deleting a forecast with models isn't served here yet.",
            ));
        }
        if !store::delete_forecast(&db, &self.data, &fc.id).await? {
            return Err(no_forecast());
        }
        self.record
            .audit(p, "visit_forecast.deleted", &fc.name, "")
            .await;
        Ok(pb::DeleteVisitForecastResponse::default())
    }
}

/// A training run as a forecast reads it. Go's `store.Job`, the parts used.
#[derive(Clone, Debug, Default)]
struct Job {
    id: String,
    status: i32,
    model_id: String,
    ended: Option<DateTime<Utc>>,
    report: Option<Report>,
}

/// Go's `store.Report`, the scores a forecast shows.
#[derive(Clone, Debug, Default)]
struct Report {
    accuracy: f64,
    baseline: f64,
    mae: f64,
    base_mae: f64,
}

impl Job {
    fn of(j: &tables::TrainingJob) -> Job {
        let r = &j.report;
        // Go's `reportOf`: none without a kind.
        let report = r["kind"]
            .as_str()
            .is_some_and(|k| !k.is_empty())
            .then(|| Report {
                accuracy: jf(r, "accuracy"),
                baseline: jf(r, "baseline"),
                mae: jf(r, "mae"),
                base_mae: jf(r, "base_mae"),
            });
        Job {
            id: j.id.clone(),
            status: j.status,
            model_id: j.model_id.clone(),
            ended: j.end_time,
            report,
        }
    }
}

/// Go's `VisitForecast.Needs`: whether it teaches the chance model, and
/// the amount one.
fn needs(fc: &tables::VisitForecast) -> (bool, bool) {
    (fc.question != "amount", fc.question != "chance")
}

/// Go's `VisitForecast.Ready`.
pub(crate) fn ready(fc: &tables::VisitForecast) -> bool {
    let (c, a) = needs(fc);
    (!c || !fc.chance_model_id.is_empty()) && (!a || !fc.amount_model_id.is_empty())
}

/// Go's `VisitForecast.FromHistory`: a spec longer than "{}" as kept.
pub(crate) fn from_history(fc: &tables::VisitForecast) -> bool {
    match &fc.spec {
        Value::Object(o) => !o.is_empty(),
        Value::Array(a) => !a.is_empty(),
        other => other.to_string().len() > 2,
    }
}

/// Go's `teachingStatus`.
fn teaching_status(fc: &tables::VisitForecast, c: &Job, a: &Job) -> i32 {
    let (need_c, need_a) = needs(fc);
    let (c, a) = match (need_c, need_a) {
        (_, false) => (c, c),
        (false, _) => (a, a),
        _ => (c, a),
    };
    if c.id.is_empty() || a.id.is_empty() {
        return store::JOB_FAILED; // a run was deleted
    }
    let any = |s: i32| c.status == s || a.status == s;
    if any(store::JOB_FAILED) {
        store::JOB_FAILED
    } else if any(store::JOB_CANCELLED) {
        store::JOB_CANCELLED
    } else if any(store::JOB_RUNNING) {
        store::JOB_RUNNING
    } else if any(store::JOB_QUEUED) {
        store::JOB_QUEUED
    } else {
        store::JOB_SUCCEEDED
    }
}

/// Go's `forecastQueries`: the queries the forecast reads its tables by.
fn forecast_queries(fc: &tables::VisitForecast, spec: Option<&Spec>) -> Vec<pb::ForecastQuery> {
    if fc.driver.is_empty() {
        return Vec::new();
    }
    let q = |table: &str, query: &str, columns: &[&str]| pb::ForecastQuery {
        table: table.into(),
        query: query.into(),
        columns: columns.iter().map(|c| (*c).to_owned()).collect(),
        ..pb::ForecastQuery::default()
    };
    if let Some(spec) = spec {
        let mut out = Vec::new();
        for (i, l) in spec.logs.iter().enumerate() {
            if !l.query.is_empty() {
                out.push(pb::ForecastQuery {
                    table: "log".into(),
                    log: i32::try_from(i).unwrap_or(0),
                    name: l.name.clone(),
                    query: l.query.clone(),
                    columns: spec.read_columns(i as i64),
                });
            }
        }
        if let Some(d) = &spec.details {
            if !d.query.is_empty() {
                out.push(pb::ForecastQuery {
                    table: "details".into(),
                    query: d.query.clone(),
                    columns: spec.read_columns(-1),
                    ..pb::ForecastQuery::default()
                });
            }
        }
        return out;
    }
    [
        q(
            "orders",
            &fc.orders_query,
            &["customer_id", "order_date", "amount"],
        ),
        q("visits", &fc.visits_query, &["customer_id", "visit_date"]),
        q(
            "promos",
            &fc.promos_query,
            &["promo", "start_date", "end_date"],
        ),
        q("days_off", &fc.days_off_query, &["date"]),
    ]
    .into_iter()
    .filter(|x| !x.query.is_empty())
    .collect()
}

/// The findings of an order forecast as kept (Go's `forecastFindings`).
fn findings_proto(f: &Value) -> pb::VisitForecastFindings {
    let mut out = pb::VisitForecastFindings {
        from: js(f, "From"),
        to: js(f, "To"),
        days: i32_of(jn(f, "Days")),
        customers: i32_of(jn(f, "Customers")),
        orders: i32_of(jn(f, "Orders")),
        visits: i32_of(jn(f, "Visits")),
        skipped: i32_of(jn(f, "Skipped")),
        order_delay_days: i32_of(jn(f, "OrderDelay")),
        same_day: jf(f, "SameDay"),
        visited: jf(f, "Visited"),
        median_gap_days: jf(f, "MedianGap"),
        growing: i32_of(jn(f, "Growing")),
        dropping: i32_of(jn(f, "Dropping")),
        stopped: i32_of(jn(f, "Stopped")),
        problem: js(f, "Problem"),
        examples: jn(f, "examples"),
        bought: jf(f, "bought"),
        products: i32_of(jn(f, "Products")),
        seasonal: i32_of(jn(f, "Seasonal")),
        kinds: i32_of(jn(f, "Kinds")),
        kind_column: js(f, "KindColumn"),
        kind_ignored: f["KindIgnored"].as_bool().unwrap_or(false),
        promo_names: i32_of(jn(f, "PromoNames")),
        promo_list: i32_of(jn(f, "Promos")),
        promos_soon: i32_of(jn(f, "PromosSoon")),
        promo_lift: jf(f, "PromoLift"),
        ..pb::VisitForecastFindings::default()
    };
    let sm = &f["Sampled"];
    if sm.is_object() {
        out.sample_seen = jn(sm, "Seen");
        out.sample_kept = jn(sm, "Kept");
        out.sample_from = js(sm, "From");
        out.sample_capped = sm["Capped"].as_bool().unwrap_or(false);
    }
    let d = &f["DaysOff"];
    if d.is_object() {
        out.days_off = i32_of(jn(d, "Days"));
        out.leave_days = i32_of(jn(d, "Leave"));
        out.days_off_soon = i32_of(jn(d, "SoonCount"));
        out.days_off_soon_dates = jstrs(&d["Soon"]);
        out.day_off_name = js(d, "Name");
        out.day_off_before = jf(d, "Before");
        out.day_off_after = jf(d, "After");
        out.days_off_coming = d["Coming"]
            .as_array()
            .map(|a| {
                a.iter()
                    .map(|c| {
                        let (start, end) = (jn(c, "Start"), jn(c, "End"));
                        pb::DayOff {
                            date: example::date(start),
                            end_date: if end != start {
                                example::date(end)
                            } else {
                                String::new()
                            },
                            salesperson_id: js(c, "Salesperson"),
                            name: js(c, "Name"),
                        }
                    })
                    .collect()
            })
            .unwrap_or_default();
    }
    out
}

/// A plan's schedule: Go's `VisitSchedule`.
#[derive(Clone, Debug, PartialEq)]
pub struct Schedule {
    pub at_minute: i64,
    pub weekdays: Vec<i64>,
}

/// Go's `scheduleOf`: none for "{}".
fn schedule_of(v: &Value) -> Option<Schedule> {
    let o = v.as_object()?;
    if o.is_empty() {
        return None;
    }
    Some(Schedule {
        at_minute: jn(v, "at_minute"),
        weekdays: v["weekdays"]
            .as_array()
            .map(|a| a.iter().filter_map(Value::as_i64).collect())
            .unwrap_or_default(),
    })
}

/// Go's `planRepeat`: every seconds, or on a schedule (which wins, kept
/// with a day as its seconds); neither makes the plan once.
fn plan_repeat(
    plan: &tables::VisitPlan,
    mut seconds: i64,
    msg: Option<&pb::PlanSchedule>,
) -> Result<(i64, Option<Schedule>)> {
    let mut sched = None;
    if let Some(m) = msg {
        if m.at_minute < 0 || m.at_minute >= 24 * 60 {
            return Err(invalid("Pick a time of day from 00:00 to 23:59."));
        }
        let mut days: Vec<i64> = Vec::new();
        for &d in &m.weekdays {
            if !(0..=6).contains(&d) {
                return Err(invalid("Weekdays are 0 (Sunday) to 6 (Saturday)."));
            }
            if !days.contains(&i64::from(d)) {
                days.push(i64::from(d));
            }
        }
        days.sort_unstable();
        if days.len() == 7 {
            days.clear();
        }
        sched = Some(Schedule {
            at_minute: i64::from(m.at_minute),
            weekdays: days,
        });
        seconds = 86400;
    }
    if seconds == 0 {
        return Ok((0, None));
    }
    if plan.customers_query.is_empty() {
        return Err(invalid(
            "Only a plan whose customers come from a database can be made again on a schedule; an upload or a dataset stays the same.",
        ));
    }
    if !(MIN_PLAN_REPEAT..=MAX_PLAN_REPEAT).contains(&seconds) {
        return Err(invalid(
            "Plan again every hour at most often, and at least every 30 days.",
        ));
    }
    if !js(&plan.settings, "start_date").is_empty() {
        return Err(invalid(
            "A plan made again on a schedule starts on the day it is made; leave the start date empty.",
        ));
    }
    Ok((seconds, sched))
}

/// Go's `NextVisitRun` for a schedule in a zone `off` seconds east of
/// UTC: the next scheduled time after `after`.
fn next_visit_run(sc: &Schedule, off: i64, after: DateTime<Utc>) -> DateTime<Utc> {
    let local = (after + Duration::seconds(off)).naive_utc();
    let day = local.date();
    let at = NaiveTime::from_num_seconds_from_midnight_opt(
        u32::try_from(sc.at_minute.clamp(0, 24 * 60 - 1) * 60).unwrap_or(0),
        0,
    )
    .unwrap_or_default();
    for i in 0..15 {
        let d = day + Duration::days(i);
        let when = d.and_time(at).and_utc() - Duration::seconds(off);
        if when <= after {
            continue;
        }
        let weekday = i64::from(d.weekday().num_days_from_sunday());
        if sc.weekdays.is_empty() || sc.weekdays.contains(&weekday) {
            return when;
        }
    }
    after + Duration::hours(24)
}

/// Go's `scheduleText`: "06:00 on Mon, Tue".
fn schedule_text(sc: &Schedule) -> String {
    let at = format!("{:02}:{:02}", sc.at_minute / 60, sc.at_minute % 60);
    if sc.weekdays.is_empty() {
        return format!("{at} every day");
    }
    let names = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    let days: Vec<&str> = sc
        .weekdays
        .iter()
        .filter_map(|&d| usize::try_from(d).ok().and_then(|d| names.get(d).copied()))
        .collect();
    format!("{at} on {}", days.join(", "))
}

/// Go's `time.Duration.String` for whole seconds: "1h0m0s", "1m30s".
fn go_duration(seconds: i64) -> String {
    let neg = if seconds < 0 { "-" } else { "" };
    let s = seconds.unsigned_abs();
    let (h, m, sec) = (s / 3600, s / 60 % 60, s % 60);
    if s == 0 {
        "0s".to_owned()
    } else if h > 0 {
        format!("{neg}{h}h{m}m{sec}s")
    } else if m > 0 {
        format!("{neg}{m}m{sec}s")
    } else {
        format!("{neg}{sec}s")
    }
}

/// A time as Go's encoding/json writes it (RFC 3339 with the nanoseconds
/// it has, trailing zeros cut), in UTC.
fn go_time(t: DateTime<Utc>) -> String {
    let base = t.format("%Y-%m-%dT%H:%M:%S").to_string();
    let nanos = t.timestamp_subsec_nanos();
    if nanos == 0 {
        return format!("{base}Z");
    }
    let frac = format!("{nanos:09}");
    format!("{base}.{}Z", frac.trim_end_matches('0'))
}

/// Go's `planSource`: where a plan's customers come from, in words.
fn plan_source(plan: &tables::VisitPlan, dataset: &str) -> String {
    if !plan.customers_query.is_empty() {
        return format!("{}: {}", plan.driver, plan.customers_query);
    }
    if !plan.dataset_id.is_empty() {
        if dataset.is_empty() {
            return "a deleted dataset".into();
        }
        return dataset.to_owned();
    }
    "an uploaded file".into()
}

fn job_status(s: i32) -> pb::JobStatus {
    match s {
        1 => pb::JobStatus::Queued,
        2 => pb::JobStatus::Running,
        3 => pb::JobStatus::Succeeded,
        4 => pb::JobStatus::Failed,
        5 => pb::JobStatus::Cancelled,
        _ => pb::JobStatus::Unspecified,
    }
}

/// Go's `daysOffProto` of a list of `PlanDayOff` as kept.
fn days_off_proto(v: &Value) -> Vec<pb::DayOff> {
    v.as_array()
        .map(|a| {
            a.iter()
                .map(|d| pb::DayOff {
                    date: js(d, "date"),
                    end_date: js(d, "end"),
                    salesperson_id: js(d, "salesperson"),
                    name: js(d, "name"),
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Go's `visitPlanProto` function.
fn plan_proto(plan: &tables::VisitPlan, model_name: &str, source_detail: String) -> pb::VisitPlan {
    let set = &plan.settings;
    let mut out = pb::VisitPlan {
        id: plan.id.clone(),
        name: plan.name.clone(),
        model_id: plan.model_id.clone(),
        model_name: model_name.to_owned(),
        source_detail,
        status: job_status(plan.status),
        error: plan.error.clone(),
        stage: plan.stage.clone(),
        done: plan.done,
        total: plan.total,
        days: i32_of(jn(set, "days")),
        skip_visited_days: i32_of(jn(set, "skip_visited_days")),
        time_zone: js(set, "time_zone"),
        start_date: plan.start_date.clone(),
        end_date: plan.end_date.clone(),
        customers: plan.customers,
        left_out: plan.left_out,
        unassigned: plan.unassigned,
        unplaced: plan.unplaced,
        failed: plan.failed,
        salespeople: plan.salespeople,
        visits: plan.visits,
        km: plan.km,
        covered: plan.covered,
        need_look: plan.need_look,
        warnings: plan.warnings.clone(),
        created_by: plan.created_by.clone(),
        create_time: Some(timestamp(plan.create_time)),
        repeat_seconds: plan.repeat_seconds,
        runs: i32_of(plan.runs),
        use_customer_columns: jb(set, "use_customer_columns"),
        solution_id: js(set, "solution_id"),
        solution_column: js(set, "solution_column"),
        offer_scope: js(set, "offer_scope"),
        offer_km: jf(set, "offer_km"),
        offer_branch: js(set, "offer_branch"),
        offer_same_kind: jb(set, "offer_same_kind"),
        days_off_from: js(set, "days_off_from"),
        days_off_query: js(set, "days_off_query"),
        days_off: days_off_proto(&plan.days_off),
        work_days: i32_of(plan.work_days),
        skip_weekdays: set["skip_weekdays"]
            .as_array()
            .map(|a| a.iter().map(|d| i32_of(d.as_i64().unwrap_or(0))).collect())
            .unwrap_or_default(),
        areas: plan
            .areas
            .as_array()
            .map(|a| {
                a.iter()
                    .map(|x| pb::AreaCount {
                        area: js(x, "area"),
                        salespeople: i32_of(jn(x, "salespeople")),
                    })
                    .collect()
            })
            .unwrap_or_default(),
        start_time: plan.start_time.map(timestamp),
        end_time: plan.end_time.map(timestamp),
        ..pb::VisitPlan::default()
    };
    out.source = if !plan.customers_query.is_empty() {
        "database"
    } else if !plan.dataset_id.is_empty() {
        "dataset"
    } else {
        "upload"
    }
    .into();
    out.salespeople_source = if !plan.salespeople_query.is_empty() {
        "database"
    } else if jb(set, "salespeople_upload") {
        "upload"
    } else {
        "list"
    }
    .into();
    if plan.repeat_seconds > 0 {
        if let Some(sc) = schedule_of(&plan.schedule) {
            out.schedule = Some(pb::PlanSchedule {
                at_minute: i32_of(sc.at_minute),
                weekdays: sc.weekdays.iter().map(|&d| i32_of(d)).collect(),
            });
        }
        out.next_run_time = plan.next_run.map(timestamp);
    }
    out
}

/// Go's `planSalespersonProto`, from the row's own columns.
fn person_proto(sp: &tables::VisitPlanSalesperson) -> pb::PlanSalesperson {
    pb::PlanSalesperson {
        id: sp.salesperson_id.clone(),
        name: sp.name.clone(),
        area: sp.area.clone(),
        customers: i32_of(sp.customers),
        visits: i32_of(sp.visits),
        km: sp.km,
        covered: sp.covered,
        likely_left: i32_of(sp.likely_left),
        problem: sp.problem.clone(),
        work_days: i32_of(sp.work_days),
        days_off: days_off_proto(&sp.days_off),
    }
}

/// Go's `plannedCustomer`: a `PlanStop` as kept, its reason worded in
/// lang (a plan made before reasons had parts keeps its English one).
fn planned_customer(c: &Value, lang: &str) -> pb::PlannedCustomer {
    let reason_parts = reasons::parts_from_json(&c["reason_parts"]);
    let offer_parts = reasons::parts_from_json(&c["offer_parts"]);
    let priority = jf(c, "priority");
    let value = jf(c, "value");
    pb::PlannedCustomer {
        id: js(c, "id"),
        name: js(c, "name"),
        latitude: jf(c, "lat"),
        longitude: jf(c, "lon"),
        chance: priority,
        must_visit: jb(c, "must"),
        order_value: value,
        expected_sales: (priority * value).round(),
        reason: if reason_parts.is_empty() {
            js(c, "reason")
        } else {
            reasons::word(lang, &reason_parts)
        },
        trend_pct: jf(c, "trend"),
        likely_day: i32_of(jn(c, "likely_day")),
        suggest_products: jstrs(&c["suggest"]),
        suggest_promos: jstrs(&c["suggest_promos"]),
        kind: js(c, "kind"),
        suggestions: c["suggestions"]
            .as_array()
            .map(|a| {
                a.iter()
                    .map(|g| pb::Suggestion {
                        item: js(g, "item"),
                        promo: jb(g, "promo"),
                        buyers: i32_of(jn(g, "buyers")),
                        peers: i32_of(jn(g, "peers")),
                    })
                    .collect()
            })
            .unwrap_or_default(),
        reason_parts: reason_parts.iter().map(part_proto).collect(),
        offer_parts: offer_parts.iter().map(part_proto).collect(),
    }
}

fn part_proto(p: &Part) -> pb::ReasonPart {
    pb::ReasonPart {
        code: p.code.clone(),
        values: p.values.clone(),
        items: p.items.iter().map(part_proto).collect(),
        parts: p
            .parts
            .iter()
            .map(|(k, q)| (k.clone(), part_proto(q)))
            .collect(),
    }
}

/// Go's `salespersonPlanProto`: their days and the likely customers left
/// over, from the row's detail. A detail that isn't an object reads as no
/// days, as in Go.
fn salesperson_plan_proto(sp: &tables::VisitPlanSalesperson, lang: &str) -> pb::SalespersonPlan {
    let empty = json!({});
    let d = if sp.detail.is_object() {
        &sp.detail
    } else {
        &empty
    };
    pb::SalespersonPlan {
        salesperson: Some(person_proto(sp)),
        start_latitude: jf(d, "lat"),
        start_longitude: jf(d, "lon"),
        day_start_minute: i32_of(jn(d, "start")),
        day_end_minute: i32_of(jn(d, "end")),
        monthly_target: jf(d, "target"),
        sold_this_month: jf(d, "sold"),
        behind_target: jb(d, "behind"),
        days: d["days"]
            .as_array()
            .map(|days| {
                days.iter()
                    .map(|day| pb::PlanDay {
                        day: i32_of(jn(day, "day")),
                        date: js(day, "date"),
                        km: jf(day, "km"),
                        end_minute: i32_of(jn(day, "end")),
                        visits: day["visits"]
                            .as_array()
                            .map(|vs| {
                                vs.iter()
                                    .map(|v| pb::DayVisit {
                                        customer: Some(planned_customer(v, lang)),
                                        arrive_minute: i32_of(jn(v, "arrive")),
                                        leave_minute: i32_of(jn(v, "leave")),
                                        km_from_previous: jf(v, "km"),
                                    })
                                    .collect()
                            })
                            .unwrap_or_default(),
                    })
                    .collect()
            })
            .unwrap_or_default(),
        likely_left: d["left"]
            .as_array()
            .map(|a| a.iter().map(|c| planned_customer(c, lang)).collect())
            .unwrap_or_default(),
    }
}

fn js(v: &Value, k: &str) -> String {
    v[k].as_str().unwrap_or("").to_owned()
}

fn jn(v: &Value, k: &str) -> i64 {
    match &v[k] {
        Value::Number(n) => n
            .as_i64()
            .or_else(|| n.as_f64().map(|f| f as i64))
            .unwrap_or(0),
        _ => 0,
    }
}

fn jf(v: &Value, k: &str) -> f64 {
    v[k].as_f64().unwrap_or(0.0)
}

fn jb(v: &Value, k: &str) -> bool {
    v[k].as_bool().unwrap_or(false)
}

fn jstrs(v: &Value) -> Vec<String> {
    v.as_array()
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

/// Go's `int32(n)`: the low 32 bits.
fn i32_of(n: i64) -> i32 {
    n as i32
}

/// The paths of the methods served, for the front.
pub fn paths(svc: &grpcx::Service<VisitService>) -> Vec<String> {
    svc.methods()
        .into_iter()
        .map(|m| format!("/{}/{m}", VisitService::NAME))
        .collect()
}

/// The methods served here for some requests only (see
/// [`crate::front::Front::partly`]).
pub fn partly() -> Vec<String> {
    [
        "SetVisitPlanRepeat",
        "DeleteVisitForecast",
        "GetVisitPlanResults",
        "GetVisitPlanExample",
        "GetForecastCustomer",
        "PeekHistory",
        "CheckHistory",
    ]
    .iter()
    .map(|m| format!("/{}/{m}", VisitService::NAME))
    .collect()
}

fn endpoint<Req, Resp, F>(s: &Rc<Visits>, f: F) -> Endpoint<Req, Resp>
where
    Req: 'static,
    Resp: 'static,
    F: AsyncFn(&Visits, Ctx, Req) -> Result<Resp> + 'static,
{
    let s = s.clone();
    let f = Rc::new(f);
    Endpoint::new(async move |ctx: Ctx, req: Req| f(&s, ctx, req).await)
}

pub(super) fn caller(ctx: &Ctx) -> Result<&Principal> {
    auth::principal(ctx).ok_or_else(|| Error::new(Code::UNAUTHORIZED, "Sign in to continue."))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;

    fn at(s: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(s).unwrap().with_timezone(&Utc)
    }

    #[test]
    fn schedules_as_go_does() {
        let daily = Schedule {
            at_minute: 6 * 60,
            weekdays: vec![],
        };
        // 2026-12-28 is a Monday. 06:00 in Jakarta (UTC+7) is 23:00 UTC
        // the day before.
        let after = at("2026-12-28T10:00:00Z");
        assert_eq!(
            next_visit_run(&daily, 7 * 3600, after),
            at("2026-12-28T23:00:00Z")
        );
        assert_eq!(next_visit_run(&daily, 0, after), at("2026-12-29T06:00:00Z"));
        let fridays = Schedule {
            at_minute: 6 * 60,
            weekdays: vec![5],
        };
        assert_eq!(
            next_visit_run(&fridays, 0, after),
            at("2027-01-01T06:00:00Z")
        );
        assert_eq!(schedule_text(&daily), "06:00 every day");
        assert_eq!(
            schedule_text(&Schedule {
                at_minute: 61,
                weekdays: vec![1, 2]
            }),
            "01:01 on Mon, Tue"
        );
    }

    #[test]
    fn words_durations_and_times_as_go_does() {
        assert_eq!(go_duration(3600), "1h0m0s");
        assert_eq!(go_duration(86400), "24h0m0s");
        assert_eq!(go_duration(5400), "1h30m0s");
        assert_eq!(go_duration(90), "1m30s");
        assert_eq!(go_duration(7 * 86400), "168h0m0s");
        assert_eq!(go_time(at("2026-12-28T10:00:00Z")), "2026-12-28T10:00:00Z");
        assert_eq!(
            go_time(at("2026-12-28T10:00:00.120Z")),
            "2026-12-28T10:00:00.12Z"
        );
        assert_eq!(example::date(0), "1970-01-01");
        assert_eq!(example::date(20815), "2026-12-28");
    }
}
