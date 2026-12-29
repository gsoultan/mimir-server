// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Order forecasts and models from a history made, given newer files, told
//! how far back to learn from, and deleted with their models: the calls of
//! internal/api's visitforecasts.go and historymodels.go that write them.
//! One of a database this server doesn't read goes to the Go server, as
//! does teaching where this server has no queue for its runs.

use std::rc::Rc;
use std::sync::Arc;

use kakarot::{Ctx, Error, Result};
use mimir_api::mimir::v1 as pb;
use mimir_store as tables;
use mimir_visits::teach::Findings;
use stormbreaker::driver::postgres::AsyncPgDb;
use tables::VisitForecast as Forecast;

use super::forecast::{self, History, Sampled, MAX_PROMOS, MAX_WINDOW};
use super::forecast_store::{self, blank, Upload};
use super::history::Spec;
use super::partners::{Fallback, Partners};
use super::reading::{
    all_utf8, check_history_months, look_of, only_admins, spec_of, too_big, write_csv, Given,
    MAX_CSV_BYTES, NOT_UTF8,
};
use super::records::{self, capital};
use super::sampling::Source;
use super::service::{caller, from_history, invalid, no_forecast, Visits};
use super::teaching::{cant, taught_now, QUESTION_AMOUNT, QUESTION_CHANCE};
use super::{example, store};
use crate::accounts::service::{actor, clean_name};
use crate::accounts::store::new_id;
use crate::auth::{Principal, DATABASE_QUERY};
use crate::datasets::tidy;
use crate::files;
use crate::models::event::{emit, model_event};
use crate::settings::daysoff::MAX_DAYS_OFF;
use crate::text::go_quote;

/// The longest time between two teachings.
const MAX_REPEAT: i64 = 90 * 24 * 3600;

/// A table in plain form, on another thread when it is big. Go's
/// `tidyCSV`.
async fn tidied(b: Vec<u8>) -> Vec<u8> {
    if b.is_empty() {
        return b;
    }
    files::work(b.len(), move || tidy::read(&b, false, &[]).csv).await
}

/// Refuses an upload too big to work with.
fn fits(tables: &[&Vec<u8>]) -> Result<()> {
    if tables.iter().any(|t| t.len() > MAX_CSV_BYTES) {
        return Err(too_big());
    }
    Ok(())
}

/// How often something is taught again: not at all, or every hour at
/// most. `what` it learns from, when that is uploaded, doesn't change. Go's
/// `checkRepeat`.
pub(super) fn check_repeat(seconds: i64, upload: bool, what: &str) -> Result<()> {
    if seconds == 0 {
        return Ok(());
    }
    if upload {
        return Err(invalid(format!("Uploaded files don't change, so they can't be taught again on a schedule. Read the {what} from a database to keep learning.")));
    }
    if !(3600..=MAX_REPEAT).contains(&seconds) {
        return Err(invalid(
            "Keep learning every hour at most often, and at least every 90 days.",
        ));
    }
    Ok(())
}

/// How far back a forecast looks at each customer, checked.
fn check_look(fc: &Forecast) -> Result<()> {
    if [
        fc.recent_days,
        fc.longer_days,
        fc.average_days,
        fc.ahead_days,
    ] == [0; 4]
    {
        return Ok(());
    }
    if fc.question.is_empty() {
        return Err(invalid("How far back to look is set on a model from orders; an order forecast uses the usual 30, 90 and 365 days."));
    }
    if fc.recent_days < 0 || fc.longer_days < 0 || fc.average_days < 0 {
        return Err(invalid("The days to look back can't be negative."));
    }
    look_of(fc)
        .check()
        .map_err(|e| invalid(format!("{}.", capital(&e))))?;
    if !(0..=MAX_WINDOW).contains(&fc.ahead_days) {
        return Err(invalid(format!(
            "A solution can ask about the next 1 to {MAX_WINDOW} days."
        )));
    }
    Ok(())
}

/// A forecast of the caller's as a request describes it, but for its rows.
fn described(p: &Principal, req: &pb::CreateVisitForecastRequest, name: String) -> Forecast {
    Forecast {
        name,
        created_by: actor(p),
        team_id: Some(p.team().to_owned()),
        repeat_seconds: req.repeat_seconds,
        history_months: i64::from(req.history_months),
        ..blank()
    }
}

/// What an uploaded forecast is called when no one named it.
fn usual_name(question: &str) -> &'static str {
    match question {
        QUESTION_CHANCE => "Will they order?",
        QUESTION_AMOUNT => "How much?",
        _ => "Sales forecast",
    }
}

fn name_or(thing: &str, name: &str, usual: &str) -> Result<String> {
    let name = name.trim();
    clean_name(thing, if name.is_empty() { usual } else { name })
}

/// How many months back a forecast learns from, for the audit log.
fn history_words(months: i64) -> String {
    if months == 0 {
        "learns from all of the history".to_owned()
    } else {
        format!("learns from the last {months} months")
    }
}

/// How many orders were found, for the audit log.
fn orders_of(f: &Findings) -> String {
    format!("{} orders of {} customers", f.orders, f.customers)
}

/// The rows of a forecast being made: its tables, and how they came.
#[derive(Default)]
struct Rows {
    given: Given,
    sampled: Option<Sampled>,
    /// The files kept with it as they came.
    uploads: Vec<Upload>,
}

/// What `h` shows today.
async fn find(h: History) -> (History, Findings) {
    let today = example::today();
    files::aside(move || {
        let found = h.find(today);
        (h, found)
    })
    .await
}

impl Visits {
    /// Go's `CreateVisitForecast`: a forecast, or one model, from orders;
    /// or a model from a history.
    pub(super) async fn create_visit_forecast(
        &self,
        ctx: Ctx,
        mut req: pb::CreateVisitForecastRequest,
    ) -> Result<pb::CreateVisitForecastResponse> {
        let p = caller(&ctx)?;
        let partners = req
            .teach
            .then(|| self.partners(Fallback::Go(&ctx)))
            .transpose()?;
        let fc = if req.history.is_some() {
            self.create_history_model(&ctx, p, partners, req).await?
        } else {
            let name = name_or("forecast", &req.name, usual_name(&req.question))?;
            let conn = self.use_connection(p, req.connection.as_ref()).await?;
            let mut fc = described(p, &req, name);
            let q = &req.question;
            if ![QUESTION_CHANCE, QUESTION_AMOUNT, ""].contains(&q.as_str()) {
                return Err(invalid(format!("A model from orders answers whether a customer orders (chance) or how much (amount), not {}.", go_quote(q))));
            }
            fc.question = std::mem::take(&mut req.question);
            fc.recent_days = i64::from(req.recent_days);
            fc.longer_days = i64::from(req.longer_days);
            fc.average_days = i64::from(req.average_days);
            fc.ahead_days = i64::from(req.ahead_days);
            check_look(&fc)?;
            check_history_months(fc.history_months)?;
            self.create_from_orders(&ctx, p, (fc, conn), partners, req)
                .await?
        };
        let db = self.db().await?;
        Ok(pb::CreateVisitForecastResponse {
            forecast: Some(self.forecast_proto(&db, p, fc).await),
        })
    }

    /// Reads the orders of a forecast being made, keeps it, and teaches it
    /// when asked and its orders do.
    async fn create_from_orders(
        &self,
        ctx: &Ctx,
        p: &Principal,
        (mut fc, conn): (Forecast, Option<pb::Connection>),
        partners: Option<Rc<Partners>>,
        req: pb::CreateVisitForecastRequest,
    ) -> Result<Forecast> {
        let to = Fallback::Go(ctx);
        let asked = !req.days_off_query.trim().is_empty();
        let rows = self.forecast_rows(to, p, &mut fc, conn, req).await?;
        let mut uploads = rows.uploads;
        let given = Arc::new(rows.given);
        let h = self
            .read_given(to, &fc, &given, rows.sampled, asked)
            .await?
            .map_err(invalid)?;
        let (h, found) = find(h).await;
        fc.findings = found.to_json(0, 0.0);
        if fc.driver.is_empty() {
            let Given { orders, visits, .. } = Arc::unwrap_or_clone(given);
            for (what, b) in [("orders", orders), ("visits", visits)] {
                if !b.is_empty() {
                    uploads.push((what.to_owned(), b));
                }
            }
        }
        let db = self.db().await?;
        let fc = self.keep_forecast(&db, fc, uploads).await?;
        self.record
            .audit(p, "visit_forecast.created", &fc.name, &orders_of(&found))
            .await;
        match partners.filter(|_| found.problem.is_empty()) {
            Some(partners) => {
                let runs = &partners.training;
                runs.check_limit(&db, p).await?;
                self.teach_forecast(&db, runs, fc, h, &actor(p)).await
            }
            None => Ok(fc),
        }
    }

    /// The tables a request gives a forecast, uploaded or read by its
    /// queries, which `fc` then keeps.
    async fn forecast_rows(
        &self,
        to: Fallback<'_>,
        p: &Principal,
        fc: &mut Forecast,
        conn: Option<pb::Connection>,
        req: pb::CreateVisitForecastRequest,
    ) -> Result<Rows> {
        let mut out = Rows::default();
        let promos = tidied(req.promos_csv.clone()).await;
        let query = |q: &str| q.trim().to_owned();
        let (oq, vq) = (query(&req.orders_query), query(&req.visits_query));
        let (pq, dq) = (query(&req.promos_query), query(&req.days_off_query));
        fits(&[&promos])?;
        if !promos.is_empty() && !pq.is_empty() {
            return Err(invalid(
                "Give the promos one way: a CSV file or a database query.",
            ));
        }
        fits(&[&req.days_off_csv])?;
        if !req.days_off_csv.is_empty() && !dq.is_empty() {
            return Err(invalid(
                "Give the days off one way: a CSV file or a database query.",
            ));
        }
        out.given.promos = promos;
        out.given.days_off.clone_from(&req.days_off_csv);
        let upload = !req.orders_csv.is_empty();
        let from_query = !oq.is_empty();
        if upload && from_query {
            return Err(invalid(
                "Give the orders one way: a CSV file or a database query.",
            ));
        } else if upload {
            fits(&[&req.orders_csv, &req.visits_csv])?;
            out.given.orders = tidied(req.orders_csv).await;
            out.given.visits = tidied(req.visits_csv).await;
        } else if from_query {
            let c = conn
                .as_ref()
                .ok_or_else(|| invalid("Pick the database to query."))?;
            fc.orders_query = oq;
            fc.visits_query = vq;
            fc.promos_query = pq.clone();
            fc.days_off_query = dq.clone();
            self.query_rows(to, p, fc, c, &mut out).await?;
        } else {
            return Err(invalid("Give the orders: a CSV file or a database query."));
        }
        check_repeat(fc.repeat_seconds, fc.driver.is_empty(), "orders")?;
        if !pq.is_empty() && conn.is_none() {
            return Err(invalid(
                "Read the promos from the same database as the orders, or upload them as a file.",
            ));
        }
        if !dq.is_empty() && conn.is_none() {
            return Err(invalid(
                "Read the days off from the same database as the orders, or upload them as a file.",
            ));
        }
        // The lists are kept as they were uploaded.
        for (what, b) in [("promos", req.promos_csv), ("daysoff", req.days_off_csv)] {
            if !b.is_empty() {
                out.uploads.push((what.to_owned(), b));
            }
        }
        Ok(out)
    }

    /// Reads a forecast's tables by its queries on `c`, which it then
    /// keeps.
    async fn query_rows(
        &self,
        to: Fallback<'_>,
        p: &Principal,
        fc: &mut Forecast,
        c: &pb::Connection,
        out: &mut Rows,
    ) -> Result<()> {
        if !p.can(DATABASE_QUERY) {
            return Err(only_admins());
        }
        let dsn = c.dsn.trim();
        self.conns.check_source(&c.driver, dsn)?;
        let src = Source {
            driver: &c.driver,
            dsn,
        };
        let read = self
            .fetch_orders(to, src, &fc.orders_query, &fc.visits_query)
            .await?
            .map_err(invalid)?;
        out.given.orders = read.orders;
        out.given.visits = read.visits;
        out.sampled = read.sampled;
        for (q, most, table) in [
            (&fc.promos_query, MAX_PROMOS, &mut out.given.promos),
            (&fc.days_off_query, MAX_DAYS_OFF, &mut out.given.days_off),
        ] {
            if !q.is_empty() {
                let (columns, rows) = self.fetch_up_to(to, c, q, most + 1).await?;
                *table = files::aside(move || write_csv(&columns, &rows)).await;
            }
        }
        fc.driver.clone_from(&c.driver);
        fc.dsn = dsn.to_owned();
        fc.connection_id.clone_from(&c.connection_id);
        Ok(())
    }

    /// Keeps a new forecast, its connection string sealed for it.
    async fn keep_forecast(
        &self,
        db: &AsyncPgDb,
        mut fc: Forecast,
        uploads: Vec<Upload>,
    ) -> Result<Forecast> {
        fc.id = new_id();
        fc.dsn = self.seal(&fc.dsn, &format!("visit_forecasts.dsn:{}", fc.id))?;
        forecast_store::create(db, &self.data, fc, uploads).await
    }

    /// Go's `createHistoryModel`: a model from a history, as a spec reads
    /// it.
    async fn create_history_model(
        &self,
        ctx: &Ctx,
        p: &Principal,
        partners: Option<Rc<Partners>>,
        mut req: pb::CreateVisitForecastRequest,
    ) -> Result<Forecast> {
        let to = Fallback::Go(ctx);
        let (logs, details) = (
            std::mem::take(&mut req.log_csvs),
            std::mem::take(&mut req.details_csv),
        );
        if !all_utf8(logs.iter().map(Vec::as_slice).chain([&details[..]])) {
            return Err(to.pass(NOT_UTF8));
        }
        let spec = spec_of(req.history.as_ref())?;
        let first = spec.logs.first().cloned().unwrap_or_default();
        let named = match first.name.as_str() {
            "" => "a history",
            name => name,
        };
        let usual = format!("Model from {named}").replace('_', " ");
        let name = name_or("model", &req.name, &usual)?;
        let conn = self.use_connection(p, req.connection.as_ref()).await?;
        let mut fc = described(p, &req, name);
        fc.question = if spec.question.kind == "yes_no" {
            QUESTION_CHANCE
        } else {
            QUESTION_AMOUNT
        }
        .to_owned();
        fc.recent_days = spec.look.recent;
        fc.longer_days = spec.look.longer;
        fc.average_days = spec.look.usual;
        fc.ahead_days = spec.question.ahead;
        check_history_months(fc.history_months)?;
        let (logs, details) = self
            .history_tables(to, p, &spec, &logs, &details, conn.as_ref())
            .await?;
        let by_query = spec.logs.iter().any(|l| !l.query.is_empty());
        let details_by_query = spec.details.as_ref().is_some_and(|d| !d.query.is_empty());
        if let Some(c) = conn.filter(|_| by_query || details_by_query) {
            fc.dsn = c.dsn.trim().to_owned();
            fc.driver = c.driver;
            fc.connection_id = c.connection_id;
            fc.orders_query = first.query;
        }
        check_repeat(fc.repeat_seconds, !by_query, "history")?;
        fc.spec = spec.to_json();
        let (h, found, uploads) = read_history(spec, logs, details, fc.history_months).await?;
        fc.findings = found.to_json(None);
        let db = self.db().await?;
        let fc = self.keep_forecast(&db, fc, uploads).await?;
        let detail = format!("from a history of {} ids", found.entities);
        self.record
            .audit(p, "visit_forecast.created", &fc.name, &detail)
            .await;
        match partners.filter(|_| found.problem.is_empty()) {
            Some(partners) => {
                let runs = &partners.training;
                runs.check_limit(&db, p).await?;
                self.teach_history(&db, runs, fc, h, &actor(p)).await
            }
            None => Ok(fc),
        }
    }

    /// Go's `SetVisitForecastHistory`: how many months back a forecast
    /// learns from, with what its rows show over them.
    pub(super) async fn set_visit_forecast_history(
        &self,
        ctx: Ctx,
        req: pb::SetVisitForecastHistoryRequest,
    ) -> Result<pb::SetVisitForecastHistoryResponse> {
        let p = caller(&ctx)?;
        let db = self.db().await?;
        let mut fc = self.forecast_for(&db, p, &req.id).await?;
        let months = i64::from(req.history_months);
        check_history_months(months)?;
        fc.history_months = months;
        let to = Fallback::Go(&ctx);
        let found = if from_history(&fc) {
            let (_, found) = self.model_history(to, &fc).await?.map_err(cant)?;
            found.to_json(None)
        } else {
            let h = self.forecast_history(to, &fc).await?.map_err(cant)?;
            find(h).await.1.to_json(0, 0.0)
        };
        forecast_store::set_history(&db, &fc.id, months, found).await?;
        self.record
            .audit(
                p,
                "visit_forecast.history",
                &fc.name,
                &history_words(months),
            )
            .await;
        let fc = self.read_again(&db, &fc.id).await?;
        Ok(pb::SetVisitForecastHistoryResponse {
            forecast: Some(self.forecast_proto(&db, p, fc).await),
        })
    }

    /// Go's `RenewVisitForecast`: newer files for an uploaded forecast, or
    /// a new promo or days-off list for any.
    pub(super) async fn renew_visit_forecast(
        &self,
        ctx: Ctx,
        req: pb::RenewVisitForecastRequest,
    ) -> Result<pb::RenewVisitForecastResponse> {
        let p = caller(&ctx)?;
        let partners = req
            .teach
            .then(|| self.partners(Fallback::Go(&ctx)))
            .transpose()?;
        let db = self.db().await?;
        let fc = self.forecast_for(&db, p, &req.id).await?;
        can_renew(&fc, &req)?;
        if self.being_taught(&db, &fc).await {
            return Err(taught_now());
        }
        let given = Given {
            orders: tidied(req.orders_csv).await,
            visits: tidied(req.visits_csv).await,
            promos: tidied(req.promos_csv).await,
            days_off: req.days_off_csv,
        };
        let to = Fallback::Go(&ctx);
        if !given.is_utf8() {
            return Err(to.pass(NOT_UTF8));
        }
        if !given.promos.is_empty() {
            forecast::read_promos(&given.promos)
                .map_err(|e| invalid(format!("{}.", capital(&e))))?;
        }
        let h = self.renewed(&fc, given, to).await?;
        let (h, found) = find(h).await;
        forecast_store::set_findings(&db, &fc.id, found.to_json(0, 0.0)).await?;
        self.record
            .audit(p, "visit_forecast.renewed", &fc.name, &orders_of(&found))
            .await;
        let mut fc = self.read_again(&db, &fc.id).await?;
        if let Some(partners) = partners.filter(|_| found.problem.is_empty()) {
            let runs = &partners.training;
            runs.check_limit(&db, p).await?;
            fc = self.teach_forecast(&db, runs, fc, h, &actor(p)).await?;
        }
        Ok(pb::RenewVisitForecastResponse {
            forecast: Some(self.forecast_proto(&db, p, fc).await),
        })
    }

    /// Keeps a forecast's newer files and reads its history with them. The
    /// lists are kept first, as Go does: whatever is then passed to the Go
    /// server keeps the same ones again.
    async fn renewed(&self, fc: &Forecast, given: Given, to: Fallback<'_>) -> Result<History> {
        let id = &fc.id;
        let lists_only = given.orders.is_empty() && given.visits.is_empty();
        let list = |what: &str, b: &Vec<u8>| (!b.is_empty()).then(|| (what.to_owned(), b.clone()));
        let days_off = list("daysoff", &given.days_off);
        let promos = list("promos", &given.promos);
        if lists_only {
            let lists = [days_off, promos].into_iter().flatten().collect();
            forecast_store::keep(&self.data, id, lists).await?;
            // The history as it is, with the new lists.
            return self.forecast_history(to, fc).await?.map_err(cant);
        }
        forecast_store::keep(&self.data, id, days_off.into_iter().collect()).await?;
        let mut newer: Vec<Upload> = Vec::with_capacity(3);
        newer.extend(list("orders", &given.orders));
        newer.extend(list("visits", &given.visits));
        newer.extend(promos);
        // What wasn't given stays as it was, if there was any.
        let or_kept = async |b: Vec<u8>, what: &str| {
            if b.is_empty() {
                let kept = store::forecast_file(&self.data, id, what);
                files::read(kept).await.unwrap_or_default()
            } else {
                b
            }
        };
        let read = Arc::new(Given {
            orders: given.orders,
            visits: or_kept(given.visits, "visits").await,
            promos: or_kept(given.promos, "promos").await,
            days_off: or_kept(given.days_off, "daysoff").await,
        });
        let h = self
            .read_given(to, fc, &read, None, false)
            .await?
            .map_err(invalid)?;
        forecast_store::keep(&self.data, id, newer).await?;
        Ok(h)
    }

    /// Go's `DeleteVisitForecast`: with its models, which answer only
    /// through it; left behind they would still be offered by name. Where
    /// models are kept loaded elsewhere, one that has any goes to the Go
    /// server.
    pub(super) async fn delete_visit_forecast(
        &self,
        ctx: Ctx,
        req: pb::DeleteVisitForecastRequest,
    ) -> Result<pb::DeleteVisitForecastResponse> {
        let p = caller(&ctx)?;
        let db = self.db().await?;
        let fc = self.forecast_for(&db, p, &req.id).await?;
        let models = self.forecast_models(&db, &fc).await;
        if !models.is_empty() {
            self.partners(Fallback::Go(&ctx))?;
        }
        if !store::delete_forecast(&db, &self.data, &fc.id).await? {
            return Err(no_forecast());
        }
        self.record
            .audit(p, "visit_forecast.deleted", &fc.name, "")
            .await;
        for id in models {
            if let Err(e) = self.drop_forecast_model(&db, p, &id).await {
                eprintln!(
                    "mimir-server-rs: visit forecast: delete model {id}: {}",
                    e.message
                );
            }
        }
        Ok(pb::DeleteVisitForecastResponse::default())
    }

    /// Go's `dropForecastModel`: deletes a model a deleted forecast
    /// taught. One already gone, or still the base of a fine-tune, stays
    /// as it is.
    async fn drop_forecast_model(&self, db: &AsyncPgDb, p: &Principal, id: &str) -> Result<()> {
        let Some(m) = store::model(db, id).await? else {
            return Ok(());
        };
        if store::has_fine_tunes(db, id).await? {
            return Ok(());
        }
        if let Some(partners) = &self.partners {
            partners.forget(id);
        }
        if !forecast_store::delete_model(db, &self.data, id).await? {
            return Ok(());
        }
        self.record.audit(p, "model.delete", &m.name, "").await;
        emit(db, p, "model.deleted", model_event(&m, p)).await;
        Ok(())
    }
}

/// Reads a new model's history away from the core: the history, what it
/// shows, and the uploads to keep with it. What a query read is read again
/// each time.
async fn read_history(
    mut spec: Spec,
    logs: Vec<Vec<u8>>,
    details: Vec<u8>,
    months: i64,
) -> Result<(records::History, records::Findings, Vec<Upload>)> {
    spec.months = months;
    let today = example::today();
    let size = logs.iter().map(Vec::len).sum::<usize>() + details.len();
    files::work(size, move || {
        let h = records::History::read(&spec, &logs, &details, today)
            .map_err(|e| invalid(format!("{}.", capital(&e))))?;
        let found = h.find(today);
        let mut uploads = Vec::new();
        for (i, (l, b)) in spec.logs.iter().zip(logs).enumerate() {
            if l.query.is_empty() {
                uploads.push((format!("log-{i}"), b));
            }
        }
        if spec.details.is_some_and(|d| d.query.is_empty()) {
            uploads.push(("details".to_owned(), details));
        }
        Ok::<_, Error>((h, found, uploads))
    })
    .await
}

/// Whether a forecast can take the files a request brings, and they can be
/// read, in the order Go checks.
fn can_renew(fc: &Forecast, req: &pb::RenewVisitForecastRequest) -> Result<()> {
    if from_history(fc) {
        return Err(invalid("A model from a history gets newer rows from its database, or is made again from newer files."));
    }
    let (promos, days_off) = (!req.promos_csv.is_empty(), !req.days_off_csv.is_empty());
    let lists_only = req.orders_csv.is_empty() && req.visits_csv.is_empty() && (promos || days_off);
    let upload = fc.driver.is_empty();
    if !upload && !lists_only {
        return Err(invalid("This forecast reads its orders from a database, so it gets newer ones by itself. Teach it again, or let it learn every week."));
    }
    if !upload && !fc.promos_query.is_empty() && promos {
        return Err(invalid(
            "This forecast reads its promos from the database. Change them there.",
        ));
    }
    if !upload && !fc.days_off_query.is_empty() && days_off {
        return Err(invalid(
            "This forecast reads its days off from the database. Change them there.",
        ));
    }
    fits(&[&req.days_off_csv])?;
    if days_off {
        forecast::read_days_off(&req.days_off_csv)
            .map_err(|e| invalid(format!("{}.", capital(&e))))?;
    }
    if req.orders_csv.is_empty() && !lists_only {
        return Err(invalid("Give the newer orders as a CSV file."));
    }
    fits(&[&req.orders_csv, &req.visits_csv, &req.promos_csv])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message<T>(r: Result<T>) -> String {
        r.err().map(|e| e.message).unwrap_or_default()
    }

    #[test]
    fn how_far_back_to_look_is_checked() {
        let look = |question: &str, days: [i64; 4]| {
            message(check_look(&Forecast {
                question: question.into(),
                recent_days: days[0],
                longer_days: days[1],
                average_days: days[2],
                ahead_days: days[3],
                ..blank()
            }))
        };
        assert_eq!(look("", [0; 4]), "");
        assert_eq!(look("chance", [30, 90, 365, 7]), "");
        assert!(look("", [30, 0, 0, 0]).starts_with("How far back to look is set"));
        assert_eq!(
            look("chance", [-1, 0, 0, 0]),
            "The days to look back can't be negative."
        );
        assert_eq!(
            look("chance", [5, 0, 0, 0]),
            "The recent window is 5 days; pick 7 to 180."
        );
        assert_eq!(
            look("amount", [0, 0, 0, 32]),
            "A solution can ask about the next 1 to 31 days."
        );
    }

    #[test]
    fn only_a_database_is_learned_from_again_and_again() {
        assert_eq!(message(check_repeat(0, true, "orders")), "");
        assert_eq!(message(check_repeat(3600, false, "orders")), "");
        assert!(message(check_repeat(3600, true, "history")).contains("Read the history from"));
        assert!(message(check_repeat(60, false, "orders")).starts_with("Keep learning every hour"));
    }

    #[test]
    fn renewing_says_what_is_missing() {
        let csv = b"date,name\n2026-01-01,New year\n".to_vec();
        let upload = blank();
        let queried = Forecast {
            driver: "postgres".into(),
            days_off_query: "SELECT 1".into(),
            ..blank()
        };
        let asks = |orders: &str, days_off: &[u8]| pb::RenewVisitForecastRequest {
            orders_csv: orders.into(),
            days_off_csv: days_off.to_vec(),
            ..Default::default()
        };
        assert_eq!(message(can_renew(&upload, &asks("a", &[]))), "");
        assert_eq!(message(can_renew(&upload, &asks("", &csv))), "");
        assert_eq!(
            message(can_renew(&upload, &asks("", &[]))),
            "Give the newer orders as a CSV file."
        );
        assert!(message(can_renew(&queried, &asks("a", &[]))).contains("by itself"));
        assert!(message(can_renew(&queried, &asks("", &csv))).contains("its days off from"));
    }
}
