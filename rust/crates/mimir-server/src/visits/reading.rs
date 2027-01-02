// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The `VisitService` calls that read a forecast's orders or a history's
//! records and work them out, as internal/api's visitresults.go and
//! historymodels.go do: `GetForecastCustomer`, the results of
//! `GetVisitPlanResults`, `PeekHistory` and `CheckHistory`. Tables come
//! from the forecast's files, from uploads, or from a query on the
//! team's database (see `sampling.rs`).

use std::collections::HashMap;
use std::sync::Arc;

use kakarot::{Code, Ctx, Error, Result};
use mimir_api::mimir::v1 as pb;
use mimir_store as tables;
use serde_json::Value;
use stormbreaker::driver::postgres::AsyncPgDb;

use super::forecast::{self, History, MAX_PROMOS};
use super::history::{self, Spec};
use super::records::{self, capital, PLAINLY};
use super::results::{self, Person};
use super::sampling::{Queried, Source};
use super::service::{caller, from_history, invalid, Visits};
use super::{example, store};
use crate::auth::{failed_precondition, internal, Principal, DATABASE_QUERY};
use crate::connections::store as saved;
use crate::connections::{conns, fetch, own, source};
use crate::datasets::tidy;
use crate::files;
use crate::settings::daysoff::{self, DayOff, MAX_DAYS_OFF};
use crate::settings::{CompanyDaysOff, DAYS_OFF_QUERY, DAYS_OFF_UPLOAD, KEY_COMPANY_DAYS_OFF};

/// Go's `peekRows`: how many rows `PeekHistory` shows of each table.
const PEEK_ROWS: usize = 6;
/// Go's `maxCSVBytes` (`training.MaxTableBytes`).
pub(super) const MAX_CSV_BYTES: usize = 64 << 20;
/// The most lists a history reads (Go's `history.MaxLogs` was 3).
use super::places::{self, Read, MAX_LOGS};
/// The months a model from a history may learn from: Go's
/// `minHistoryMonths` and `maxHistoryMonths`.
const MIN_HISTORY_MONTHS: i64 = 6;
const MAX_HISTORY_MONTHS: i64 = 60;

/// How many of a plan's salespeople are read at a time for its results:
/// each has a few hundred visits, with about a kilobyte on each.
const AT_ONCE: usize = 10;
/// How often they are read from the start when the plan is made again
/// meanwhile, before the caller is asked to wait.
const TRIES: usize = 3;

pub(super) fn too_big() -> Error {
    invalid(format!(
        "That file is too big. Tables up to {} MB work here; for more, read them from a database.",
        MAX_CSV_BYTES >> 20
    ))
}

pub(super) fn pick_database() -> Error {
    invalid("Pick the database to read from.")
}

pub(super) fn only_admins() -> Error {
    Error::new(Code::FORBIDDEN, "Only admins can connect a database.")
}

/// A query's rows as Go's `dbsource.Result.CSV` writes them.
pub(super) fn write_csv(columns: &[String], rows: &[Vec<String>]) -> Vec<u8> {
    crate::csv::write_all(columns, rows).into_bytes()
}

/// A query's rows, or why they couldn't be read for people.
pub(super) type Rows = (Vec<String>, Vec<Vec<String>>);

/// Go's `checkHistoryMonths`.
pub(super) fn check_history_months(months: i64) -> Result<()> {
    if months != 0 && !(MIN_HISTORY_MONTHS..=MAX_HISTORY_MONTHS).contains(&months) {
        return Err(invalid(format!(
            "Learn from {MIN_HISTORY_MONTHS} to {MAX_HISTORY_MONTHS} months back, or from all of the history."
        )));
    }
    Ok(())
}

/// The `OrderDelay` of a forecast's findings, read as Go's
/// `json.Unmarshal` reads it into an int: the key in any case, 0 when it
/// isn't a whole number.
pub(super) fn order_delay(findings: &Value) -> i64 {
    // Go sets the field from each key that names it, in the order the
    // keys come (a jsonb column keeps them by length, then bytes: the
    // order here for keys of one length); a value that isn't a whole
    // number leaves it as it was.
    let Some(m) = findings.as_object() else {
        return 0;
    };
    m.iter()
        .filter(|(k, _)| forecast::equal_fold(k, "OrderDelay"))
        .fold(0, |delay, (_, v)| v.as_i64().unwrap_or(delay))
}

/// How far back a forecast looks at each customer. Go's `lookOf`.
pub(super) fn look_of(fc: &tables::VisitForecast) -> forecast::Look {
    forecast::Look {
        recent: fc.recent_days,
        longer: fc.longer_days,
        average: fc.average_days,
    }
}

/// Go's `historyTableProto`.
fn table_proto(columns: Vec<String>, rows: Vec<Vec<String>>) -> pb::HistoryTable {
    pb::HistoryTable {
        columns,
        rows: rows
            .into_iter()
            .map(|cells| pb::HistoryRow { cells })
            .collect(),
    }
}

/// Go's `readRecent`: the history, with its promo list when there is
/// one, keeping its last `months` months (0 keeps it all); or why not.
pub fn read_forecast(
    orders: &[u8],
    visits: &[u8],
    promos: &[u8],
    months: i64,
) -> std::result::Result<History, String> {
    let mut h = History::read(orders, visits)?;
    if !promos.is_empty() {
        h.promo_list = forecast::read_promos(promos)?;
    }
    h.recent(months)?;
    Ok(h)
}

/// Go's `addDaysOff`: the days-off list `b` when there is one; none read
/// from a query that was asked for is a list of none; otherwise the
/// company's, when it has some.
pub fn add_days_off(
    h: &mut History,
    b: &[u8],
    asked: bool,
    company: Vec<DayOff>,
) -> std::result::Result<(), String> {
    if b.is_empty() {
        if asked {
            h.days_off = Some(Vec::new());
        } else if !company.is_empty() {
            h.days_off = Some(company);
        }
        return Ok(());
    }
    h.days_off = Some(forecast::read_days_off(b)?);
    Ok(())
}

/// A forecast's tables as CSV, each empty when there is none.
#[derive(Clone, Default)]
pub(super) struct Given {
    pub orders: Vec<u8>,
    pub visits: Vec<u8>,
    pub promos: Vec<u8>,
    pub days_off: Vec<u8>,
}

impl Given {
    pub fn all(&self) -> [&[u8]; 4] {
        [&self.orders, &self.visits, &self.promos, &self.days_off]
    }

    pub fn len(&self) -> usize {
        self.all().iter().map(|t| t.len()).sum()
    }
}

/// The ways a query can fail to give rows, as a forecast tells people.
pub(super) enum Fetch {
    Rows(Rows),
    /// Go's error, without "dbsource: bad query: ".
    Failed(String),
}

impl Visits {
    /// Go's `useConnection`: a saved connection named in a request as the
    /// driver and DSN it reads with; a request without one as it is.
    pub(super) async fn use_connection(
        &self,
        p: &Principal,
        conn: Option<&pb::Connection>,
    ) -> Result<Option<pb::Connection>> {
        let Some(c) = conn else {
            return Ok(None);
        };
        if c.connection_id.is_empty() {
            return Ok(Some(c.clone()));
        }
        let missing = || Error::new(Code::NOT_FOUND, "No such connection.");
        if !crate::accounts::service::valid_id(&c.connection_id) {
            return Err(missing());
        }
        let secrets = self
            .secrets
            .as_ref()
            .ok_or_else(|| internal("connections", "no secret key"))?;
        let db = self.db().await?;
        let saved = match saved::get(&db, secrets, &c.connection_id).await? {
            Some(s) if s.team_id == p.team() => s,
            _ => return Err(missing()),
        };
        if !conns::is_database(&saved.kind) && saved.kind != "webapi" {
            return Err(invalid(format!(
                "{} is storage. Pick a database or a web API.",
                crate::text::go_quote(&saved.name)
            )));
        }
        let (driver, dsn) = conns::source(&saved.kind, &saved.settings, &saved.secret);
        Ok(Some(pb::Connection {
            driver,
            dsn,
            connection_id: saved.id,
        }))
    }

    /// Runs `query` read-only for up to `limit` rows, wanting two columns.
    pub(super) async fn run_query(
        &self,
        driver: &str,
        dsn: &str,
        query: &str,
        limit: usize,
    ) -> Result<Fetch> {
        let ours = self.db.url().and_then(own::OwnDatabase::new);
        match fetch::run(driver, dsn, ours.as_ref(), query, limit, 2, source::TIMEOUT).await {
            Ok(r) => Ok(Fetch::Rows((r.columns, r.rows))),
            Err(why) => Ok(Fetch::Failed(why.of_query())),
        }
    }

    /// Go's `fetchUpTo`: a query's first `limit` rows.
    pub(super) async fn fetch_up_to(
        &self,
        conn: &pb::Connection,
        query: &str,
        limit: usize,
    ) -> Result<Rows> {
        let dsn = conn.dsn.trim();
        self.conns.check_source(&conn.driver, dsn)?;
        match self.run_query(&conn.driver, dsn, query, limit).await? {
            Fetch::Rows(r) => Ok(r),
            Fetch::Failed(msg) => Err(invalid(msg)),
        }
    }

    /// Go's `companyDaysOffNow`: the company's days off for a forecast
    /// without its own; none when they aren't set or can't be read.
    pub(super) async fn company_days_off(&self) -> Result<Vec<DayOff>> {
        let db = self.db().await?;
        let Ok(raw) = crate::settings::store::get(&db, None, KEY_COMPANY_DAYS_OFF).await else {
            return Ok(Vec::new());
        };
        if raw.is_empty() {
            return Ok(Vec::new());
        }
        let c = match serde_json::from_str::<Value>(&raw)
            .map_err(|e| e.to_string())
            .and_then(|v| CompanyDaysOff::from_json(&v))
        {
            Ok(c) => c,
            Err(_) => return Ok(Vec::new()),
        };
        let b = match c.source.as_str() {
            DAYS_OFF_UPLOAD => c.csv.into_bytes(),
            DAYS_OFF_QUERY => {
                let Some(secrets) = self.secrets.as_ref() else {
                    return Ok(Vec::new());
                };
                let conn = match saved::get(&db, secrets, &c.connection_id).await {
                    Ok(Some(conn)) if conns::is_database(&conn.kind) => conn,
                    _ => return Ok(Vec::new()),
                };
                drop(db);
                let (driver, dsn) = conns::source(&conn.kind, &conn.settings, &conn.secret);
                match self
                    .run_query(&driver, &dsn, &c.query, MAX_DAYS_OFF)
                    .await?
                {
                    Fetch::Rows((cols, rows)) => write_csv(&cols, &rows),
                    Fetch::Failed(_) => return Ok(Vec::new()),
                }
            }
            _ => return Ok(Vec::new()),
        };
        Ok(daysoff::read(&b).unwrap_or_default())
    }

    /// Go's `forecastHistory`: a forecast's orders and visits, kept from
    /// the upload or read again by its queries, with its promos and days
    /// off; or why they can't be read, for people.
    pub(super) async fn forecast_history(
        &self,
        fc: &tables::VisitForecast,
    ) -> Result<std::result::Result<History, String>> {
        if from_history(fc) {
            return Ok(Err(
                "This is a model from a history, not from orders and visits.".into(),
            ));
        }
        let dir = std::path::Path::new(&self.data).join("visit_forecasts");
        let file = async |kind: &str| files::read(dir.join(format!("{}.{kind}.csv", fc.id))).await;
        let mut promos = file("promos").await.unwrap_or_default();
        let mut days_off = file("daysoff").await.unwrap_or_default();
        let (orders, visits);
        let mut sampled = None;
        if fc.driver.is_empty() {
            let Ok(o) = file("orders").await else {
                return Ok(Err(
                    "The uploaded orders are gone. Make a new forecast with the files.".into(),
                ));
            };
            orders = o;
            visits = file("visits").await.unwrap_or_default();
        } else {
            let dsn = self.forecast_dsn(fc)?;
            let src = Source {
                driver: &fc.driver,
                dsn: &dsn,
            };
            match self
                .fetch_orders(src, &fc.orders_query, &fc.visits_query)
                .await?
            {
                Ok(o) => {
                    orders = o.orders;
                    visits = o.visits;
                    sampled = o.sampled;
                }
                Err(msg) => {
                    return Ok(Err(format!(
                        "The orders or visits query didn't give rows: {msg}"
                    )))
                }
            }
            if !fc.promos_query.is_empty() {
                match self
                    .run_query(&fc.driver, &dsn, &fc.promos_query, MAX_PROMOS)
                    .await?
                {
                    Fetch::Rows((cols, rows)) => promos = write_csv(&cols, &rows),
                    Fetch::Failed(msg) => {
                        return Ok(Err(format!("The promos query didn't give rows: {msg}")))
                    }
                }
            }
            if !fc.days_off_query.is_empty() {
                match self
                    .run_query(&fc.driver, &dsn, &fc.days_off_query, MAX_DAYS_OFF)
                    .await?
                {
                    Fetch::Rows((cols, rows)) => days_off = write_csv(&cols, &rows),
                    Fetch::Failed(msg) => {
                        return Ok(Err(format!("The days off query didn't give rows: {msg}")))
                    }
                }
            }
        }
        let given = Arc::new(Given {
            orders,
            visits,
            promos,
            days_off,
        });
        let asked = !fc.days_off_query.is_empty();
        self.read_given(fc, &given, sampled, asked).await
    }

    /// Reads a forecast's tables as `fc` says to; or why they can't be
    /// read, for people. `asked` says its days off come from a query, so
    /// that none is a list of none rather than the company's.
    pub(super) async fn read_given(
        &self,
        fc: &tables::VisitForecast,
        given: &Arc<Given>,
        sampled: Option<forecast::Sampled>,
        asked: bool,
    ) -> Result<std::result::Result<History, String>> {
        let (tables, months) = (given.clone(), fc.history_months);
        let read = files::work(given.len(), move || {
            read_forecast(&tables.orders, &tables.visits, &tables.promos, months)
        });
        let mut h = match read.await {
            Ok(h) => h,
            Err(e) => return Ok(Err(capital(&e) + ".")),
        };
        h.look = look_of(fc);
        h.sampled = sampled;
        let company = if given.days_off.is_empty() && !asked {
            self.company_days_off().await?
        } else {
            Vec::new()
        };
        Ok(add_days_off(&mut h, &given.days_off, asked, company)
            .map(|()| h)
            .map_err(|e| capital(&e) + "."))
    }

    /// Go's `GetForecastCustomer`: one customer's orders and visits over
    /// the last year of a forecast's history, and why they are worth a
    /// visit today.
    pub(super) async fn get_forecast_customer(
        &self,
        ctx: Ctx,
        req: pb::GetForecastCustomerRequest,
    ) -> Result<pb::GetForecastCustomerResponse> {
        let id = req.customer_id.trim();
        if id.is_empty() {
            return Err(invalid("Say which customer."));
        }
        let p = caller(&ctx)?;
        let db = self.db().await?;
        let fc = self.forecast_for(&db, p, &req.forecast_id).await?;
        drop(db);
        let h = match self.forecast_history(&fc).await? {
            Ok(h) => h,
            Err(why) => return Err(Error::new(failed_precondition(), why)),
        };
        let (id, lang) = (id.to_owned(), req.language.clone());
        let told = move || results::customer(&h, &id, &lang, example::today());
        Ok(pb::GetForecastCustomerResponse {
            customer: Some(files::aside(told).await),
        })
    }

    /// The results of Go's `GetVisitPlanResults` for a plan made with a
    /// forecast that is there: its visits against the forecast's orders.
    pub(super) async fn plan_results(
        &self,
        plan: &tables::VisitPlan,
        fc: &tables::VisitForecast,
    ) -> Result<pb::VisitPlanResults> {
        let h = match self.forecast_history(fc).await? {
            Ok(h) => h,
            Err(why) => {
                return Ok(pb::VisitPlanResults {
                    problem: why,
                    ..pb::VisitPlanResults::default()
                })
            }
        };
        let delay = order_delay(&fc.findings);
        let people = people_of(&self.db().await?, &plan.id).await?;
        let upload = fc.driver.is_empty();
        let told = move || results::plan(&h, &people, delay, example::today(), upload);
        Ok(files::aside(told).await)
    }

    /// Go's `PeekHistory`: the first rows of the tables of a history,
    /// uploaded, read by a query on the request's connection or on a
    /// connection of their own, or saved data, as the history reads them.
    pub(super) async fn peek_history(
        &self,
        ctx: Ctx,
        mut req: pb::PeekHistoryRequest,
    ) -> Result<pb::PeekHistoryResponse> {
        let p = caller(&ctx)?;
        let n = req.csvs.len().max(req.queries.len());
        if n == 0 || n > MAX_LOGS + 1 || req.sources.len() > MAX_LOGS + 1 {
            return Err(invalid(format!(
                "Give 1 to {} tables to look at.",
                MAX_LOGS + 1
            )));
        }
        let shared = req.connection.as_ref().filter(|_| {
            (0..n).any(|i| {
                let q = req.queries.get(i).map_or("", |q| q.trim());
                !q.is_empty() && history::place_of(req.sources.get(i)).is_empty()
            })
        });
        let conn = self.use_connection(p, shared).await?;
        let mut out = pb::PeekHistoryResponse::default();
        for i in 0..n {
            let q = req.queries.get(i).map_or("", |q| q.trim());
            let place = history::place_of(req.sources.get(i));
            if !place.is_empty() {
                let b = req.csvs.get_mut(i).map(std::mem::take).unwrap_or_default();
                out.tables.push(self.peek_place(p, &place, q, i, b).await?);
                continue;
            }
            if !q.is_empty() {
                let Some(c) = conn.as_ref().filter(|c| !c.driver.is_empty()) else {
                    return Err(pick_database());
                };
                if !p.can(DATABASE_QUERY) {
                    return Err(only_admins());
                }
                let (cols, rows) = self.fetch_up_to(c, q, PEEK_ROWS).await?;
                out.tables.push(peeked(cols, rows));
                continue;
            }
            // Read whole to show its start, so not on the core.
            let b = req.csvs.get_mut(i).map(std::mem::take).unwrap_or_default();
            let table = files::work(b.len(), move || peek_table(&b)).await?;
            out.tables.push(table);
        }
        Ok(out)
    }

    /// The first rows of table `i`, which comes from `place`.
    async fn peek_place(
        &self,
        p: &Principal,
        place: &history::Place,
        query: &str,
        i: usize,
        upload: Vec<u8>,
    ) -> Result<pb::HistoryTable> {
        if !upload.is_empty() {
            return Err(invalid(
                "Give each history one way: a file or a database query.",
            ));
        }
        let what = format!("list {}", i + 1);
        let db = self.db().await?;
        if !place.dataset_id.is_empty() {
            let b = self
                .saved_rows(&db, p.team(), &what, &place.dataset_id, MAX_CSV_BYTES)
                .await?
                .map_err(invalid)?;
            drop(db);
            return files::work(b.len(), move || peek_table(&b)).await;
        }
        if query.is_empty() {
            return Err(invalid(format!(
                "Say what to read of the {what}: a query, or the path of a file in storage."
            )));
        }
        if !p.can(DATABASE_QUERY) {
            return Err(only_admins());
        }
        let opened = self
            .open_place(&db, p.team(), &what, &place.connection_id)
            .await?
            .map_err(invalid)?;
        drop(db);
        match opened {
            places::Opened::Query { driver, dsn } => {
                let c = pb::Connection {
                    driver,
                    dsn,
                    connection_id: place.connection_id.clone(),
                };
                let (cols, rows) = self.fetch_up_to(&c, query, PEEK_ROWS).await?;
                Ok(peeked(cols, rows))
            }
            places::Opened::Storage(conn) => {
                let b = places::storage_rows(&conn, query, MAX_CSV_BYTES)
                    .await
                    .map_err(invalid)?;
                files::work(b.len(), move || peek_table(&b)).await
            }
        }
    }

    /// Go's `historyTables`: the tables of a spec, uploaded, read by a
    /// query on `conn` or on a connection of their own, or saved data; the
    /// ones not uploaded first.
    pub(super) async fn history_tables(
        &self,
        p: &Principal,
        spec: &Spec,
        csvs: Vec<Vec<u8>>,
        details: Vec<u8>,
        conn: Option<&pb::Connection>,
    ) -> Result<(Vec<Vec<u8>>, Vec<u8>)> {
        one_way(spec, &csvs, &details)?;
        places::check(spec).map_err(invalid)?;
        if places::any_query(spec) && !p.can(DATABASE_QUERY) {
            return Err(only_admins());
        }
        let mut read = Queried::default();
        if places::reads_again(spec) {
            let shared = conn.filter(|c| !c.driver.is_empty());
            if places::any_shared(spec) {
                let Some(c) = shared else {
                    return Err(pick_database());
                };
                self.conns.check_source(&c.driver, c.dsn.trim())?;
            }
            let src = shared.map(|c| Source {
                driver: &c.driver,
                dsn: c.dsn.trim(),
            });
            read = self
                .sample_history(src, p.team(), spec)
                .await?
                .map_err(|m| invalid(m.told()))?;
        }
        gather(spec, csvs, details, read)
    }

    /// Go's `CheckHistory`: reads a history as a spec says and shows what
    /// it holds and the examples a model would learn from, without
    /// keeping anything.
    pub(super) async fn check_history(
        &self,
        ctx: Ctx,
        req: pb::CheckHistoryRequest,
    ) -> Result<pb::CheckHistoryResponse> {
        let p = caller(&ctx)?;
        let spec = spec_of(req.spec.as_ref())?;
        let months = i64::from(req.history_months);
        check_history_months(months)?;
        let conn = self.use_connection(p, req.connection.as_ref()).await?;
        let (logs, det) = self
            .history_tables(p, &spec, req.log_csvs, req.details_csv, conn.as_ref())
            .await?;
        let size = logs.iter().map(Vec::len).sum::<usize>() + det.len();
        files::work(size, move || {
            checked(&spec, months, &logs, &det, example::today())
        })
        .await
    }
}

/// A plan's salespeople by name, with what its results need of them. A row
/// holds every word about each visit, so no more than [`AT_ONCE`] rows are
/// held at a time, and they are cut down and freed beside the core.
async fn people_of(db: &AsyncPgDb, plan: &str) -> Result<Vec<Person>> {
    for _ in 0..TRIES {
        if let Some(people) = people_as_made(db, plan).await? {
            return Ok(people);
        }
    }
    let why = "This plan is being made again. Look at its results again in a moment.";
    Err(Error::new(Code::UNAVAILABLE, why))
}

/// The same, or None when the plan was made again before all were read.
async fn people_as_made(db: &AsyncPgDb, plan: &str) -> Result<Option<Vec<Person>>> {
    let ids = store::plan_people_ids(db, plan).await?;
    let mut people = Vec::with_capacity(ids.len());
    for ids in ids.chunks(AT_ONCE) {
        let rows = store::plan_people_by_id(db, ids).await?;
        let ids = ids.to_vec();
        let Some(read) = files::aside(move || in_order(&ids, rows)).await else {
            files::let_go(people);
            return Ok(None);
        };
        people.extend(read);
    }
    Ok(Some(people))
}

/// What the results need of these rows, in the order of `ids`. None when one
/// is missing: making a plan again gives its salespeople new rows.
fn in_order(ids: &[String], rows: Vec<tables::VisitPlanSalesperson>) -> Option<Vec<Person>> {
    let mut rows: HashMap<_, _> = rows.into_iter().map(|sp| (sp.id.clone(), sp)).collect();
    let person = |id: &String| {
        let sp = rows.remove(id)?;
        Some(Person::new(sp.salesperson_id, sp.name, &sp.detail))
    };
    ids.iter().map(person).collect()
}

/// The spec of a `CheckHistory` request, read plainly, or why it can't
/// be used.
pub(super) fn spec_of(p: Option<&pb::HistorySpec>) -> Result<Spec> {
    let mut spec = history::spec_from_proto(p);
    spec.reads = PLAINLY;
    spec.check()
        .map_err(|e| invalid(format!("{}.", capital(&e))))?;
    Ok(spec)
}

/// The first half of Go's `historyTables`: each table comes one way.
fn one_way(spec: &Spec, csvs: &[Vec<u8>], details: &[u8]) -> Result<()> {
    if spec.logs.len() > MAX_LOGS || csvs.len() > MAX_LOGS {
        return Err(invalid(format!("Use at most {MAX_LOGS} lists.")));
    }
    for i in 0..spec.logs.len() {
        let placed = places::read_of(spec, i as i64) != Read::Upload;
        if placed && csvs.get(i).is_some_and(|b| !b.is_empty()) {
            return Err(invalid(
                "Give each history one way: a file or a database query.",
            ));
        }
    }
    if spec.details.is_some() {
        if places::read_of(spec, -1) != Read::Upload && !details.is_empty() {
            return Err(invalid(
                "Give the details one way: a file or a database query.",
            ));
        }
    }
    Ok(())
}

/// The rest of Go's `historyTables`: each table, read by its query or
/// uploaded, or why one is missing.
fn gather(
    spec: &Spec,
    mut csvs: Vec<Vec<u8>>,
    details: Vec<u8>,
    mut read: Queried,
) -> Result<(Vec<Vec<u8>>, Vec<u8>)> {
    let mut logs = Vec::with_capacity(spec.logs.len());
    let mut whole = read.whole;
    for (i, l) in spec.logs.iter().enumerate() {
        let b = if places::read_of(spec, i as i64) != Read::Upload {
            read.logs
                .get_mut(i)
                .and_then(Option::take)
                .unwrap_or_default()
        } else if let Some(b) = csvs.get_mut(i).filter(|b| !b.is_empty()) {
            if b.len() > MAX_CSV_BYTES {
                return Err(too_big());
            }
            whole += b.len();
            if whole > places::MAX_TOTAL_BYTES {
                return Err(invalid(places::too_much()));
            }
            std::mem::take(b)
        } else {
            let name = if l.name.is_empty() {
                "history"
            } else {
                &l.name
            };
            return Err(invalid(format!(
                "Bring the {name}: a file or a database query."
            )));
        };
        logs.push(b);
    }
    let mut det = Vec::new();
    if spec.details.is_some() {
        if places::read_of(spec, -1) != Read::Upload {
            det = read.details.unwrap_or_default();
        } else if details.len() > MAX_CSV_BYTES {
            return Err(too_big());
        } else if whole + details.len() > places::MAX_TOTAL_BYTES {
            return Err(invalid(places::too_much()));
        } else if !details.is_empty() {
            det = details;
        } else {
            return Err(invalid(
                "Bring the details table, or leave the details out.",
            ));
        }
    }
    Ok((logs, det))
}

/// The end of Go's `CheckHistory`: the history read as `spec` says over
/// its last `months` months, what it holds, and the examples a model
/// would learn from on `today`.
fn checked(
    spec: &Spec,
    months: i64,
    logs: &[Vec<u8>],
    det: &[u8],
    today: i64,
) -> Result<pb::CheckHistoryResponse> {
    let mut read_spec = spec.clone();
    read_spec.months = months;
    let h = records::History::read(&read_spec, logs, det, today)
        .map_err(|e| invalid(format!("{}.", capital(&e))))?;
    let found = h.find(today);
    let mut out = pb::CheckHistoryResponse::default();
    let mut findings = findings_proto(&found, spec);
    if found.problem.is_empty() {
        match h.peek_examples(today) {
            Err(e) => findings.problem = capital(&e) + ".",
            Ok(ex) => {
                findings.examples = ex.rows as i64;
                findings.dates = ex.dates as i32;
                findings.step_days = ex.step as i32;
                findings.happened = ex.happened;
                findings.leaks = ex.leaks;
                let mut sample = ex.sample.into_iter();
                let header = sample.next().unwrap_or_default();
                out.sample = Some(table_proto(header, sample.collect()));
            }
        }
    }
    out.findings = Some(findings);
    Ok(out)
}

/// A query's first rows as `PeekHistory` shows them, tidied as a history
/// reads them.
fn peeked(cols: Vec<String>, mut rows: Vec<Vec<String>>) -> pb::HistoryTable {
    let b = write_csv(&cols, &rows);
    if let Ok((_, tidied)) = daysoff::read_csv(&tidy::read(&b, true, &[]).csv) {
        rows = tidied;
    }
    table_proto(cols, rows)
}

/// One uploaded table as `PeekHistory` shows it: its first rows.
fn peek_table(b: &[u8]) -> Result<pb::HistoryTable> {
    if b.len() > MAX_CSV_BYTES {
        return Err(too_big());
    }
    if b.is_empty() {
        return Ok(pb::HistoryTable::default());
    }
    let (header, mut rows) = daysoff::read_csv(&tidy::read(b, false, &[]).csv)
        .map_err(|e| invalid(format!("{}.", capital(&e))))?;
    rows.truncate(PEEK_ROWS);
    Ok(table_proto(header, rows))
}

/// Go's `historyFindingsProto`.
fn findings_proto(f: &records::Findings, spec: &Spec) -> pb::HistoryFindings {
    let mut out = pb::HistoryFindings {
        from: f.from.clone(),
        to: f.to.clone(),
        days: f.days as i32,
        entities: f.entities as i32,
        detail_rows: f.detail_rows as i32,
        need_days: f.need_days as i32,
        ready_on: f.ready_on.clone(),
        problem: f.problem.clone(),
        rows: f.rows.iter().map(|&n| n as i32).collect(),
        skipped: f.skipped.iter().map(|&n| n as i32).collect(),
        fixes: f
            .fixes
            .iter()
            .map(|x| pb::HistoryFix {
                kind: x.kind.clone(),
                days: x.days as i32,
                dates: x.dates as i32,
            })
            .collect(),
        ..pb::HistoryFindings::default()
    };
    if spec.logs.len() > 1 {
        out.newest.clone_from(&f.newest);
    }
    history::lists_proto(&mut out, spec);
    out
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::visits::sampling::queries;
    use kinetio_http::protobuf::Message;

    /// Where two JSON answers first differ, numbers compared as numbers;
    /// None when they are the same.
    fn differ(path: &str, a: &Value, b: &Value) -> Option<String> {
        match (a, b) {
            (Value::Number(x), Value::Number(y)) => {
                let (x, y) = (x.as_f64().unwrap(), y.as_f64().unwrap());
                (x != y).then(|| format!("{path}: {x} != {y}"))
            }
            (Value::Object(x), Value::Object(y)) => {
                for k in x.keys().chain(y.keys()) {
                    let n = Value::Null;
                    let d = differ(
                        &format!("{path}.{k}"),
                        x.get(k).unwrap_or(&n),
                        y.get(k).unwrap_or(&n),
                    );
                    if d.is_some() {
                        return d;
                    }
                }
                None
            }
            (Value::Array(x), Value::Array(y)) => {
                if x.len() != y.len() {
                    return Some(format!("{path}: {} items != {}", x.len(), y.len()));
                }
                x.iter()
                    .zip(y)
                    .enumerate()
                    .find_map(|(i, (x, y))| differ(&format!("{path}[{i}]"), x, y))
            }
            _ => (a != b).then(|| format!("{path}: {a} != {b}")),
        }
    }

    fn json_of<M: Message>(m: &M) -> Value {
        serde_json::from_slice(&m.encode_json_to_vec()).unwrap()
    }

    fn keep_lines(b: &[u8], n: i64) -> Vec<u8> {
        if n <= 0 {
            return b.to_vec();
        }
        let mut out = Vec::new();
        for line in b.split_inclusive(|&c| c == b'\n').take(n as usize) {
            out.extend_from_slice(line);
        }
        out
    }

    fn text(v: &Value, k: &str) -> Vec<u8> {
        v[k].as_str().unwrap_or("").as_bytes().to_vec()
    }

    /// Go's code names for the codes these calls answer with.
    fn go_code(e: &Error) -> String {
        match e.code.name() {
            "invalid" => "invalid_argument".into(),
            "forbidden" => "permission_denied".into(),
            n => n.into(),
        }
    }

    /// testdata/visit_results.json holds Go's own answers for forecasts
    /// read from many tables: the example on many days, cut short, and
    /// made up ones written the many ways tables come; for each, why it
    /// can't be read, or some customers' stories (GetForecastCustomer)
    /// and how made up plans went (GetVisitPlanResults).
    #[test]
    fn forecasts_answer() {
        let all: Value =
            serde_json::from_str(include_str!("../../testdata/visit_results.json")).unwrap();
        let (mut customers, mut plans, mut problems) = (0, 0, 0);
        for c in all["cases"].as_array().unwrap() {
            let name = c["name"].as_str().unwrap();
            let (mut orders, mut visits, mut promos, mut days_off) = (
                text(c, "orders"),
                text(c, "visits"),
                text(c, "promos"),
                text(c, "days_off"),
            );
            if let Some(day) = c["example"].as_i64() {
                let lines = c["lines"].as_i64().unwrap_or(0);
                let (o, v, p) = example::orders(day);
                orders = keep_lines(&o, lines);
                visits = keep_lines(&v, lines);
                promos = if c["no_promos"].as_bool().unwrap_or(false) {
                    Vec::new()
                } else {
                    p
                };
            }
            if let Some(day) = c["example_days_off"].as_i64() {
                days_off = example::days_off(day);
            }
            let company = daysoff::read(&text(c, "company")).unwrap_or_default();
            let look = &c["look"];
            let got = read_forecast(&orders, &visits, &promos, c["months"].as_i64().unwrap())
                .and_then(|mut h| {
                    h.look = forecast::Look {
                        recent: look[0].as_i64().unwrap(),
                        longer: look[1].as_i64().unwrap(),
                        average: look[2].as_i64().unwrap(),
                    };
                    let asked = c["asked"].as_bool().unwrap_or(false);
                    add_days_off(&mut h, &days_off, asked, company)?;
                    Ok(h)
                });
            let h = match got {
                Err(e) => {
                    assert_eq!(
                        capital(&e) + ".",
                        c["problem"].as_str().unwrap_or("(none)"),
                        "{name}"
                    );
                    problems += 1;
                    continue;
                }
                Ok(h) => {
                    assert!(c["problem"].is_null(), "{name}: Go says {}", c["problem"]);
                    h
                }
            };
            for k in c["customers"].as_array().unwrap() {
                let id = k["id"].as_str().unwrap();
                let got = results::customer(
                    &h,
                    id,
                    k["lang"].as_str().unwrap(),
                    k["now"].as_i64().unwrap(),
                );
                if let Some(d) = differ("", &json_of(&got), &k["out"]) {
                    panic!("{name} customer {id}: {d}");
                }
                customers += 1;
            }
            for (i, pl) in c["plans"].as_array().unwrap().iter().enumerate() {
                let people: Vec<Person> = pl["people"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|p| {
                        let word = |k: &str| p[k].as_str().unwrap().to_owned();
                        Person::new(word("id"), word("name"), &p["detail"])
                    })
                    .collect();
                let got = results::plan(
                    &h,
                    &people,
                    pl["delay"].as_i64().unwrap(),
                    pl["today"].as_i64().unwrap(),
                    pl["upload"].as_bool().unwrap(),
                );
                if let Some(d) = differ("", &json_of(&got), &pl["out"]) {
                    panic!("{name} plan {i}: {d}");
                }
                plans += 1;
            }
        }
        assert!(
            customers > 500 && plans > 200 && problems > 20,
            "{customers} {plans} {problems}"
        );
    }

    #[test]
    fn people_are_told_in_the_order_asked_for_or_not_at_all() {
        let row = |id: &str| tables::VisitPlanSalesperson {
            id: id.into(),
            create_time: chrono::Utc::now(),
            plan_id: "plan".into(),
            salesperson_id: format!("S-{id}"),
            name: "Ana".into(),
            area: String::new(),
            search_text: String::new(),
            customers: 0,
            visits: 1,
            km: 0.0,
            covered: 0.0,
            likely_left: 0,
            problem: String::new(),
            need_look: false,
            detail: serde_json::json!({
                "days": [{"date": "2026-03-02", "visits": [{"id": id, "priority": 0.5}]}],
                "left": [{"id": "C-9", "name": "Toko", "priority": 0.1}],
            }),
            work_days: 1,
            days_off: Value::Null,
        };
        let ids = |of: &[&str]| -> Vec<String> { of.iter().map(|&id| id.into()).collect() };
        let whole = |id: &str| Person::new(format!("S-{id}"), "Ana".into(), &row(id).detail);
        let got = in_order(&ids(&["b", "a"]), vec![row("a"), row("b")]);
        assert_eq!(got, Some(vec![whole("b"), whole("a")]));
        assert_eq!(in_order(&ids(&["a", "gone"]), vec![row("a")]), None);
        assert_eq!(in_order(&[], Vec::new()), Some(Vec::new()));
    }

    /// `PeekHistory` without a connection, as the Go server answers it.
    fn peek_offline(req: &pb::PeekHistoryRequest) -> Result<pb::PeekHistoryResponse> {
        let n = req.csvs.len().max(req.queries.len());
        if n == 0 || n > MAX_LOGS + 1 {
            return Err(invalid(format!(
                "Give 1 to {} tables to look at.",
                MAX_LOGS + 1
            )));
        }
        let mut out = pb::PeekHistoryResponse::default();
        for i in 0..n {
            if !req.queries.get(i).map_or("", |q| q.trim()).is_empty() {
                return Err(pick_database());
            }
            out.tables.push(peek_table(
                req.csvs.get(i).map_or(&[][..], |b| b.as_slice()),
            )?);
        }
        Ok(out)
    }

    /// `CheckHistory` without a connection, as the Go server answers it.
    fn check_offline(
        req: &pb::CheckHistoryRequest,
        today: i64,
    ) -> Result<pb::CheckHistoryResponse> {
        let spec = spec_of(req.spec.as_ref())?;
        let months = i64::from(req.history_months);
        check_history_months(months)?;
        one_way(&spec, &req.log_csvs, &req.details_csv)?;
        if !queries(&spec).is_empty() {
            return Err(pick_database());
        }
        let (logs, det) = (req.log_csvs.clone(), req.details_csv.clone());
        let (logs, det) = gather(&spec, logs, det, Queried::default())?;
        checked(&spec, months, &logs, &det, today)
    }

    /// More than three lists, each its own table, are read and joined by
    /// their id, and each says which columns it gives.
    #[test]
    fn many_lists_are_read() {
        let today = 20815;
        let (invoices, visits, details) = example::history(today);
        let mut logs = Vec::new();
        let mut csvs = Vec::new();
        for i in 0..6 {
            let (name, when, b) = if i % 2 == 0 {
                ("invoices", "date", &invoices)
            } else {
                ("visits", "visit_date", &visits)
            };
            logs.push(serde_json::json!({"name": format!("{name}_{i}"), "when": when, "who": "company_id"}));
            csvs.push(b.clone());
        }
        let measures: Vec<Value> = (0..6)
            .map(|i| serde_json::json!({"agg": "count", "log": i}))
            .collect();
        let req = serde_json::json!({"spec": {
            "details": {"columns": ["category", "branch"], "who": "company_id"},
            "logs": logs, "measures": measures,
            "question": {"aheadDays": 30, "kind": "yes_no"}}});
        let mut r =
            pb::CheckHistoryRequest::decode_json(&serde_json::to_vec(&req).unwrap()).unwrap();
        r.log_csvs = csvs;
        r.details_csv = details;
        let got = check_offline(&r, today).unwrap();
        let f = got.findings.unwrap();
        assert_eq!(f.problem, "");
        assert_eq!(f.rows.len(), 6);
        assert!(f.rows.iter().all(|&n| n > 0));
        assert_eq!(f.newest.len(), 6);
        assert_eq!(f.stale_lists, Vec::<i32>::new());
        assert_eq!(f.column_lists.len(), f.columns.len());
        for i in 0..6 {
            assert!(f.column_lists.contains(&i), "list {i} gives columns");
        }
        assert!(f.examples > 0);
    }

    /// A list from a place of its own can't also be uploaded, and a place is
    /// checked before anything is read.
    #[test]
    fn a_list_comes_one_way() {
        let (invoices, _, _) = example::history(20815);
        let id = "0190a4c8-7d0e-7a52-9a4c-3f2b1e0d9c8b";
        let req = serde_json::json!({"spec": {
            "logs": [{"name": "invoices", "when": "date", "who": "company_id", "from": {"datasetId": id}}],
            "measures": [{"agg": "count"}], "question": {"aheadDays": 30, "kind": "yes_no"}}});
        let mut r =
            pb::CheckHistoryRequest::decode_json(&serde_json::to_vec(&req).unwrap()).unwrap();
        let spec = spec_of(r.spec.as_ref()).unwrap();
        assert_eq!(spec.logs[0].from.dataset_id, id);
        r.log_csvs = vec![invoices];
        let e = one_way(&spec, &r.log_csvs, &[]).unwrap_err();
        assert!(e.message.contains("one way"), "{}", e.message);
    }

    /// testdata/visit_histories.json holds Go's own answers to
    /// `CheckHistory` and `PeekHistory` for uploads: the history example
    /// on several days and cut short, read by many specs (and every way a
    /// spec can be wrong), and made up histories and tables.
    #[test]
    fn histories_answer() {
        let all: Value =
            serde_json::from_str(include_str!("../../testdata/visit_histories.json")).unwrap();
        let today = all["today"].as_i64().unwrap();
        let (mut answers, mut errors, mut skipped) = (0, 0, 0);
        for c in all["cases"].as_array().unwrap() {
            let name = c["name"].as_str().unwrap();
            if c["code"] == "marshal" {
                // Go can't send cells that aren't UTF-8.
                skipped += 1;
                continue;
            }
            let tables: Vec<Vec<u8>> = match c["example"].as_i64() {
                Some(day) => {
                    let lines = c["lines"].as_i64().unwrap_or(0);
                    let (a, b, d) = example::history(day);
                    vec![
                        keep_lines(&a, lines),
                        keep_lines(&b, lines),
                        keep_lines(&d, lines),
                    ]
                }
                None => Vec::new(),
            };
            let picked: Option<Vec<Vec<u8>>> = c["tables"].as_array().map(|ts| {
                ts.iter()
                    .map(|i| {
                        usize::try_from(i.as_i64().unwrap())
                            .map_or(Vec::new(), |i| tables[i].clone())
                    })
                    .collect()
            });
            let texts: Option<Vec<Vec<u8>>> = c["texts"].as_array().map(|ts| {
                ts.iter()
                    .map(|t| t.as_str().unwrap().as_bytes().to_vec())
                    .collect()
            });
            let req = serde_json::to_vec(&c["req"]).unwrap();
            let got = if c["method"] == "check" {
                let mut r = pb::CheckHistoryRequest::decode_json(&req).unwrap();
                if let Some(ts) = picked {
                    r.log_csvs = ts;
                }
                if let Some(d) = c["details"].as_u64().filter(|&d| d > 0) {
                    r.details_csv = tables[d as usize - 1].clone();
                }
                if let Some(ts) = texts {
                    r.log_csvs = ts;
                    r.details_csv = text(c, "details_text");
                }
                check_offline(&r, today).map(|o| json_of(&o))
            } else {
                let mut r = pb::PeekHistoryRequest::decode_json(&req).unwrap();
                if let Some(ts) = picked.or(texts) {
                    r.csvs = ts;
                }
                peek_offline(&r).map(|o| json_of(&o))
            };
            match got {
                Ok(mut v) => {
                    // What each list gives is new since Go: the rest is as
                    // Go answered.
                    if let Some(f) = v.get_mut("findings").and_then(Value::as_object_mut) {
                        for k in ["columnLists", "newest", "staleLists"] {
                            f.remove(k);
                        }
                    }
                    assert!(
                        c["code"].is_null(),
                        "{name}: Go says {} {}",
                        c["code"],
                        c["message"]
                    );
                    if let Some(d) = differ("", &v, &c["out"]) {
                        panic!("{name}: {d}");
                    }
                    answers += 1;
                }
                Err(e) => {
                    assert_eq!(
                        (go_code(&e), e.message.clone()),
                        (
                            c["code"].as_str().unwrap_or("(none)").to_owned(),
                            c["message"].as_str().unwrap_or("").to_owned()
                        ),
                        "{name}"
                    );
                    errors += 1;
                }
            }
        }
        assert!(
            answers > 100 && errors > 50 && skipped <= 1,
            "{answers} {errors} {skipped}"
        );
    }

    /// testdata/visit_amounts.json holds what Go's `parseAmount` and
    /// `ParseDay` make of many cells.
    #[test]
    fn amounts_and_days_read() {
        let all: Value =
            serde_json::from_str(include_str!("../../testdata/visit_amounts.json")).unwrap();
        for a in all["amounts"].as_array().unwrap() {
            let s = a["s"].as_str().unwrap();
            let got = forecast::parse_amount(s);
            let want = if a["nan"].as_bool().unwrap_or(false) {
                Some(f64::NAN)
            } else if let Some(i) = a["inf"].as_i64() {
                Some(i as f64 * f64::INFINITY)
            } else {
                a["v"].as_f64()
            };
            let same = match (got, want) {
                (Some(x), Some(y)) => x == y || (x.is_nan() && y.is_nan()),
                (None, None) => true,
                _ => false,
            };
            assert!(same, "{s:?}: {got:?} != {want:?}");
        }
        for d in all["days"].as_array().unwrap() {
            let s = d["s"].as_str().unwrap();
            assert_eq!(daysoff::parse_day(s.trim()), d["d"].as_i64(), "{s:?}");
        }
    }

    #[test]
    fn order_delay_is_read() {
        let d = |v: Value| order_delay(&v);
        assert_eq!(d(serde_json::json!({"OrderDelay": 3})), 3);
        assert_eq!(d(serde_json::json!({"orderdelay": 4})), 4);
        // Keys come in order; the last that names the field wins, and one
        // that isn't a whole number leaves it as it was.
        assert_eq!(d(serde_json::json!({"OrderDelay": 3, "orderDelay": 5})), 5);
        assert_eq!(
            d(serde_json::json!({"OrderDelay": 2, "orderdelay": 1.5})),
            2
        );
        assert_eq!(d(serde_json::json!({"OrderDelay": "7"})), 0);
        assert_eq!(d(serde_json::json!([])), 0);
    }
}
