// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The `VisitService` calls that ask for a plan, as internal/api's
//! visitplans.go and visitplan_daysoff.go answer them:
//! `SimulateVisitPlan`, `CreateVisitPlan`, `RunVisitPlan`,
//! `CancelVisitPlan` and the example for a model.
//!
//! A plan ranked by the customers' own columns is made here whole. One
//! ranked by a model, a forecast or a solution needs a partner that asks
//! it, and a plan put in the queue needs the loop that makes it to run on
//! this server ([`super::partners::Partners`]); without them the Go server
//! answers.

use kakarot::{Code, Ctx, Error, Result};
use mimir_api::mimir::v1 as pb;
use mimir_data::schema::{self, Column};
use mimir_store as tables;
use mimir_visits::plan::{
    about_visits, check_header, check_salespeople, count_rows, date_only, plan_dates,
    read_salespeople, Outcome, Person, Settings, Table, FROM_FORECAST, FROM_QUERY, FROM_UPLOAD,
    MAX_CUSTOMERS, MAX_DAYS, MAX_SALESPEOPLE,
};
use stormbreaker::driver::postgres::AsyncPgDb;

use super::making::{ranker, reader, Halt, Making, Progress, Ready};
use super::offers::{MAX_KM, SCOPE_BRANCH, SCOPE_NEAR};
use super::partners::Fallback;
use super::reading::{all_utf8, only_admins, write_csv, MAX_CSV_BYTES, NOT_UTF8};
use super::records::capital;
use super::service::{
    caller, i32_of, invalid, person_plan_proto, plan_proto, plan_repeat, schedule_json, Visits,
};
use super::{example, forecast, plan_store, store};
use crate::accounts::service::{actor, clean_name, valid_id};
use crate::accounts::store::new_id;
use crate::auth::{failed_precondition, internal, Principal, DATABASE_QUERY};
use crate::datasets::fixes;
use crate::files;
use crate::front::pass_to_go;
use crate::scorings::models;
use crate::settings::daysoff::MAX_DAYS_OFF;
use crate::solutions;
use crate::solutions::store::Solution;

/// The most a plan made while someone waits reads: Go's
/// `maxSimulateCustomers` and `maxSimulateSalespeople`.
const SIMULATE_CUSTOMERS: usize = 20_000;
const SIMULATE_SALESPEOPLE: usize = 100;
/// The longest branch name Offer too compares with, in bytes.
const MAX_BRANCH: usize = 100;
/// Go's `store.DatasetTable`.
const DATASET_TABLE: i32 = pb::DatasetKind::Table as i32;

/// A plan's rows as asked for, fetched and checked. Go's `planSources`.
struct Sources {
    /// The plan's row so far: its model and where its customers come from,
    /// the connection string not sealed yet.
    plan: tables::VisitPlan,
    making: Making,
    /// The salespeople's table to keep for a run, when they came as one.
    keep_salespeople: Option<Vec<u8>>,
    /// Where the customers come from, in words.
    source: String,
}

/// The settings of a request that need nothing read, checked in Go's
/// order.
fn settings_of(msg: &pb::VisitPlanSettings) -> Result<Settings> {
    let mut set = Settings {
        days: i64::from(msg.days),
        start_date: msg.start_date.trim().to_owned(),
        time_zone: msg.time_zone.trim().to_owned(),
        skip_visited_days: i64::from(msg.skip_visited_days),
        speed_kmh: msg.speed_kmh,
        road_factor: msg.road_factor,
        visit_minutes: i64::from(msg.visit_minutes),
        use_customer_columns: msg.use_customer_columns,
        offer_scope: msg.offer_scope.trim().to_owned(),
        offer_km: msg.offer_km,
        offer_branch: msg.offer_branch.trim().to_owned(),
        offer_same_kind: msg.offer_same_kind,
        ..Settings::default()
    };
    if !["", SCOPE_NEAR, SCOPE_BRANCH].contains(&set.offer_scope.as_str()) {
        return Err(invalid(
            "Compare Offer too with everyone, the customers nearby, or a branch.",
        ));
    }
    if set.offer_km != 0.0 && !(1.0..=MAX_KM).contains(&set.offer_km) {
        return Err(invalid(format!(
            "Look 1 to {MAX_KM} km around each customer."
        )));
    }
    if set.offer_branch.len() > MAX_BRANCH {
        return Err(invalid("That branch name is too long."));
    }
    if !(1..=MAX_DAYS).contains(&set.days) {
        return Err(invalid(format!("Plan 1 to {MAX_DAYS} days ahead.")));
    }
    if !(0..=90).contains(&set.skip_visited_days) {
        return Err(invalid(
            "Leave out customers visited in the last 0 to 90 days.",
        ));
    }
    if !(0..=12 * 60).contains(&set.visit_minutes) {
        return Err(invalid("A visit takes 0 to 720 minutes."));
    }
    if set.speed_kmh != 0.0 && !(set.speed_kmh > 0.0 && set.speed_kmh <= 200.0) {
        return Err(invalid("Use a speed above 0 and up to 200 km/h."));
    }
    if set.road_factor != 0.0 && !(1.0..=3.0).contains(&set.road_factor) {
        return Err(invalid("Use a road factor from 1 to 3."));
    }
    for &d in &msg.skip_weekdays {
        if !(0..=6).contains(&d) {
            return Err(invalid("Weekdays to skip are 0 (Sunday) to 6 (Saturday)."));
        }
        if !set.skip_weekdays.contains(&i64::from(d)) {
            set.skip_weekdays.push(i64::from(d));
        }
    }
    set.skip_weekdays.sort_unstable();
    Ok(set)
}

/// A salesperson as a request has them.
fn person_of(sp: &pb::Salesperson) -> Person {
    Person {
        id: sp.id.trim().to_owned(),
        name: sp.name.trim().to_owned(),
        area: sp.area.trim().to_owned(),
        lat: sp.start_latitude,
        lon: sp.start_longitude,
        start: i64::from(sp.day_start_minute),
        end: i64::from(sp.day_end_minute),
        max_visits: i64::from(sp.max_visits),
        target: forecast::go_max(sp.monthly_target, 0.0),
        sold: sp.sold_this_month,
    }
}

/// The start of a CSV, up to `n` lines. Go's `firstLines`.
fn first_lines(b: &[u8], n: usize) -> &[u8] {
    let end = b
        .iter()
        .enumerate()
        .filter(|(_, c)| **c == b'\n')
        .nth(n.saturating_sub(1))
        .map_or(b.len(), |(i, _)| i + 1);
    b.get(..end).unwrap_or(b)
}

/// A name in lowercase letters, digits and dashes, for a file name. Go's
/// `fileSafe`.
fn file_safe(name: &str) -> String {
    let mut out = String::new();
    let mut dash = false;
    for c in forecast::go_lower(name).chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            out.push(c);
            dash = false;
        } else if !dash && !out.is_empty() {
            out.push('-');
            dash = true;
        }
    }
    let out = out.strip_suffix('-').unwrap_or(&out);
    if out.is_empty() { "model" } else { out }.to_owned()
}

/// A day as Go's "Mon 2 Jan 2006" writes it.
fn long_date(day: i64) -> String {
    chrono::DateTime::from_timestamp(day.saturating_mul(86400), 0)
        .map(|t| t.format("%a %-d %b %Y").to_string())
        .unwrap_or_default()
}

/// What a plan is called when no one named it.
fn plan_name(set: &Settings, repeats: bool) -> String {
    if let Some(d) = date_only(&set.start_date) {
        return format!("Visits from {}", long_date(d));
    }
    if set.start_date.is_empty() && repeats {
        return format!("Visits, next {} days", set.days);
    }
    format!("Visits for {} days", set.days)
}

/// What went wrong making a plan someone waits for.
fn answer(h: Halt) -> Error {
    match h {
        Halt::Failed(why) => invalid(why),
        Halt::Stopped => Error::new(Code::CANCELED, "The plan was stopped."),
        Halt::Broke(e) => e,
    }
}

/// Whether a request ranks the customers by something this server asks a
/// partner about.
fn asks_model(msg: &pb::VisitPlanSettings) -> bool {
    !msg.model_id.is_empty() || !msg.forecast_id.is_empty()
}

impl Visits {
    /// Go's `pickedPlanModel`: a model someone picked to rank a plan's
    /// customers can rank them, and is about visiting customers. A sales
    /// forecast's own models are picked through the forecast, which reads
    /// its amount model's answer as money, not days.
    async fn picked_model(&self, db: &AsyncPgDb, m: &tables::MlModel) -> Result<()> {
        let customs = crate::datasets::store::customs(db).await?;
        ranker(m, &customs).map_err(invalid)?;
        if !about_visits(&models::columns(m)) {
            return Err(invalid(format!("{} isn't about visiting customers, so it can't rank them for a visit plan. Pick a model made from the Who to visit next, Days until the next order or Chance they order within N days template, or plan without a model from the priority column.", m.name)));
        }
        let team = m.team_id.as_deref().unwrap_or("");
        for f in store::forecasts(db, team).await? {
            if m.id != f.chance_model_id && m.id != f.amount_model_id {
                continue;
            }
            return Err(invalid(if f.question.is_empty() {
                format!(
                    "{} was taught by the sales forecast {}; pick that forecast instead.",
                    m.name, f.name
                )
            } else {
                format!("{} learns from orders and is asked by customer_id; ask it in a solution, and rank the plan by the solution.", m.name)
            }));
        }
        Ok(())
    }

    /// What ranks a plan's customers, as a request asks: a forecast, a
    /// solution or a model, or none of them.
    async fn ranked_by(
        &self,
        ctx: &Ctx,
        p: &Principal,
        msg: &pb::VisitPlanSettings,
        src: &mut Sources,
    ) -> Result<()> {
        let db = self.db().await?;
        let set = &mut src.making.settings;
        if !msg.forecast_id.is_empty() {
            if !msg.model_id.is_empty() {
                return Err(invalid("Rank by a model or by a forecast, not both."));
            }
            let fc = self.forecast_for(&db, p, &msg.forecast_id).await?;
            if !fc.question.is_empty() {
                return Err(invalid(format!("{} is one model taught from orders, not an order forecast. Ask it in a solution, and rank by the solution.", fc.name)));
            }
            set.forecast_id = fc.id.clone();
            let ready = self.ready(Fallback::Go(ctx), &db, fc).await?;
            src.making.forecast =
                Some(ready.map_err(|why| Error::new(failed_precondition(), why))?);
        }
        if !msg.solution_id.is_empty() {
            if !msg.model_id.is_empty() || !msg.forecast_id.is_empty() {
                return Err(invalid(
                    "Rank by a model, a forecast or a solution: just one.",
                ));
            }
            let sol = self.solution_for(&db, p, &msg.solution_id).await?;
            set.solution_id = sol.row.id.clone();
            set.solution_column = msg.solution_column.trim().to_owned();
            src.making.solution = Some(sol);
        }
        if !msg.model_id.is_empty() {
            let m = models::owned(&db, p, &msg.model_id).await?;
            self.picked_model(&db, &m).await?;
            src.plan.model_id = m.id.clone();
            src.making.model = Some(m);
        }
        Ok(())
    }

    /// Go's `getSolution`: one of the caller's team's solutions.
    async fn solution_for(&self, db: &AsyncPgDb, p: &Principal, id: &str) -> Result<Solution> {
        let missing = || Error::new(Code::NOT_FOUND, "No such solution.");
        if !valid_id(id) {
            return Err(missing());
        }
        match solutions::store::get(db, self.secrets.as_ref(), id).await? {
            Some(s) if s.row.team_id.as_deref() == Some(p.team()) => Ok(s),
            _ => Err(missing()),
        }
    }

    /// Go's `fetchRows`: the rows a query on a database people connected
    /// gives, one more than `most` so that too many show.
    async fn rows_of(
        &self,
        ctx: &Ctx,
        conn: &pb::Connection,
        query: &str,
        most: usize,
    ) -> Result<Vec<u8>> {
        let (columns, rows) = self
            .fetch_up_to(Fallback::Go(ctx), conn, query, most + 1)
            .await?;
        Ok(files::aside(move || write_csv(&columns, &rows)).await)
    }

    /// The customers a request gives: a file, a query or a dataset.
    async fn customers_of(
        &self,
        ctx: &Ctx,
        p: &Principal,
        msg: &mut pb::VisitPlanSettings,
        conn: Option<&pb::Connection>,
        most: usize,
        src: &mut Sources,
    ) -> Result<()> {
        let query = msg.customers_query.trim();
        if !msg.customers_csv.is_empty() {
            if msg.customers_csv.len() > MAX_CSV_BYTES {
                return Err(invalid(format!("That file is too big. Tables up to {} MB work here; for more customers, read them from a database.", MAX_CSV_BYTES >> 20)));
            }
            src.making.customers = std::mem::take(&mut msg.customers_csv);
            src.source = "the uploaded file".into();
        } else if let (false, Some(conn)) = (query.is_empty(), conn) {
            src.making.customers = self.rows_of(ctx, conn, query, most).await?;
            src.source = format!("{} query", conn.driver);
            read_from(&mut src.plan, conn);
            src.plan.customers_query = query.to_owned();
        } else {
            let d = self.dataset_for(p, &msg.customers_dataset_id).await?;
            if d.kind != DATASET_TABLE {
                return Err(invalid(format!(
                    "{} isn't a table; pick a table dataset.",
                    d.name
                )));
            }
            src.making.customers = files::dataset(&self.data, &d.id)
                .await
                .map_err(|e| internal("read dataset", e))?;
            src.source = d.name;
            src.plan.dataset_id = d.id;
        }
        let n = self.count(&mut src.making.customers).await;
        if n > most {
            return Err(invalid(format!(
                "{n} customers; at most {most} can be planned here."
            )));
        }
        if !all_utf8([&src.making.customers[..]]) {
            return Err(pass_to_go(ctx, NOT_UTF8));
        }
        Ok(())
    }

    /// How many rows a table has under its header.
    async fn count(&self, table: &mut Vec<u8>) -> usize {
        let b = std::mem::take(table);
        let (n, b) = files::work(b.len(), move || (count_rows(&b), b)).await;
        *table = b;
        n
    }

    /// Go's `getDataset`.
    async fn dataset_for(&self, p: &Principal, id: &str) -> Result<tables::Dataset> {
        let missing = || Error::new(Code::NOT_FOUND, "No such dataset.");
        if !valid_id(id) {
            return Err(missing());
        }
        match crate::datasets::store::get(&self.db().await?, id).await? {
            Some(d) if d.team_id.as_deref() == Some(p.team()) => Ok(d),
            _ => Err(missing()),
        }
    }

    /// The salespeople a request gives: a list, a file or a query.
    async fn salespeople_of(
        &self,
        ctx: &Ctx,
        msg: &mut pb::VisitPlanSettings,
        conn: Option<&pb::Connection>,
        most: usize,
        src: &mut Sources,
    ) -> Result<()> {
        let set = &mut src.making.settings;
        let query = msg.salespeople_query.trim();
        if !msg.salespeople.is_empty() {
            set.salespeople = msg.salespeople.iter().map(person_of).collect();
            src.making.salespeople = set.salespeople.clone();
        } else {
            let table = if !msg.salespeople_csv.is_empty() {
                if msg.salespeople_csv.len() > MAX_CSV_BYTES {
                    return Err(invalid("The salespeople file is too big."));
                }
                set.salespeople_upload = true;
                std::mem::take(&mut msg.salespeople_csv)
            } else {
                let conn = conn.ok_or_else(|| invalid("Pick the database to query."))?;
                let rows = self.rows_of(ctx, conn, query, most).await?;
                src.plan.salespeople_query = query.to_owned();
                if src.plan.driver.is_empty() {
                    read_from(&mut src.plan, conn);
                }
                rows
            };
            if !all_utf8([&table[..]]) {
                return Err(pass_to_go(ctx, NOT_UTF8));
            }
            let (people, table) =
                files::work(table.len(), move || (read_salespeople(&table), table)).await;
            src.making.salespeople = people.map_err(invalid)?;
            src.keep_salespeople = Some(table);
        }
        check_salespeople(&src.making.salespeople, most).map_err(invalid)
    }

    /// Go's `planSettings`: reads and checks what a plan is asked to do,
    /// fetching its rows. `most` bounds the customers and the salespeople.
    async fn plan_settings(
        &self,
        ctx: &Ctx,
        p: &Principal,
        msg: Option<pb::VisitPlanSettings>,
        most: (usize, usize),
    ) -> Result<Sources> {
        let mut msg = msg.ok_or_else(|| invalid("Say how to make the plan."))?;
        let settings = settings_of(&msg)?;
        let zone = self
            .plan_zone(Fallback::Go(ctx), &settings.time_zone)
            .map_err(answer)?;
        plan_dates(&settings, zone.day(chrono::Utc::now())).map_err(invalid)?;
        let mut src = Sources {
            plan: plan_store::blank(),
            making: Making {
                settings,
                ..Making::default()
            },
            keep_salespeople: None,
            source: String::new(),
        };
        self.ranked_by(ctx, p, &msg, &mut src).await?;
        let conn = self.use_connection(p, msg.connection.as_ref()).await?;
        let queries = !msg.customers_query.trim().is_empty();
        let people_query = !msg.salespeople_query.trim().is_empty();
        let given = |of: [bool; 3]| of.into_iter().filter(|x| *x).count();
        if given([
            !msg.customers_csv.is_empty(),
            queries,
            !msg.customers_dataset_id.is_empty(),
        ]) != 1
        {
            return Err(invalid(
                "Give the customers one way: a CSV file, a database query or a dataset.",
            ));
        }
        if (queries || people_query) && conn.is_none() {
            return Err(invalid("Pick the database to query."));
        }
        if conn.is_some() && !p.can(DATABASE_QUERY) {
            return Err(only_admins());
        }
        self.customers_of(ctx, p, &mut msg, conn.as_ref(), most.0, &mut src)
            .await?;
        if given([
            !msg.salespeople.is_empty(),
            !msg.salespeople_csv.is_empty(),
            people_query,
        ]) != 1
        {
            return Err(invalid(
                "Give the salespeople one way: a list, a CSV file or a database query.",
            ));
        }
        self.salespeople_of(ctx, &mut msg, conn.as_ref(), most.1, &mut src)
            .await?;
        let making = &src.making;
        let head = Table::read(first_lines(&making.customers, 2)).map_err(invalid)?;
        let model = making.forecast.as_ref().map(|f| &f.chance);
        let reads = model.or(making.model.as_ref()).map(reader).transpose();
        check_header(
            &head.header,
            reads.map_err(invalid)?.as_ref(),
            making.salespeople.len(),
            making.forecast.is_some(),
        )
        .map_err(invalid)?;
        self.days_off_of(ctx, &msg, conn.as_ref(), &mut src.making)
            .await?;
        Ok(src)
    }

    /// Go's `planDaysOffSettings`: where a plan's dates off come from, read
    /// once to check them.
    async fn days_off_of(
        &self,
        ctx: &Ctx,
        msg: &pb::VisitPlanSettings,
        conn: Option<&pb::Connection>,
        making: &mut Making,
    ) -> Result<()> {
        let from = msg.days_off_from.trim();
        let list = |b: &[u8]| {
            if !all_utf8([b]) {
                return Err(pass_to_go(ctx, NOT_UTF8));
            }
            forecast::read_days_off(b).map_err(|e| invalid(capital(&e) + "."))
        };
        making.days_off = match from {
            "" => return Ok(()),
            FROM_FORECAST => forecasts_days_off(making.forecast.as_ref())?,
            FROM_QUERY => {
                let query = msg.days_off_query.trim();
                if query.is_empty() {
                    return Err(invalid("Write the days off query."));
                }
                let conn = conn.ok_or_else(|| invalid("Read the days off from the same database as the customers, or upload them as a file."))?;
                let rows = self.rows_of(ctx, conn, query, MAX_DAYS_OFF).await?;
                making.settings.days_off_query = query.to_owned();
                list(&rows)?
            }
            FROM_UPLOAD => {
                if msg.days_off_csv.is_empty() {
                    return Err(invalid("Add the days off file."));
                }
                if msg.days_off_csv.len() > MAX_CSV_BYTES {
                    return Err(invalid("The days off file is too big."));
                }
                let days = list(&msg.days_off_csv)?;
                making.settings.days_off.clone_from(&days);
                days
            }
            _ => return Err(invalid("Take the days off from the sales forecast, a query or a file, or plan without them.")),
        };
        making.settings.days_off_from = from.to_owned();
        Ok(())
    }

    /// Go's `SimulateVisitPlan`: a small plan made while the caller waits,
    /// and kept nowhere.
    pub(super) async fn simulate_visit_plan(
        &self,
        ctx: Ctx,
        req: pb::SimulateVisitPlanRequest,
    ) -> Result<pb::SimulateVisitPlanResponse> {
        let p = caller(&ctx)?;
        self.can_rank(&ctx, req.settings.as_ref())?;
        let most = (SIMULATE_CUSTOMERS, SIMULATE_SALESPEOPLE);
        let src = self.plan_settings(&ctx, p, req.settings, most).await?;
        let mut plan = src.plan;
        plan.settings = src.making.settings.to_json();
        let model = src.making.model.as_ref().map(|m| m.name.clone());
        let solution = src.making.solution.as_ref().map(|s| s.row.name.clone());
        let Outcome { summary, people } = self
            .make_plan(Fallback::Go(&ctx), src.making, &Progress::none())
            .await
            .map_err(answer)?;
        plan.status = store::JOB_SUCCEEDED;
        plan_store::sum_up(&mut plan, summary);
        let mut out = plan_proto(&plan, &model.unwrap_or_default(), src.source);
        if let Some(name) = solution {
            out.solution_name = name;
        }
        let at = plan.create_time;
        Ok(pb::SimulateVisitPlanResponse {
            plan: Some(out),
            salespeople: people
                .into_iter()
                .map(|m| person_plan_proto(&plan_store::person_row("", m, at), "en"))
                .collect(),
        })
    }

    /// Hands a plan this server has nothing to rank with to the Go server.
    fn can_rank(&self, ctx: &Ctx, msg: Option<&pb::VisitPlanSettings>) -> Result<()> {
        let Some(msg) = msg else {
            return Ok(());
        };
        if asks_model(msg) && self.partners.models.is_none() {
            return Err(pass_to_go(ctx, "Asking a model isn't served here yet."));
        }
        if !msg.solution_id.is_empty() && self.partners.solutions.is_none() {
            return Err(pass_to_go(ctx, "Asking a solution isn't served here yet."));
        }
        Ok(())
    }

    /// Go's `CreateVisitPlan`: the plan put in the queue.
    pub(super) async fn create_visit_plan(
        &self,
        ctx: Ctx,
        req: pb::CreateVisitPlanRequest,
    ) -> Result<pb::CreateVisitPlanResponse> {
        let p = caller(&ctx)?;
        let planner = self.planner(&ctx)?;
        self.can_rank(&ctx, req.settings.as_ref())?;
        let most = (MAX_CUSTOMERS, MAX_SALESPEOPLE);
        let src = self.plan_settings(&ctx, p, req.settings, most).await?;
        let set = &src.making.settings;
        let mut plan = src.plan;
        plan.settings = set.to_json();
        plan.created_by = actor(p);
        plan.team_id = Some(p.team().to_owned());
        let (seconds, schedule) = plan_repeat(&plan, req.repeat_seconds, req.schedule.as_ref())?;
        plan.repeat_seconds = seconds;
        plan.schedule = schedule_json(schedule.as_ref());
        let name = match req.name.trim() {
            "" => plan_name(set, seconds > 0),
            name => name.to_owned(),
        };
        plan.name = clean_name("plan", &name)?;
        plan.id = new_id();
        plan.dsn = self.seal(&plan.dsn, &format!("visit_plans.dsn:{}", plan.id))?;
        let salespeople = src.making.salespeople.len();
        let db = self.db().await?;
        let plan = plan_store::create(
            &db,
            &self.data,
            plan,
            src.making.customers,
            src.keep_salespeople,
        )
        .await?;
        let detail = format!("{}, {salespeople} salespeople", src.source);
        self.record
            .audit(p, "visit_plan.created", &plan.name, &detail)
            .await;
        planner.kick();
        Ok(pb::CreateVisitPlanResponse {
            plan: Some(self.shown(&db, &plan.id).await?),
        })
    }

    /// A connection string sealed for the row it goes on.
    pub(super) fn seal(&self, dsn: &str, context: &str) -> Result<String> {
        if dsn.is_empty() {
            return Ok(String::new());
        }
        self.secrets
            .as_ref()
            .ok_or_else(|| internal("connections", "no secret key yet: the Go server makes it"))?
            .seal(dsn, context)
            .map_err(|e| internal("seal connection string", format!("{e:?}")))
    }

    /// A plan as it is now, for the answer.
    async fn shown(&self, db: &AsyncPgDb, id: &str) -> Result<pb::VisitPlan> {
        let plan = store::plan(db, id)
            .await?
            .ok_or_else(|| internal("get visit plan", "gone"))?;
        Ok(self.plan_proto_full(db, &plan).await)
    }

    /// The loop that makes plans, or the Go server where it isn't run
    /// here: a plan put in the queue is made at once only when whoever
    /// makes it is told.
    fn planner(&self, ctx: &Ctx) -> Result<super::planner::Planner> {
        self.partners
            .planner
            .clone()
            .ok_or_else(|| pass_to_go(ctx, "Making plans isn't served here yet."))
    }

    /// Go's `RunVisitPlan`: a plan made again now.
    pub(super) async fn run_visit_plan(
        &self,
        ctx: Ctx,
        req: pb::RunVisitPlanRequest,
    ) -> Result<pb::RunVisitPlanResponse> {
        let p = caller(&ctx)?;
        let planner = self.planner(&ctx)?;
        let db = self.db().await?;
        let plan = self.plan_for(&db, p, &req.id).await?;
        if !plan_store::requeue(&db, &plan.id).await? {
            return Err(Error::new(
                failed_precondition(),
                "This plan is already waiting or being made.",
            ));
        }
        self.record.audit(p, "visit_plan.run", &plan.name, "").await;
        planner.kick();
        Ok(pb::RunVisitPlanResponse {
            plan: Some(self.shown(&db, &plan.id).await?),
        })
    }

    /// Go's `CancelVisitPlan`. Whoever makes the plan sees it on the row
    /// within a couple of seconds; this server's own loop at once.
    pub(super) async fn cancel_visit_plan(
        &self,
        ctx: Ctx,
        req: pb::CancelVisitPlanRequest,
    ) -> Result<pb::CancelVisitPlanResponse> {
        let p = caller(&ctx)?;
        let db = self.db().await?;
        let plan = self.plan_for(&db, p, &req.id).await?;
        if !plan_store::cancel(&db, &plan.id).await? {
            return Err(Error::new(
                failed_precondition(),
                "This plan isn't waiting or being made.",
            ));
        }
        if let Some(planner) = &self.partners.planner {
            planner.cancel(&plan.id);
        }
        self.record
            .audit(p, "visit_plan.cancelled", &plan.name, "")
            .await;
        Ok(pb::CancelVisitPlanResponse {
            plan: Some(self.shown(&db, &plan.id).await?),
        })
    }

    /// Go's `GetVisitPlanExample`: made-up customers and salespeople that
    /// fit each other, with the columns a model reads when one is named.
    pub(super) async fn get_visit_plan_example(
        &self,
        ctx: Ctx,
        req: pb::GetVisitPlanExampleRequest,
    ) -> Result<pb::GetVisitPlanExampleResponse> {
        let (mut name, mut extra) = ("example".to_owned(), Vec::new());
        if !req.model_id.is_empty() {
            let p = caller(&ctx)?;
            let db = self.db().await?;
            let m = models::owned(&db, p, &req.model_id).await?;
            self.picked_model(&db, &m).await?;
            extra = model_columns(&m);
            name = format!("example-for-{}", file_safe(&m.name));
        }
        let (customers_csv, salespeople_csv) = example::visits(&req.model_id, &extra);
        Ok(pb::GetVisitPlanExampleResponse {
            customers_csv,
            salespeople_csv,
            salespeople: example::TEAM.iter().map(example_person).collect(),
            customers_name: format!("{name}-customers.csv"),
            salespeople_name: "example-salespeople.csv".to_owned(),
        })
    }
}

/// Keeps where a plan's rows are read from.
fn read_from(plan: &mut tables::VisitPlan, conn: &pb::Connection) {
    plan.driver.clone_from(&conn.driver);
    plan.dsn = conn.dsn.trim().to_owned();
    plan.connection_id.clone_from(&conn.connection_id);
}

/// The days off a plan takes from the forecast that ranks it.
fn forecasts_days_off(f: Option<&Ready>) -> Result<Vec<super::daysoff::DayOff>> {
    let f = f.ok_or_else(|| invalid("Only a plan ranked by a sales forecast can take the forecast's days off. Give them as a file or a query, or plan without dates off."))?;
    f.history.days_off.clone().ok_or_else(|| {
        invalid(format!("The sales forecast {} has no days off. Give them as a file or a query, or plan without dates off.", f.name))
    })
}

/// The columns a model reads, those of a model of plain numbers named by
/// its features.
fn model_columns(m: &tables::MlModel) -> Vec<Column> {
    let columns = fixes::columns(&m.columns);
    if !columns.is_empty() {
        return columns;
    }
    m.features
        .iter()
        .map(|f| Column {
            name: f.clone(),
            kind: schema::NUMBER.to_owned(),
            ..Column::default()
        })
        .collect()
}

fn example_person(sp: &example::Salesperson) -> pb::Salesperson {
    pb::Salesperson {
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
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn plans_are_named_as_go_names_them() {
        let mut set = Settings {
            days: 5,
            ..Settings::default()
        };
        assert_eq!(plan_name(&set, false), "Visits for 5 days");
        assert_eq!(plan_name(&set, true), "Visits, next 5 days");
        set.start_date = "2026-12-29".into();
        assert_eq!(plan_name(&set, false), "Visits from Tue 29 Dec 2026");
        set.start_date = "2026-01-02".into();
        assert_eq!(plan_name(&set, false), "Visits from Fri 2 Jan 2026");
    }

    #[test]
    fn file_names_are_safe() {
        assert_eq!(file_safe("Who to visit  (v2)!"), "who-to-visit-v2");
        assert_eq!(file_safe("--Ünder"), "nder");
        assert_eq!(file_safe("日本"), "model");
    }

    #[test]
    fn the_first_lines_of_a_table() {
        assert_eq!(first_lines(b"a\nb\nc\n", 2), b"a\nb\n");
        assert_eq!(first_lines(b"a\nb", 2), b"a\nb");
        assert_eq!(first_lines(b"", 2), b"");
    }

    #[test]
    fn settings_are_refused_in_words() {
        let ok = pb::VisitPlanSettings {
            days: 5,
            ..Default::default()
        };
        assert!(settings_of(&ok).is_ok());
        type Change = fn(&mut pb::VisitPlanSettings);
        let cases: [(Change, &str); 6] = [
            (|m| m.days = 8, "Plan 1 to 7 days ahead."),
            (
                |m| m.offer_km = 201.0,
                "Look 1 to 200 km around each customer.",
            ),
            (
                |m| m.speed_kmh = f64::NAN,
                "Use a speed above 0 and up to 200 km/h.",
            ),
            (|m| m.road_factor = 0.5, "Use a road factor from 1 to 3."),
            (|m| m.visit_minutes = 721, "A visit takes 0 to 720 minutes."),
            (
                |m| m.skip_weekdays = vec![7],
                "Weekdays to skip are 0 (Sunday) to 6 (Saturday).",
            ),
        ];
        for (change, want) in cases {
            let mut m = ok.clone();
            change(&mut m);
            assert_eq!(settings_of(&m).unwrap_err().message, want);
        }
        let mut m = ok;
        m.skip_weekdays = vec![6, 0, 6];
        assert_eq!(settings_of(&m).unwrap().skip_weekdays, [0, 6]);
    }
}
