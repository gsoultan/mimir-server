// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Where a solution's rows and lists come from (internal/api's
//! `requestRows`, `storedRows`, `listsOf` and `loadLists`): a file sent or
//! kept, a table dataset, a query through a saved connection, or another
//! solution's result; and what a plan reads of the models, solutions and
//! forecasts it asks.

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use kakarot::{Code, Ctx, Error, Result};
use mimir_api::mimir::v1 as pb;
use mimir_store as tables;
use serde_json::Value;
use stormbreaker::driver::postgres::AsyncPgDb;

use super::excel;
use super::input::Object;
use super::lists::{List, Lists};
use super::plan::{list_key, normal, ListRef, Plan, Sol, Source, Steps, Stop, Want};
use super::service::Solutions;
use super::shape::COMPANY_DAYS_OFF;
use super::store::{self, Solution};
use crate::auth::{failed_precondition, internal, Principal, DATABASE_QUERY};
use crate::connections::{conns, fetch};
use crate::csv;
use crate::datasets::archs::TABLE;
use crate::datasets::tidy;
use crate::files;
use crate::front::pass_to_go;
use crate::scorings::models::invalid;
use crate::settings::company;
use crate::settings::daysoff::{self, DayOff};
use crate::text::go_quote;

/// Go's `maxCSVBytes` (`training.MaxTableBytes`).
pub const MAX_CSV_BYTES: usize = 64 << 20;
/// `training.MaxRows`: the most rows a query gives.
const MAX_ROWS: usize = 1_000_000;
/// Go's `maxSolutionLists`.
const MAX_LISTS: usize = 10;
/// The longest name of a list.
const LONGEST_NAME: usize = 60;

/// Where rows a request gives came from.
pub enum Origin {
    Upload,
    Dataset(tables::Dataset),
    Query {
        conn: pb::Connection,
        connection_id: String,
        query: String,
    },
    /// A saved solution's own.
    Kept,
}

impl Origin {
    /// Where they came from, for the audit log.
    pub fn words(&self) -> &str {
        match self {
            Origin::Upload => "an uploaded file",
            Origin::Dataset(d) => &d.name,
            Origin::Query { .. } => "a query",
            Origin::Kept => "",
        }
    }
}

/// The rows a request gives, as CSV.
pub struct Given {
    pub rows: Vec<u8>,
    pub from: Origin,
}

/// A list sent with a request: its CSV, to be kept, and as it was read.
pub struct Sent {
    pub csv: Vec<u8>,
    pub list: Arc<List>,
}

/// The lists sent with a request, by [`list_key`].
pub type AllSent = HashMap<String, Sent>;

fn before(why: impl Into<String>) -> Error {
    Error::new(failed_precondition(), why.into())
}

/// Whether rows are to be read through a connection. Go's `fromQuery`.
pub fn from_query(r: &pb::SolutionRows) -> bool {
    r.connection.is_some() || !r.query.trim().is_empty()
}

/// Whether a request gives any rows of its own.
pub fn gives_rows(r: &pb::SolutionRows) -> bool {
    !r.csv.is_empty() || !r.dataset_id.is_empty() || from_query(r)
}

/// A list sent as CSV or as an Excel workbook, its first sheet, as CSV.
/// Go's `listFile`.
pub async fn list_file(ctx: &Ctx, b: Vec<u8>) -> Result<Vec<u8>> {
    if b.len() > MAX_CSV_BYTES {
        return Err(invalid(format!(
            "That file is too big. Lists up to {} MB work here.",
            MAX_CSV_BYTES >> 20
        )));
    }
    if !b.starts_with(b"PK\x03\x04") {
        return Ok(files::work(b.len(), move || tidy::commas(&b)).await);
    }
    let unread = |why: &str| {
        format!("That Excel file can't be read: {why}. Save it as CSV and send that.")
    };
    match files::work(b.len(), move || excel::workbook_csv(&b, MAX_CSV_BYTES)).await {
        Ok(csv) => Ok(csv),
        Err(excel::Bad::Why(why)) => Err(invalid(unread(&why))),
        Err(excel::Bad::NotHere(_)) => Err(pass_to_go(
            ctx,
            &unread("it uses something this server doesn't read"),
        )),
    }
}

/// The CSV of a query's rows.
async fn as_csv(got: fetch::Fetched) -> Vec<u8> {
    let csv = move || csv::write_all(&got.columns, &got.rows).into_bytes();
    files::aside(csv).await
}

/// A list's name in a request, checked against those `seen` before it.
fn list_name(name: &str, seen: &mut Vec<String>) -> Result<String> {
    let name = name.trim();
    if name.is_empty() {
        return Err(invalid("Give each list a name, such as People."));
    }
    if name.chars().count() > LONGEST_NAME {
        return Err(invalid(format!(
            "{} is too long; keep list names under {LONGEST_NAME} letters.",
            go_quote(name)
        )));
    }
    let like = normal(name);
    if seen.contains(&like) {
        return Err(invalid(format!(
            "Two lists are called {}; give each its own name.",
            go_quote(name)
        )));
    }
    seen.push(like);
    Ok(name.to_owned())
}

impl Solutions {
    /// The rows a request names; none of its own are those of the solution
    /// `kept`, when there is one. Go's `requestRows`.
    pub(super) async fn request_rows(
        &self,
        ctx: &Ctx,
        p: &Principal,
        rows: pb::SolutionRows,
        kept: &str,
    ) -> Result<Given> {
        let asked = from_query(&rows);
        let ways = [!rows.csv.is_empty(), !rows.dataset_id.is_empty(), asked];
        if ways.iter().filter(|given| **given).count() > 1 {
            return Err(invalid(
                "Give the rows one way: a file, a dataset or a query.",
            ));
        }
        if !rows.csv.is_empty() {
            return Ok(Given {
                rows: list_file(ctx, rows.csv).await?,
                from: Origin::Upload,
            });
        }
        if !rows.dataset_id.is_empty() {
            let d = self.table(p, &rows.dataset_id).await?.map_err(|d| {
                invalid(format!("{d} isn't a table; pick a table dataset."))
            })?;
            let b = files::dataset(&self.data, &d.id).await;
            return Ok(Given {
                rows: b.map_err(|e| internal("read dataset", e))?,
                from: Origin::Dataset(d),
            });
        }
        if asked {
            let (conn, connection_id) = self.query_connection(p, &rows).await?;
            let query = rows.query.trim().to_owned();
            let got = self.sets().fetch(ctx, &conn, &query, MAX_ROWS).await?;
            let rows = as_csv(got).await;
            if rows.len() > MAX_CSV_BYTES {
                return Err(invalid(format!(
                    "The query gives more than {} MB. Pick fewer rows or columns.",
                    MAX_CSV_BYTES >> 20
                )));
            }
            return Ok(Given {
                rows,
                from: Origin::Query {
                    conn,
                    connection_id,
                    query,
                },
            });
        }
        if !kept.is_empty() {
            let db = self.db().await?;
            let sol = self.owned(&db, p, kept).await?;
            drop(db);
            return Ok(Given {
                rows: self.stored_rows(&sol).await.map_err(before)?,
                from: Origin::Kept,
            });
        }
        Err(invalid(
            "Give the rows: a CSV or Excel file, a table dataset, or a query.",
        ))
    }

    /// The team's dataset with this id, or the name of one that isn't a
    /// table.
    async fn table(
        &self,
        p: &Principal,
        id: &str,
    ) -> Result<std::result::Result<tables::Dataset, String>> {
        let db = self.db().await?;
        let d = self.sets().owned(&db, p, id).await?;
        Ok(if d.kind == TABLE { Ok(d) } else { Err(d.name) })
    }

    /// The saved connection a request reads rows through, and its id. Go's
    /// `queryConnection`.
    async fn query_connection(
        &self,
        p: &Principal,
        rows: &pb::SolutionRows,
    ) -> Result<(pb::Connection, String)> {
        if !p.can(DATABASE_QUERY) {
            return Err(Error::new(
                Code::FORBIDDEN,
                "Only admins can connect a database.",
            ));
        }
        let saved = |c: &&pb::Connection| !c.connection_id.is_empty();
        let Some(conn) = rows.connection.as_ref().filter(saved) else {
            return Err(invalid(
                "Pick a saved connection to read the list through.",
            ));
        };
        if rows.query.trim().is_empty() {
            return Err(invalid(
                "Write the query that gives the list, or the path to call for a web API.",
            ));
        }
        self.sets().use_connection(p, Some(conn)).await
    }

    /// A saved solution's rows, or why they can't be read, for people.
    /// Go's `storedRows`.
    pub(super) async fn stored_rows(
        &self,
        sol: &Solution,
    ) -> std::result::Result<Vec<u8>, String> {
        let row = &sol.row;
        if !row.driver.is_empty() {
            let b = self
                .query(&row.driver, &sol.dsn, &row.source_query)
                .await
                .map_err(|why| format!("The query didn't give the list: {why}"))?;
            if b.len() > MAX_CSV_BYTES {
                return Err(format!(
                    "The query gives more than {} MB. Pick fewer rows or columns under Change.",
                    MAX_CSV_BYTES >> 20
                ));
            }
            return Ok(b);
        }
        if row.dataset_id.is_empty() {
            return files::read(store::rows_path(&self.data, &row.id))
                .await
                .map_err(|_| {
                    "The uploaded rows are gone. Upload the file again under Change.".into()
                });
        }
        files::dataset(&self.data, &row.dataset_id)
            .await
            .map_err(|_| {
                "The dataset these rows came from was deleted. Pick other rows under Change.".into()
            })
    }

    /// The rows a query gives now, as CSV, or why it gives none.
    async fn query(
        &self,
        driver: &str,
        dsn: &str,
        query: &str,
    ) -> std::result::Result<Vec<u8>, String> {
        fetch::again(self.db.url(), driver, dsn, query).await
    }

    /// A request's lists as they are kept, and the files sent for them. A
    /// list sent with no rows keeps the file the solution `me` has for it.
    /// Go's `listsOf`.
    pub(super) async fn lists_of(
        &self,
        ctx: &Ctx,
        p: &Principal,
        lists: Vec<pb::SolutionList>,
        me: &str,
    ) -> Result<(Vec<Value>, AllSent)> {
        if lists.len() > MAX_LISTS {
            return Err(invalid(format!("Use up to {MAX_LISTS} other lists.")));
        }
        let (mut out, mut sent, mut seen) = (Vec::new(), AllSent::new(), Vec::new());
        for l in lists {
            let name = list_name(&l.name, &mut seen)?;
            let rows = l.rows.unwrap_or_default();
            let mut kept = Object::default().always("name", name.as_str());
            if !rows.csv.is_empty() {
                let csv = list_file(ctx, rows.csv).await?;
                let called = name.clone();
                let read = move || List::read(&called, &csv).map(|list| (list, csv));
                let (list, csv) = files::aside(read).await.map_err(invalid)?;
                let list = Arc::new(list);
                sent.insert(list_key(&name), Sent { csv, list });
            } else if !rows.dataset_id.is_empty() {
                let d = self.table(p, &rows.dataset_id).await?.map_err(|d| {
                    invalid(format!("{d} isn't a table; pick a table for {name}."))
                })?;
                kept = kept.always("dataset_id", d.id);
            } else if from_query(&rows) {
                let (_, id) = self.query_connection(p, &rows).await?;
                kept = kept
                    .always("connection_id", id)
                    .always("query", rows.query.trim());
            } else if !rows.solution_id.is_empty() {
                let sol = self.other(p.team(), &rows.solution_id).await?;
                if sol.is_none() {
                    return Err(invalid(format!(
                        "The solution for {name} isn't there. Pick another one."
                    )));
                }
                if rows.solution_id == me {
                    return Err(invalid(format!(
                        "{name} can't be this solution's own result."
                    )));
                }
                kept = kept.always("solution_id", rows.solution_id);
            } else if me.is_empty() {
                return Err(invalid(format!(
                    "Give the rows for {name}: a file, a table, a query or a solution."
                )));
            } else {
                let at = store::list_path(&self.data, me, &name);
                if !files::aside(move || at.exists()).await {
                    return Err(invalid(format!("Upload the file for {name} again.")));
                }
            }
            out.push(kept.done());
        }
        Ok((out, sent))
    }

    /// A solution of `team`, by its id; none when there isn't one.
    pub(super) async fn other(&self, team: &str, id: &str) -> Result<Option<Solution>> {
        let db = self.db().await?;
        let sol = store::get(&db, self.secrets.as_ref(), id).await;
        Ok(sol.ok().flatten().filter(|s| s.team() == team))
    }

    /// What a list of the solution `me` holds now, as CSV, or why it can't
    /// be read. Go's `listBytes`.
    async fn list_bytes(
        &self,
        l: &ListRef,
        me: &str,
        team: &str,
    ) -> std::result::Result<Vec<u8>, String> {
        let name = &l.name;
        if !l.dataset_id.is_empty() {
            return files::dataset(&self.data, &l.dataset_id)
                .await
                .map_err(|_| format!("The table for {name} was deleted. Pick another one."));
        }
        let broken = |e: Error| e.message;
        if !l.connection_id.is_empty() {
            let gone = || format!("The connection for {name} is gone. Pick another one.");
            let secrets = self.secrets.as_ref().ok_or_else(gone)?;
            let db = self.db().await.map_err(broken)?;
            let c = crate::connections::store::get(&db, secrets, &l.connection_id).await;
            drop(db);
            let c = c
                .ok()
                .flatten()
                .filter(|c| conns::is_database(&c.kind) || c.kind == "webapi")
                .ok_or_else(gone)?;
            let (driver, dsn) = conns::source(&c.kind, &c.settings, &c.secret);
            return self
                .query(&driver, &dsn, &l.query)
                .await
                .map_err(|why| format!("The query for {name} didn't give a list: {why}"));
        }
        if !l.solution_id.is_empty() {
            let sol = self.other(team, &l.solution_id).await.map_err(broken)?;
            let sol = sol.ok_or_else(|| {
                format!("The solution {name} reads was deleted. Pick another one.")
            })?;
            let db = self.db().await.map_err(broken)?;
            let run = store::latest_result(&db, &sol.row.id).await;
            drop(db);
            let run = run
                .ok()
                .flatten()
                .ok_or_else(|| format!("{} has no result yet. Run it first.", sol.row.name))?;
            return files::read(store::result_path(&self.data, &run))
                .await
                .map_err(|_| format!("{}'s latest result is gone. Run it again.", sol.row.name));
        }
        if me.is_empty() {
            return Err(format!("Upload the file for {name}."));
        }
        files::read(store::list_path(&self.data, me, name))
            .await
            .map_err(|_| format!("The file for {name} is gone. Upload it again."))
    }

    /// The lists of the solution `me`, "" for a new one: those `sent` with
    /// the request, and the rest as they are now; or why they can't be
    /// read. Go's `loadLists`.
    pub(super) async fn load_lists(
        &self,
        lists: &[ListRef],
        sent: &AllSent,
        me: &str,
        team: &str,
    ) -> std::result::Result<Lists, String> {
        let mut out = Lists::new();
        for l in lists {
            let key = list_key(&l.name);
            if let Some(s) = sent.get(&key) {
                out.insert(key, s.list.clone());
                continue;
            }
            let b = self.list_bytes(l, me, team).await?;
            let name = l.name.clone();
            let list = files::work(b.len(), move || List::read(&name, &b)).await;
            out.insert(key, Arc::new(list.map_err(|why| why + ".")?));
        }
        Ok(out)
    }

    /// Adds the company's days off to the lists of a plan that uses them.
    /// Go's `withCompanyDaysOff`.
    pub(super) async fn add_company_days_off(&self, result: &Value, lists: &mut Lists) {
        let ignored = result["ignore_company_days_off"].as_bool() == Some(true);
        if result["shape"].as_str() != Some("plan") || ignored {
            return;
        }
        let days = company::now(&self.db, self.secrets.as_ref()).await;
        if !days.is_empty() {
            lists.insert(list_key(COMPANY_DAYS_OFF), Arc::new(days_off(&days)));
        }
    }

    /// Plans `steps` for a list with `header`, reading what it needs into
    /// `src`; or why they can't be planned, for people.
    pub(super) async fn planned(
        &self,
        db: &AsyncPgDb,
        src: &mut Source,
        header: &[String],
        steps: &Steps,
        me: &str,
    ) -> std::result::Result<Plan, String> {
        let path: Vec<String> = Some(me)
            .filter(|me| !me.is_empty())
            .into_iter()
            .map(str::to_owned)
            .collect();
        loop {
            match src.plan(header, steps, 1, &path) {
                Ok(plan) => return Ok(plan),
                Err(Stop::Failure(why)) => return Err(why),
                Err(Stop::Need(want)) => self.load(db, src, want).await,
            }
        }
    }

    /// A solution of `src`'s team; none when there isn't one.
    pub(super) async fn sub(&self, db: &AsyncPgDb, src: &mut Source, id: &str) -> Option<Rc<Sol>> {
        if !src.solutions.contains_key(id) {
            self.load(db, src, Want::Solution(id.to_owned())).await;
        }
        src.solutions.get(id).cloned().flatten()
    }

    /// Whether `steps` ask solution `id`, directly or deeper down.
    pub(super) async fn asks(
        &self,
        db: &AsyncPgDb,
        src: &mut Source,
        steps: &Steps,
        id: &str,
    ) -> bool {
        loop {
            match src.asks(steps, id, 1) {
                Ok(asks) => return asks,
                Err(Stop::Failure(_)) => return false,
                Err(Stop::Need(want)) => self.load(db, src, want).await,
            }
        }
    }

    /// Reads what a plan needs into `src`: only what is its team's.
    pub(super) async fn load(&self, db: &AsyncPgDb, src: &mut Source, want: Want) {
        let team = src.team.clone();
        let theirs = |t: &Option<String>| t.as_deref().unwrap_or("") == team;
        match want {
            Want::Solution(id) => {
                let sol = store::get(db, self.secrets.as_ref(), &id).await;
                let sol = sol.ok().flatten().filter(|s| s.team() == team);
                let sol = sol.map(|s| {
                    Rc::new(Sol {
                        steps: Steps::of(s.steps()),
                        id: s.row.id,
                        name: s.row.name,
                    })
                });
                src.solutions.insert(id, sol);
            }
            Want::Model(id) => {
                let m = self.shelf.get(db, &id).await.ok().flatten();
                src.models.insert(id, m.filter(|m| theirs(&m.row.team_id)));
            }
            Want::Forecast(id) => {
                let fc = crate::visits::store::forecast(db, &id).await;
                let fc = fc.ok().flatten().filter(|f| theirs(&f.team_id));
                src.forecasts.insert(id, fc);
            }
            Want::Ready(id) => {
                let fc = crate::visits::store::forecast(db, &id).await;
                let ready = match fc.ok().flatten().filter(|f| theirs(&f.team_id)) {
                    Some(fc) => self.histories.get(&self.visits(), &fc).await,
                    None => Err("It was deleted. Pick another one.".into()),
                };
                src.ready.insert(id, ready);
            }
            Want::Lists(id) => {
                let sol = src.solutions.get(&id).cloned().flatten();
                let lists = match sol {
                    Some(s) => {
                        let none = AllSent::new();
                        self.load_lists(&s.steps.lists, &none, &id, &team).await
                    }
                    None => Ok(Lists::new()),
                };
                src.lists.insert(id, lists.map(Arc::new));
            }
        }
    }
}

/// The company's days off as a list a plan reads. Go's
/// `companyDaysOffList`.
fn days_off(days: &[DayOff]) -> List {
    let row = |d: &DayOff| {
        vec![
            d.salesperson.clone(),
            daysoff::date(d.start),
            daysoff::date(d.end),
        ]
    };
    List {
        name: COMPANY_DAYS_OFF.to_owned(),
        header: ["person", "date", "end"].map(str::to_owned).to_vec(),
        rows: days.iter().map(row).collect(),
    }
}
