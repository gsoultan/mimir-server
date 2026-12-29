// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Go's `CheckSolution` (solutionsbuilt.go): a list's rows read the way
//! `requestRows` reads them, what each column holds (`profileColumns`,
//! solutioncolumns.go), and how models, solutions and order forecasts fit
//! it. Rows and lists that only the Go server reads (a web API, SQLite, a
//! database through a worker, an Excel feature not read here, bytes that
//! aren't UTF-8), and solutions whose plan asks an order forecast's
//! history or a details model's extractor, are passed to it.

use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use kakarot::{Code, Ctx, Error, Result};
use mimir_api::mimir::v1 as pb;
use mimir_store as tables;
use stormbreaker::driver::postgres::AsyncPgDb;

use super::cond::{parse_date, parse_number, truth};
use super::plan::{self, list_key, Lists, Sol, Source, Steps, Stop, Want};
use super::service::Solutions;
use super::store;
use crate::accounts::service::valid_id;
use crate::auth::{internal, Principal, DATABASE_QUERY};
use crate::connections::service::Connections;
use crate::connections::source::Failure;
use crate::connections::{conns, fetch, own};
use crate::csv;
use crate::datasets::archs::TABLE;
use crate::datasets::store as datasets;
use crate::files;
use crate::front::pass_to_go;
use crate::scorings::models::{self, caller, invalid};
use crate::text::go_quote;
use crate::visits::service::Visits;

/// Go's `maxCSVBytes` (`training.MaxTableBytes`).
pub const MAX_CSV_BYTES: usize = 64 << 20;
/// `training.MaxRows`: the most rows a query gives.
const MAX_ROWS: usize = 1_000_000;
/// `dbsource.Timeout`.
const FETCH_TIMEOUT: Duration = Duration::from_secs(5 * 60);
/// Go's `columnSample` and `columnValues`.
const COLUMN_SAMPLE: usize = 2000;
const COLUMN_VALUES: usize = 30;
/// Go's `solutionTryRows`.
const TRY_ROWS: usize = 20;
/// Go's `maxListRows`.
const MAX_LIST_ROWS: usize = 1_000_000;

/// Why rows can't be read here.
enum Unread {
    /// An answer for people, as Go gives it.
    Refused(Error),
    /// Only the Go server reads them.
    Pass(String),
}

impl From<Error> for Unread {
    fn from(e: Error) -> Unread {
        Unread::Refused(e)
    }
}

type Read<T> = std::result::Result<T, Unread>;

fn failed_precondition(msg: impl Into<String>) -> Error {
    Error::new(crate::auth::failed_precondition(), msg.into())
}

/// Go's `isWorkbook`.
pub fn is_workbook(b: &[u8]) -> bool {
    b.starts_with(b"PK\x03\x04")
}

/// Go's `SolutionRowsPath`.
fn rows_path(data: &str, id: &str) -> std::path::PathBuf {
    store::dir(data, id).join("rows.csv")
}

/// Go's `listFile`: a list sent as CSV or as an Excel workbook (its first
/// sheet), as CSV.
fn list_file(b: &[u8]) -> Read<Vec<u8>> {
    if b.len() > MAX_CSV_BYTES {
        return Err(invalid(format!(
            "That file is too big. Lists up to {} MB work here.",
            MAX_CSV_BYTES >> 20
        ))
        .into());
    }
    if is_workbook(b) {
        return match super::excel::workbook_csv(b, MAX_CSV_BYTES) {
            Ok(out) => Ok(out),
            Err(super::excel::Bad::Why(e)) => Err(invalid(format!(
                "That Excel file can't be read: {e}. Save it as CSV and send that."
            ))
            .into()),
            Err(super::excel::Bad::NotHere(why)) => Err(Unread::Pass(why)),
        };
    }
    if std::str::from_utf8(b).is_err() {
        return Err(Unread::Pass("These rows are read by the Go server.".into()));
    }
    Ok(crate::datasets::tidy::commas(b))
}

/// Go's `readHeader`: a CSV's header, cleaned, and a reader after it.
fn read_header(rows: &[u8]) -> Result<(csv::Reader<'_>, Vec<String>)> {
    let mut cr = csv::Reader::new(rows);
    cr.lazy_quotes = true;
    match cr.read() {
        csv::Read::Record(h) => Ok((cr, h.iter().map(|c| clean_header(c)).collect())),
        _ => Err(invalid(
            "The rows can't be read: send a CSV with a header row.",
        )),
    }
}

/// Go's `cleanHeader`.
fn clean_header(h: &str) -> String {
    h.strip_prefix('\u{feff}').unwrap_or(h).trim().to_owned()
}

/// Go's `countRows`: the rows of a CSV after its header.
fn count_rows(b: &[u8]) -> i64 {
    let mut r = csv::Reader::new(b);
    r.lazy_quotes = true;
    let mut n: i64 = -1;
    let mut rec = csv::Record::default();
    loop {
        match r.read_into(&mut rec) {
            csv::Step::End => return n.max(0),
            csv::Step::Broken(_) => continue,
            csv::Step::Record => n += 1,
        }
    }
}

/// Go's `readList`: a list's header, trimmed, and how many rows it has.
fn read_list(name: &str, b: &[u8]) -> std::result::Result<(Vec<String>, usize), String> {
    let mut r = csv::Reader::new(b);
    r.lazy_quotes = true;
    let mut header = match r.read() {
        csv::Read::Record(h) => h,
        _ => return Err(format!("{name} has no header row")),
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
            csv::Read::End => return Ok((header, n)),
            csv::Read::Broken(_) => continue,
            csv::Read::Record(_) => {
                if n >= MAX_LIST_ROWS {
                    return Err(format!("{name} has more than {MAX_LIST_ROWS} rows"));
                }
                n += 1;
            }
        }
    }
}

/// Go's `min` and `max` of floats: a NaN wins, and -0 is below 0.
fn go_min(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        return f64::NAN;
    }
    if a == b {
        return if a.is_sign_negative() { a } else { b };
    }
    a.min(b)
}

fn go_max(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        return f64::NAN;
    }
    if a == b {
        return if a.is_sign_negative() { b } else { a };
    }
    a.max(b)
}

/// Go's `profileColumns`: what each column holds, from a sample of rows.
pub fn profile_columns(header: &[String], rows: &[Vec<String>]) -> Vec<pb::SolutionColumn> {
    let mut out = Vec::with_capacity(header.len());
    for (i, name) in header.iter().enumerate() {
        let mut counts: HashMap<&str, usize> = HashMap::new();
        let (mut numbers, mut dates, mut yesno, mut chance, mut filled) = (0, 0, 0, 0, 0);
        let (mut lo, mut hi) = (f64::INFINITY, f64::NEG_INFINITY);
        for r in rows {
            let Some(v) = r.get(i) else {
                continue;
            };
            let v = v.trim();
            if v.is_empty() {
                continue;
            }
            filled += 1;
            if counts.len() < 1000 {
                *counts.entry(v).or_insert(0) += 1;
            }
            if truth(v).is_some() && !v.bytes().all(|c| c.is_ascii_digit()) {
                yesno += 1;
            }
            if parse_date(v).is_some() {
                dates += 1;
                continue;
            }
            if let Some(n) = parse_number(v) {
                numbers += 1;
                lo = go_min(lo, n);
                hi = go_max(hi, n);
                let pct = v.ends_with('%');
                if ((0.0..=1.0).contains(&n) && (n != n.trunc() || pct)) || pct {
                    chance += 1;
                }
            }
        }
        #[allow(clippy::cast_possible_truncation, clippy::cast_possible_wrap)]
        let mut c = pb::SolutionColumn {
            name: name.clone(),
            kind: "words".into(),
            distinct: counts.len() as i32,
            ..pb::SolutionColumn::default()
        };
        if filled == 0 {
        } else if yesno == filled {
            c.kind = "yesno".into();
        } else if dates == filled {
            c.kind = "date".into();
        } else if numbers == filled {
            c.kind = "number".into();
            c.min = lo;
            c.max = hi;
            if chance > 0 && lo >= 0.0 && hi <= 1.0 {
                c.kind = "chance".into();
            }
        }
        if c.kind == "words" || c.kind == "yesno" {
            let mut vals: Vec<(&str, usize)> = counts.into_iter().collect();
            vals.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
            c.values = vals
                .into_iter()
                .take(COLUMN_VALUES)
                .map(|(v, _)| v.to_owned())
                .collect();
        }
        out.push(c);
    }
    out
}

/// What a fetch failing says, or the Go server for one it reads.
enum Fetched {
    Rows(Vec<u8>),
    /// The error's text, past "dbsource: bad query: ".
    Bad(String),
}

impl Solutions {
    fn conns(&self) -> Connections {
        Connections::new(
            self.db.clone(),
            self.record.clone(),
            self.secrets.clone(),
            self.data.clone(),
        )
    }

    /// `dbsource.Fetch` for a database dbio reads, its rows as CSV.
    async fn fetch(&self, driver: &str, dsn: &str, query: &str) -> Read<Fetched> {
        if driver != "postgres" && driver != "mysql" {
            return Err(Unread::Pass(
                "Reading this kind of database isn't served here yet.".into(),
            ));
        }
        let ours = self.db.url().and_then(own::OwnDatabase::new);
        match fetch::run(
            driver,
            dsn,
            ours.as_ref(),
            query,
            MAX_ROWS,
            2,
            FETCH_TIMEOUT,
        )
        .await
        {
            Ok(r) => Ok(Fetched::Rows(
                csv::write_all(&r.columns, &r.rows).into_bytes(),
            )),
            Err(Failure::Bad(msg)) => Ok(Fetched::Bad(msg)),
            Err(Failure::TimedOut) => Err(Unread::Pass(
                "The database took too long; the Go server says why.".into(),
            )),
            Err(Failure::NotHere(why)) => Err(Unread::Pass(format!(
                "Reading this database isn't served here yet ({why})."
            ))),
        }
    }

    /// Go's `queryRows`: a list read through a saved database connection.
    async fn query_rows(&self, p: &Principal, in_: &pb::SolutionRows) -> Read<Vec<u8>> {
        if !p.can(DATABASE_QUERY) {
            return Err(Error::new(Code::FORBIDDEN, "Only admins can connect a database.").into());
        }
        let id = in_
            .connection
            .as_ref()
            .map(|c| c.connection_id.as_str())
            .unwrap_or("");
        if id.is_empty() {
            return Err(invalid("Pick a saved connection to read the list through.").into());
        }
        let query = in_.query.trim();
        if query.is_empty() {
            return Err(invalid(
                "Write the query that gives the list, or the path to call for a web API.",
            )
            .into());
        }
        let conns_ = self.conns();
        let db = self.db().await?;
        let c = conns_.owned(&db, p, id).await?;
        drop(db);
        if !conns::is_database(&c.kind) && c.kind != "webapi" {
            return Err(invalid(format!(
                "{} is storage. Pick a database or a web API.",
                go_quote(&c.name)
            ))
            .into());
        }
        let (driver, dsn) = conns::source(&c.kind, &c.settings, &c.secret);
        let dsn = dsn.trim();
        conns_.check_source(&driver, dsn)?;
        let b = match self.fetch(&driver, dsn, query).await? {
            Fetched::Rows(b) => b,
            Fetched::Bad(msg) => return Err(invalid(msg).into()),
        };
        if b.len() > MAX_CSV_BYTES {
            return Err(invalid(format!(
                "The query gives more than {} MB. Pick fewer rows or columns.",
                MAX_CSV_BYTES >> 20
            ))
            .into());
        }
        Ok(b)
    }

    /// Go's `storedRows`: a saved solution's rows.
    async fn stored_rows(&self, sol: &store::Solution) -> Read<Vec<u8>> {
        let row = &sol.row;
        if !row.driver.is_empty() {
            return match self.fetch(&row.driver, &sol.dsn, &row.source_query).await? {
                Fetched::Bad(msg) => Err(failed_precondition(format!(
                    "The query didn't give the list: {msg}"
                ))
                .into()),
                Fetched::Rows(b) if b.len() > MAX_CSV_BYTES => Err(failed_precondition(format!(
                    "The query gives more than {} MB. Pick fewer rows or columns under Change.",
                    MAX_CSV_BYTES >> 20
                ))
                .into()),
                Fetched::Rows(b) => Ok(b),
            };
        }
        if row.dataset_id.is_empty() {
            return files::read(rows_path(&self.data, &row.id))
                .await
                .map_err(|_| {
                    failed_precondition(
                        "The uploaded rows are gone. Upload the file again under Change.",
                    )
                    .into()
                });
        }
        files::dataset(&self.data, &row.dataset_id)
            .await
            .map_err(|_| {
                failed_precondition(
                    "The dataset these rows came from was deleted. Pick other rows under Change.",
                )
                .into()
            })
    }

    /// Go's `requestRows`, as far as the rows go.
    async fn request_rows(
        &self,
        p: &Principal,
        in_: &pb::SolutionRows,
        solution_id: &str,
    ) -> Read<Vec<u8>> {
        let from_query = in_.connection.is_some() || !in_.query.trim().is_empty();
        let ways = [!in_.csv.is_empty(), !in_.dataset_id.is_empty(), from_query]
            .iter()
            .filter(|g| **g)
            .count();
        if ways > 1 {
            return Err(invalid("Give the rows one way: a file, a dataset or a query.").into());
        }
        if !in_.csv.is_empty() {
            let csv = in_.csv.clone();
            return files::work(csv.len(), move || list_file(&csv)).await;
        }
        if !in_.dataset_id.is_empty() {
            let missing = || Error::new(Code::NOT_FOUND, "No such dataset.");
            if !valid_id(&in_.dataset_id) {
                return Err(missing().into());
            }
            let db = self.db().await?;
            let d = match datasets::get(&db, &in_.dataset_id)
                .await
                .map_err(|e| internal("get dataset", e))?
            {
                Some(d) if d.team_id.as_deref().unwrap_or("") == p.team() => d,
                _ => return Err(missing().into()),
            };
            if d.kind != TABLE {
                return Err(
                    invalid(format!("{} isn't a table; pick a table dataset.", d.name)).into(),
                );
            }
            return files::dataset(&self.data, &d.id)
                .await
                .map_err(|e| internal("read dataset", e).into());
        }
        if from_query {
            return self.query_rows(p, in_).await;
        }
        if !solution_id.is_empty() {
            let db = self.db().await?;
            let sol = self.owned(&db, p, solution_id).await?;
            drop(db);
            return self.stored_rows(&sol).await;
        }
        Err(invalid("Give the rows: a CSV or Excel file, a table dataset, or a query.").into())
    }

    /// Go's `listBytes`, for a list a solution asked by another reads: its
    /// bytes, or why it can't be read.
    async fn list_bytes(
        &self,
        l: &plan::ListRef,
        me: &str,
        team: &str,
    ) -> Read<std::result::Result<Vec<u8>, String>> {
        let name = &l.name;
        let gone = |msg: String| Ok(Err(msg));
        if !l.dataset_id.is_empty() {
            return match files::dataset(&self.data, &l.dataset_id).await {
                Ok(b) => Ok(Ok(b)),
                Err(_) => gone(format!(
                    "The table for {name} was deleted. Pick another one."
                )),
            };
        }
        if !l.connection_id.is_empty() {
            let secrets = self.secrets.as_ref().ok_or_else(|| {
                internal("connections", "no secret key yet: the Go server makes it")
            })?;
            let db = self.db().await?;
            let c = crate::connections::store::get(&db, secrets, &l.connection_id)
                .await
                .ok()
                .flatten();
            drop(db);
            let Some(c) = c.filter(|c| conns::is_database(&c.kind) || c.kind == "webapi") else {
                return gone(format!(
                    "The connection for {name} is gone. Pick another one."
                ));
            };
            let (driver, dsn) = conns::source(&c.kind, &c.settings, &c.secret);
            return match self.fetch(&driver, &dsn, &l.query).await? {
                Fetched::Rows(b) => Ok(Ok(b)),
                Fetched::Bad(msg) => {
                    gone(format!("The query for {name} didn't give a list: {msg}"))
                }
            };
        }
        if !l.solution_id.is_empty() {
            let db = self.db().await?;
            let sol = store::get(&db, self.secrets.as_ref(), &l.solution_id)
                .await
                .ok()
                .flatten()
                .filter(|s| s.team() == team);
            let Some(sol) = sol else {
                return gone(format!(
                    "The solution {name} reads was deleted. Pick another one."
                ));
            };
            let run = store::latest_result(&db, &sol.row.id).await.ok().flatten();
            drop(db);
            let Some(run) = run else {
                return gone(format!("{} has no result yet. Run it first.", sol.row.name));
            };
            return match files::read(store::result_path(&self.data, &run)).await {
                Ok(b) => Ok(Ok(b)),
                Err(_) => gone(format!(
                    "{}'s latest result is gone. Run it again.",
                    sol.row.name
                )),
            };
        }
        if me.is_empty() {
            return gone(format!("Upload the file for {name}."));
        }
        match files::read(store::list_path(&self.data, me, name)).await {
            Ok(b) => Ok(Ok(b)),
            Err(_) => gone(format!("The file for {name} is gone. Upload it again.")),
        }
    }

    /// Go's `loadLists`, for a plan: each list's header and how many rows
    /// it has, by `listKey`, or why they can't be read.
    async fn load_lists(&self, lists: &[plan::ListRef], me: &str, team: &str) -> Read<Lists> {
        let mut out = HashMap::new();
        for l in lists {
            let b = match self.list_bytes(l, me, team).await? {
                Ok(b) => b,
                Err(failure) => return Ok(Err(failure)),
            };
            if std::str::from_utf8(&b).is_err() {
                return Err(Unread::Pass("This list is read by the Go server.".into()));
            }
            let name = l.name.clone();
            match files::work(b.len(), move || read_list(&name, &b)).await {
                Ok(v) => {
                    out.insert(list_key(&l.name), v);
                }
                Err(e) => return Ok(Err(e + ".")),
            }
        }
        Ok(Ok(out))
    }

    /// Reads what a plan needs into `src`.
    async fn load(&self, db: &AsyncPgDb, src: &mut Source, team: &str, w: Want) -> Read<()> {
        match w {
            Want::Solution(id) => {
                let sol = store::get(db, self.secrets.as_ref(), &id)
                    .await
                    .ok()
                    .flatten()
                    .filter(|s| s.team() == team)
                    .map(|s| {
                        Rc::new(Sol {
                            id: s.row.id.clone(),
                            name: s.row.name.clone(),
                            steps: Steps::of(s.steps()),
                        })
                    });
                src.solutions.insert(id, sol);
            }
            Want::Model(id) => {
                let m = models::get(db, &id)
                    .await
                    .ok()
                    .flatten()
                    .filter(|m| m.team_id.as_deref().unwrap_or("") == team);
                src.models.insert(id, m);
            }
            Want::Forecast(id) => {
                let fc = crate::visits::store::forecast(db, &id)
                    .await
                    .ok()
                    .flatten()
                    .filter(|f| f.team_id.as_deref().unwrap_or("") == team);
                src.forecasts.insert(id, fc);
            }
            Want::Lists(id) => {
                let lists = src
                    .solutions
                    .get(&id)
                    .and_then(|s| s.as_ref())
                    .map(|s| s.steps.lists.clone())
                    .unwrap_or_default();
                let got = self.load_lists(&lists, &id, team).await?;
                src.lists.insert(id, got);
            }
        }
        Ok(())
    }

    /// Go's `CheckSolution`.
    pub(super) async fn check(
        &self,
        ctx: Ctx,
        req: pb::CheckSolutionRequest,
    ) -> Result<pb::CheckSolutionResponse> {
        let p = caller(&ctx)?;
        if req.model_ids.len() + req.solution_ids.len() + req.forecast_ids.len() > 300 {
            return Err(invalid(
                "Check up to 300 models, solutions and forecasts at once.",
            ));
        }
        let pass = |why: &str| pass_to_go(&ctx, why);
        let rows = match self
            .request_rows(p, &req.rows.clone().unwrap_or_default(), &req.solution_id)
            .await
        {
            Ok(b) => b,
            Err(Unread::Refused(e)) => return Err(e),
            Err(Unread::Pass(why)) => return Err(pass(&why)),
        };
        if std::str::from_utf8(&rows).is_err() {
            return Err(pass("These rows are read by the Go server."));
        }
        let (rows, count) = files::work(rows.len(), move || {
            let count = count_rows(&rows);
            (rows, count)
        })
        .await;
        let (mut cr, header) = read_header(&rows)?;
        let mut res = pb::CheckSolutionResponse {
            columns: header.clone(),
            rows: count,
            ..pb::CheckSolutionResponse::default()
        };
        let mut sample: Vec<Vec<String>> = Vec::new();
        while sample.len() < COLUMN_SAMPLE {
            match cr.read() {
                csv::Read::Record(r) => sample.push(r),
                csv::Read::Broken(_) => continue,
                csv::Read::End => break,
            }
        }
        if let Some(first) = sample.first() {
            res.first = first.clone();
        }
        res.kinds = profile_columns(&header, &sample);
        res.sample = sample
            .iter()
            .take(TRY_ROWS)
            .map(|r| pb::Row { values: r.clone() })
            .collect();
        let db = self.db().await?;
        let customs = datasets::customs(&db)
            .await
            .map_err(|e| internal("architectures", e))?;
        for id in &req.model_ids {
            let Ok(m) = models::owned(&db, p, id).await else {
                continue;
            };
            res.fits.push(plan::fit_of(&m, &header, &customs));
        }
        let mut src = Source::default();
        src.customs = customs;
        let team = p.team().to_owned();
        for id in &req.solution_ids {
            let sol = loop {
                match src.solutions.get(id) {
                    Some(s) => break s.clone(),
                    None => {
                        if let Err(u) = self
                            .load(&db, &mut src, &team, Want::Solution(id.clone()))
                            .await
                        {
                            return Err(unread(&ctx, u));
                        }
                    }
                }
            };
            let Some(sol) = sol else {
                continue;
            };
            let fit = loop {
                match src.fit_of_solution(&sol, &header, &req.solution_id) {
                    Ok(f) => break f,
                    Err(Stop::Need(w)) => {
                        if let Err(u) = self.load(&db, &mut src, &team, w).await {
                            return Err(unread(&ctx, u));
                        }
                    }
                    Err(Stop::Pass(why)) => return Err(pass(&why)),
                    Err(Stop::Failure(f)) => return Err(internal("plan", f)),
                }
            };
            res.fits.push(fit);
        }
        let visits = Visits::new(
            self.db.clone(),
            self.secrets.clone(),
            self.data.clone(),
            self.record.clone(),
        );
        for id in &req.forecast_ids {
            let fc = crate::visits::store::forecast(&db, id).await.ok().flatten();
            let Some(fc) = fc.filter(|f| f.team_id.as_deref().unwrap_or("") == team) else {
                continue;
            };
            let fc: tables::VisitForecast = visits.settle(&db, fc).await;
            res.fits.push(plan::fit_of_forecast(&fc, &header));
        }
        Ok(res)
    }
}

fn unread(ctx: &Ctx, u: Unread) -> Error {
    match u {
        Unread::Refused(e) => e,
        Unread::Pass(why) => pass_to_go(ctx, &why),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;

    fn rows(v: &[&[&str]]) -> Vec<Vec<String>> {
        v.iter()
            .map(|r| r.iter().map(|s| (*s).to_owned()).collect())
            .collect()
    }

    #[test]
    fn profiles_columns_as_go_does() {
        let header: Vec<String> = ["n", "p", "d", "y", "w", "e", "pct"]
            .iter()
            .map(|s| (*s).to_owned())
            .collect();
        let got = profile_columns(
            &header,
            &rows(&[
                &["1", "0.5", "2024-01-02", "yes", "b", "", "30%"],
                &["2,000", "0.25", "2024/01/03", "no", "a", " ", "5%"],
                &["3", "1", "2024-01-04 10:00", "Yes", "b"],
            ]),
        );
        let kinds: Vec<&str> = got.iter().map(|c| c.kind.as_str()).collect();
        assert_eq!(
            kinds,
            ["number", "chance", "date", "yesno", "words", "words", "chance"]
        );
        assert_eq!((got[0].min, got[0].max), (1.0, 2000.0));
        assert_eq!(got[3].values, ["Yes", "no", "yes"]);
        assert_eq!(got[4].values, ["b", "a"]);
        assert_eq!(got[4].distinct, 2);
        assert_eq!(got[5].distinct, 0);
        assert!(got[5].values.is_empty());
        assert_eq!((got[6].min, got[6].max), (0.05, 0.3));
    }

    #[test]
    fn reads_rows_as_go_does() {
        assert_eq!(count_rows(b"a,b\n1,2\n\n3,\"4\n5\"\n"), 2);
        assert_eq!(count_rows(b""), 0);
        assert_eq!(count_rows(b"a\n"), 0);
        let (mut cr, h) = read_header("\u{feff} a , b\n1,x\"y\n".as_bytes()).unwrap();
        assert_eq!(h, ["a", "b"]);
        assert_eq!(
            cr.read(),
            csv::Read::Record(vec!["1".into(), "x\"y".into()])
        );
        assert!(read_header(b"").is_err());
        assert_eq!(
            read_list("People", b"\xef\xbb\xbf Name ,City\nA,B\n").unwrap(),
            (vec!["Name".to_owned(), "City".to_owned()], 1)
        );
        assert_eq!(
            read_list("People", b"").unwrap_err(),
            "People has no header row"
        );
        assert!(is_workbook(b"PK\x03\x04rest"));
        assert!(!is_workbook(b"PK\x03"));
        assert_eq!(go_min(f64::INFINITY, 2.0), 2.0);
        assert!(go_min(1.0, f64::NAN).is_nan());
        assert!(go_min(0.0, -0.0).is_sign_negative());
        assert!(!go_max(0.0, -0.0).is_sign_negative());
    }
}
