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
//! team's database, read the way internal/sample reads one when every
//! row is kept; a query that gives more rows than that is passed to the
//! Go server, which samples them.

use kakarot::{Code, Ctx, Error, Result};
use mimir_api::mimir::v1 as pb;
use mimir_store as tables;
use serde_json::Value;

use super::forecast::{self, go_lower, History, GO_PANICS, MAX_PROMOS};
use super::history::{self, Spec};
use super::records::{self, capital, PLAINLY};
use super::results::{self, Person};
use super::service::{caller, from_history, invalid, Visits};
use super::{example, store};
use crate::auth::{failed_precondition, internal, Principal, DATABASE_QUERY};
use crate::connections::store as saved;
use crate::connections::{conns, fetch, own, source};
use crate::datasets::tidy;
use crate::files;
use crate::front::pass_to_go;
use crate::settings::daysoff::{self, DayOff, MAX_DAYS_OFF};
use crate::settings::{CompanyDaysOff, DAYS_OFF_QUERY, DAYS_OFF_UPLOAD, KEY_COMPANY_DAYS_OFF};

/// Go's `peekRows`: how many rows `PeekHistory` shows of each table.
const PEEK_ROWS: usize = 6;
/// Go's `maxCSVBytes` (`training.MaxTableBytes`).
const MAX_CSV_BYTES: usize = 64 << 20;
/// Go's `training.MaxRows`: the most rows a forecast's queries keep
/// before the newest are sampled.
const MAX_ROWS: usize = 1_000_000;
/// internal/sample's `minKeep`: a query for a history keeps every row up
/// to this many, whatever the memory; past it the Go server works out
/// whether they fit.
const SAMPLE_ALL: usize = 10_000;
/// Go's `history.MaxLogs`.
const MAX_LOGS: usize = 3;
/// The months a model from a history may learn from: Go's
/// `minHistoryMonths` and `maxHistoryMonths`.
const MIN_HISTORY_MONTHS: i64 = 6;
const MAX_HISTORY_MONTHS: i64 = 60;

fn too_big() -> Error {
    invalid(format!(
        "That file is too big. Tables up to {} MB work here; for more, read them from a database.",
        MAX_CSV_BYTES >> 20
    ))
}

fn pick_database() -> Error {
    invalid("Pick the database to read from.")
}

fn only_admins() -> Error {
    Error::new(Code::FORBIDDEN, "Only admins can connect a database.")
}

/// A query's rows as Go's `dbsource.Result.CSV` writes them.
fn write_csv(columns: &[String], rows: &[Vec<String>]) -> Vec<u8> {
    crate::csv::write_all(columns, rows).into_bytes()
}

/// A query's rows, or why they couldn't be read for people.
type Rows = (Vec<String>, Vec<Vec<String>>);

/// Go's `sample.index`.
fn index(cols: &[String], name: &str) -> Option<usize> {
    if name.is_empty() {
        return None;
    }
    cols.iter()
        .position(|c| forecast::equal_fold(c.trim(), name.trim()))
}

/// internal/sample's copies: once an id column is found (named like one,
/// its values nearly all different), exact copies of a row are left out.
/// `who` is the column the rows are sampled by, never the id.
fn drop_copies(cols: &[String], rows: Vec<Vec<String>>, who: &str) -> Vec<Vec<String>> {
    if rows.len() < 20 {
        return rows;
    }
    let wi = index(cols, who);
    let id = cols.iter().enumerate().position(|(i, c)| {
        let n = go_lower(c.trim());
        if Some(i) == wi || !(n == "id" || n.ends_with("id") || n == "uuid" || n.ends_with("_uuid"))
        {
            return false;
        }
        let mut vals = std::collections::HashSet::with_capacity(rows.len());
        for r in &rows {
            let v = r.get(i).map_or("", String::as_str);
            if v.is_empty() {
                return false;
            }
            vals.insert(v);
        }
        vals.len() as f64 >= 0.98 * rows.len() as f64
    });
    if id.is_none() {
        return rows;
    }
    let mut seen = std::collections::HashSet::with_capacity(rows.len());
    rows.into_iter()
        .filter(|r| seen.insert(r.clone()))
        .collect()
}

/// Go's `checkHistoryMonths`.
fn check_history_months(months: i64) -> Result<()> {
    if months != 0 && !(MIN_HISTORY_MONTHS..=MAX_HISTORY_MONTHS).contains(&months) {
        return Err(invalid(format!(
            "Learn from {MIN_HISTORY_MONTHS} to {MAX_HISTORY_MONTHS} months back, or from all of the history."
        )));
    }
    Ok(())
}

/// Go's `sampledBy`.
fn sampled_by(spec: &Spec) -> usize {
    for k in 0..spec.who().len() {
        let mut all = spec
            .details
            .as_ref()
            .is_none_or(|d| d.query.is_empty() || !spec.who_at(-1, k).is_empty());
        for (i, l) in spec.logs.iter().enumerate() {
            all = all && (l.query.is_empty() || !spec.who_at(i as i64, k).is_empty());
        }
        if all {
            return k;
        }
    }
    0
}

/// The `OrderDelay` of a forecast's findings, read as Go's
/// `json.Unmarshal` reads it into an int: the key in any case, 0 when it
/// isn't a whole number.
fn order_delay(findings: &Value) -> i64 {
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

/// Whether every table given is UTF-8, as this server reads tables. Go
/// reads the others byte by byte, and fails to send what holds them.
fn all_utf8<'a>(tables: impl IntoIterator<Item = &'a [u8]>) -> bool {
    tables.into_iter().all(|b| std::str::from_utf8(b).is_ok())
}

/// The answer for tables that aren't UTF-8: the Go server's.
const NOT_UTF8: &str = "A table that isn't UTF-8 is read by the Go server.";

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

/// The ways a query can fail to give rows, as a forecast tells people.
enum Fetch {
    Rows(Rows),
    /// Go's error, without "dbsource: bad query: ".
    Failed(String),
}

impl Visits {
    /// Go's `useConnection`: a saved connection named in a request as the
    /// driver and DSN it reads with; a request without one as it is.
    async fn use_connection(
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
            .ok_or_else(|| internal("connections", "no secret key yet: the Go server makes it"))?;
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
    /// A database dbio doesn't read is passed to the Go server.
    async fn run_query(
        &self,
        ctx: &Ctx,
        driver: &str,
        dsn: &str,
        query: &str,
        limit: usize,
    ) -> Result<Fetch> {
        if driver != "postgres" && driver != "mysql" {
            return Err(pass_to_go(
                ctx,
                "Reading this kind of database isn't served here yet.",
            ));
        }
        let ours = self.db.url().and_then(own::OwnDatabase::new);
        match fetch::run(driver, dsn, ours.as_ref(), query, limit, 2, source::TIMEOUT).await {
            Ok(r) => Ok(Fetch::Rows((r.columns, r.rows))),
            Err(source::Failure::Bad(msg)) => Ok(Fetch::Failed(msg)),
            Err(source::Failure::TimedOut) => Ok(Fetch::Failed("context deadline exceeded".into())),
            Err(source::Failure::NotHere(why)) => Err(pass_to_go(
                ctx,
                &format!("Reading this database isn't served here yet ({why})."),
            )),
        }
    }

    /// Go's `checkSource` for a query people run: never this server's own
    /// database. Other drivers than dbio's are passed to the Go server,
    /// which also checks their files.
    fn check_source(&self, ctx: &Ctx, driver: &str, dsn: &str) -> Result<()> {
        if driver != "postgres" && driver != "mysql" {
            return Err(pass_to_go(
                ctx,
                "Reading this kind of database isn't served here yet.",
            ));
        }
        if driver == "postgres" {
            if let Some(ours) = self.db.url() {
                if own::is_own_database(ours, dsn.trim()) {
                    return Err(invalid(
                        "That is this server's own database. Point at another database.",
                    ));
                }
            }
        }
        Ok(())
    }

    /// Go's `fetchUpTo`: a query's first `limit` rows.
    async fn fetch_up_to(
        &self,
        ctx: &Ctx,
        conn: &pb::Connection,
        query: &str,
        limit: usize,
    ) -> Result<Rows> {
        let dsn = conn.dsn.trim();
        self.check_source(ctx, &conn.driver, dsn)?;
        match self.run_query(ctx, &conn.driver, dsn, query, limit).await? {
            Fetch::Rows(r) => Ok(r),
            Fetch::Failed(msg) => Err(invalid(msg)),
        }
    }

    /// Go's `fetchSample` when every row is kept: up to `SAMPLE_ALL` rows,
    /// copies left out. More than that is passed to the Go server, which
    /// works out how many fit and samples them.
    async fn fetch_sample(
        &self,
        ctx: &Ctx,
        conn: &pb::Connection,
        query: &str,
        who: &str,
    ) -> Result<Rows> {
        let (cols, rows) = self.fetch_up_to(ctx, conn, query, SAMPLE_ALL + 1).await?;
        if rows.len() > SAMPLE_ALL {
            return Err(pass_to_go(
                ctx,
                "A query of this many rows is sampled by the Go server.",
            ));
        }
        let rows = drop_copies(&cols, rows, who);
        Ok((cols, rows))
    }

    /// Go's `fetchOrders` when every row is kept: the orders, and the
    /// visits when `vq` is set. More rows than training reads are passed
    /// to the Go server, which keeps the newest.
    async fn fetch_orders(
        &self,
        ctx: &Ctx,
        driver: &str,
        dsn: &str,
        oq: &str,
        vq: &str,
    ) -> Result<std::result::Result<(Vec<u8>, Vec<u8>), String>> {
        let mut out = Vec::new();
        for q in [oq, vq] {
            if q.is_empty() && !out.is_empty() {
                out.push(Vec::new());
                continue;
            }
            let (cols, rows) = match self.run_query(ctx, driver, dsn, q, MAX_ROWS + 1).await? {
                Fetch::Rows(r) => r,
                Fetch::Failed(msg) => return Ok(Err(msg)),
            };
            if rows.len() > MAX_ROWS {
                return Err(pass_to_go(
                    ctx,
                    "A query of this many rows is sampled by the Go server.",
                ));
            }
            let rows = drop_copies(&cols, rows, "");
            out.push(write_csv(&cols, &rows));
        }
        let visits = out.pop().unwrap_or_default();
        let orders = out.pop().unwrap_or_default();
        Ok(Ok((orders, visits)))
    }

    /// Go's `companyDaysOffNow`: the company's days off for a forecast
    /// without its own; none when they aren't set or can't be read.
    async fn company_days_off(&self, ctx: &Ctx) -> Result<Vec<DayOff>> {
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
                    .run_query(ctx, &driver, &dsn, &c.query, MAX_DAYS_OFF)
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
        ctx: &Ctx,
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
        if fc.driver.is_empty() {
            let Ok(o) = file("orders").await else {
                return Ok(Err(
                    "The uploaded orders are gone. Make a new forecast with the files.".into(),
                ));
            };
            orders = o;
            visits = file("visits").await.unwrap_or_default();
        } else {
            let secrets = self
                .secrets
                .as_ref()
                .ok_or_else(|| internal("visit forecast", "no secret key yet"))?;
            let dsn = secrets
                .open(&fc.dsn, &format!("visit_forecasts.dsn:{}", fc.id))
                .map_err(|e| internal("open connection string", format!("{e:?}")))?;
            match self
                .fetch_orders(ctx, &fc.driver, &dsn, &fc.orders_query, &fc.visits_query)
                .await?
            {
                Ok((o, v)) => {
                    orders = o;
                    visits = v;
                }
                Err(msg) => {
                    return Ok(Err(format!(
                        "The orders or visits query didn't give rows: {msg}"
                    )))
                }
            }
            if !fc.promos_query.is_empty() {
                match self
                    .run_query(ctx, &fc.driver, &dsn, &fc.promos_query, MAX_PROMOS)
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
                    .run_query(ctx, &fc.driver, &dsn, &fc.days_off_query, MAX_DAYS_OFF)
                    .await?
                {
                    Fetch::Rows((cols, rows)) => days_off = write_csv(&cols, &rows),
                    Fetch::Failed(msg) => {
                        return Ok(Err(format!("The days off query didn't give rows: {msg}")))
                    }
                }
            }
        }
        if !all_utf8([&orders[..], &visits, &promos, &days_off]) {
            return Err(pass_to_go(ctx, NOT_UTF8));
        }
        let months = fc.history_months;
        let read = files::work(orders.len() + visits.len() + promos.len(), move || {
            read_forecast(&orders, &visits, &promos, months)
        });
        let mut h = match read.await {
            Ok(h) => h,
            Err(e) if e == GO_PANICS => {
                return Err(pass_to_go(
                    ctx,
                    "An amount the Go server reads its own way.",
                ))
            }
            Err(e) => return Ok(Err(capital(&e) + ".")),
        };
        h.look = forecast::Look {
            recent: fc.recent_days,
            longer: fc.longer_days,
            average: fc.average_days,
        };
        let asked = !fc.days_off_query.is_empty();
        let company = if days_off.is_empty() && !asked {
            self.company_days_off(ctx).await?
        } else {
            Vec::new()
        };
        if let Err(e) = add_days_off(&mut h, &days_off, asked, company) {
            return Ok(Err(capital(&e) + "."));
        }
        Ok(Ok(h))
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
        let h = match self.forecast_history(&ctx, &fc).await? {
            Ok(h) => h,
            Err(why) => return Err(Error::new(failed_precondition(), why)),
        };
        Ok(pb::GetForecastCustomerResponse {
            customer: Some(results::customer(&h, id, &req.language, example::today())),
        })
    }

    /// The results of Go's `GetVisitPlanResults` for a plan made with a
    /// forecast that is there: its visits against the forecast's orders.
    pub(super) async fn plan_results(
        &self,
        ctx: &Ctx,
        plan: &tables::VisitPlan,
        fc: &tables::VisitForecast,
    ) -> Result<pb::VisitPlanResults> {
        let h = match self.forecast_history(ctx, fc).await? {
            Ok(h) => h,
            Err(why) => {
                return Ok(pb::VisitPlanResults {
                    problem: why,
                    ..pb::VisitPlanResults::default()
                })
            }
        };
        let delay = order_delay(&fc.findings);
        let db = self.db().await?;
        let people: Vec<Person> = store::all_plan_people(&db, &plan.id)
            .await?
            .into_iter()
            .map(|sp| Person {
                id: sp.salesperson_id,
                name: sp.name,
                detail: sp.detail,
            })
            .collect();
        Ok(results::plan(
            &h,
            &people,
            delay,
            example::today(),
            fc.driver.is_empty(),
        ))
    }

    /// Go's `PeekHistory`: the first rows of up to four tables, uploaded
    /// or read by a query, as the history reads them.
    pub(super) async fn peek_history(
        &self,
        ctx: Ctx,
        req: pb::PeekHistoryRequest,
    ) -> Result<pb::PeekHistoryResponse> {
        let p = caller(&ctx)?;
        if !all_utf8(req.csvs.iter().map(Vec::as_slice)) {
            return Err(pass_to_go(&ctx, NOT_UTF8));
        }
        let n = req.csvs.len().max(req.queries.len());
        if n == 0 || n > MAX_LOGS + 1 {
            return Err(invalid(format!(
                "Give 1 to {} tables to look at.",
                MAX_LOGS + 1
            )));
        }
        let conn = self.use_connection(p, req.connection.as_ref()).await?;
        let mut out = pb::PeekHistoryResponse::default();
        for i in 0..n {
            let q = req.queries.get(i).map_or("", |q| q.trim());
            if !q.is_empty() {
                let Some(c) = conn.as_ref().filter(|c| !c.driver.is_empty()) else {
                    return Err(pick_database());
                };
                if !p.can(DATABASE_QUERY) {
                    return Err(only_admins());
                }
                let (cols, mut rows) = self.fetch_up_to(&ctx, c, q, PEEK_ROWS).await?;
                let b = write_csv(&cols, &rows);
                if let Ok((_, tidied)) = daysoff::read_csv(&tidy::read(&b, true, &[]).csv) {
                    rows = tidied;
                }
                out.tables.push(table_proto(cols, rows));
                continue;
            }
            let b = req.csvs.get(i).map_or(&[][..], |b| b.as_slice());
            out.tables.push(peek_table(b)?);
        }
        Ok(out)
    }

    /// Go's `historyTables`: the tables of a spec, uploaded or read by
    /// each one's query (all the queries first, as Go samples them
    /// together).
    async fn history_tables(
        &self,
        ctx: &Ctx,
        p: &Principal,
        spec: &Spec,
        csvs: &[Vec<u8>],
        details: &[u8],
        conn: Option<&pb::Connection>,
    ) -> Result<(Vec<Vec<u8>>, Vec<u8>)> {
        one_way(spec, csvs, details)?;
        let k = sampled_by(spec);
        let mut read: Vec<Option<Vec<u8>>> = vec![None; spec.logs.len()];
        let mut read_det: Option<Vec<u8>> = None;
        for (i, q) in queries(spec) {
            let Some(c) = conn.filter(|c| !c.driver.is_empty()) else {
                return Err(pick_database());
            };
            if !p.can(DATABASE_QUERY) {
                return Err(only_admins());
            }
            let (cols, rows) = self.fetch_sample(ctx, c, &q, &spec.who_at(i, k)).await?;
            let b = write_csv(&cols, &rows);
            match usize::try_from(i) {
                Ok(i) => read[i] = Some(b),
                Err(_) => read_det = Some(b),
            }
        }
        gather(spec, csvs, details, read, read_det)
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
        if !all_utf8(
            req.log_csvs
                .iter()
                .map(Vec::as_slice)
                .chain([&req.details_csv[..]]),
        ) {
            return Err(pass_to_go(&ctx, NOT_UTF8));
        }
        let spec = spec_of(req.spec.as_ref())?;
        let months = i64::from(req.history_months);
        check_history_months(months)?;
        let conn = self.use_connection(p, req.connection.as_ref()).await?;
        let (logs, det) = self
            .history_tables(
                &ctx,
                p,
                &spec,
                &req.log_csvs,
                &req.details_csv,
                conn.as_ref(),
            )
            .await?;
        let size = logs.iter().map(Vec::len).sum::<usize>() + det.len();
        files::work(size, move || {
            checked(&spec, months, &logs, &det, example::today())
        })
        .await
    }
}

/// The spec of a `CheckHistory` request, read plainly, or why it can't
/// be used.
fn spec_of(p: Option<&pb::HistorySpec>) -> Result<Spec> {
    let mut spec = history::spec_from_proto(p);
    spec.reads = PLAINLY;
    spec.check()
        .map_err(|e| invalid(format!("{}.", capital(&e))))?;
    Ok(spec)
}

/// The first half of Go's `historyTables`: each table comes one way.
fn one_way(spec: &Spec, csvs: &[Vec<u8>], details: &[u8]) -> Result<()> {
    for (i, l) in spec.logs.iter().enumerate() {
        if !l.query.is_empty() && csvs.get(i).is_some_and(|b| !b.is_empty()) {
            return Err(invalid(
                "Give each history one way: a file or a database query.",
            ));
        }
    }
    if let Some(d) = &spec.details {
        if !d.query.is_empty() && !details.is_empty() {
            return Err(invalid(
                "Give the details one way: a file or a database query.",
            ));
        }
    }
    Ok(())
}

/// The queries of a spec, logs first and then the details (as -1), in
/// the order Go samples them.
fn queries(spec: &Spec) -> Vec<(i64, String)> {
    let mut out: Vec<(i64, String)> = spec
        .logs
        .iter()
        .enumerate()
        .filter(|(_, l)| !l.query.is_empty())
        .map(|(i, l)| (i as i64, l.query.clone()))
        .collect();
    if let Some(d) = spec.details.as_ref().filter(|d| !d.query.is_empty()) {
        out.push((-1, d.query.clone()));
    }
    out
}

/// The rest of Go's `historyTables`: each table, read by its query or
/// uploaded, or why one is missing.
fn gather(
    spec: &Spec,
    csvs: &[Vec<u8>],
    details: &[u8],
    mut read: Vec<Option<Vec<u8>>>,
    read_det: Option<Vec<u8>>,
) -> Result<(Vec<Vec<u8>>, Vec<u8>)> {
    let mut logs = Vec::with_capacity(spec.logs.len());
    for (i, l) in spec.logs.iter().enumerate() {
        let b = if !l.query.is_empty() {
            read.get_mut(i).and_then(Option::take).unwrap_or_default()
        } else if let Some(b) = csvs.get(i).filter(|b| !b.is_empty()) {
            if b.len() > MAX_CSV_BYTES {
                return Err(too_big());
            }
            b.clone()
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
    if let Some(d) = &spec.details {
        if !d.query.is_empty() {
            det = read_det.unwrap_or_default();
        } else if details.len() > MAX_CSV_BYTES {
            return Err(too_big());
        } else if !details.is_empty() {
            det = details.to_vec();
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
    if !spec.logs.is_empty() {
        out.columns = spec.columns();
        out.answer = spec.answer_column();
    }
    out
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;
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
    fn forecasts_answer_as_go_answers() {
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
                    .map(|p| Person {
                        id: p["id"].as_str().unwrap().into(),
                        name: p["name"].as_str().unwrap().into(),
                        detail: p["detail"].clone(),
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
        let read = vec![None; spec.logs.len()];
        let (logs, det) = gather(&spec, &req.log_csvs, &req.details_csv, read, None)?;
        checked(&spec, months, &logs, &det, today)
    }

    /// testdata/visit_histories.json holds Go's own answers to
    /// `CheckHistory` and `PeekHistory` for uploads: the history example
    /// on several days and cut short, read by many specs (and every way a
    /// spec can be wrong), and made up histories and tables.
    #[test]
    fn histories_answer_as_go_answers() {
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
                Ok(v) => {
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
    fn amounts_and_days_read_as_go_reads_them() {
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
    fn order_delay_is_read_as_go_unmarshals_it() {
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

    #[test]
    fn copies_go_once_an_id_is_found() {
        let cols: Vec<String> = vec!["order_id".into(), "amount".into()];
        let mut rows: Vec<Vec<String>> = (0..60)
            .map(|i| vec![format!("o{i}"), "1".to_owned()])
            .collect();
        rows.push(rows[0].clone());
        assert_eq!(drop_copies(&cols, rows.clone(), "").len(), 60);
        // The id column is the one sampled by: no id, copies stay.
        assert_eq!(drop_copies(&cols, rows.clone(), "order_id").len(), 61);
        // Fewer than 98% of the ids are different: not an id.
        let mut few = rows[..30].to_vec();
        few.push(rows[0].clone());
        assert_eq!(drop_copies(&cols, few, "").len(), 31);
        assert_eq!(drop_copies(&cols, rows[..10].to_vec(), "").len(), 10);
    }
}
