// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Where a solution's rows and lists come from: a file sent or kept, a table
//! dataset, a query through a saved connection, or another solution's result;
//! and what a plan reads of the models, solutions and forecasts it asks.

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use kakarot::{Code, Error, Result};
use kinetio::time::timeout;
use mimir_api::mimir::v1 as pb;
use mimir_store as tables;
use serde_json::Value;
use stormbreaker::driver::postgres::AsyncPgDb;

use super::excel;
use super::heads;
use super::input::Object;
use super::lists::{List, Lists};
use super::plan::{list_key, normal, Join, ListRef, Plan, Sol, Source, Steps, Stop, Want};
use super::service::Solutions;
use super::shape::COMPANY_DAYS_OFF;
use super::shared::{Call, NotRead, Query, ReadFrom, SHARED};
use super::store::{self, Solution};
use super::table::{Table, Unread};
use crate::auth::{failed_precondition, internal, rate_limited, Principal, DATABASE_QUERY};
use crate::connections::conns;
use crate::connections::fetch::{self, Most, NoCsv, MAX_COLUMNS};
use crate::datasets::archs::TABLE;
use crate::datasets::keep::table_path;
use crate::datasets::tidy;
use crate::files;
use crate::scorings::models::invalid;
use crate::settings::company;
use crate::settings::daysoff::{self, DayOff};
use crate::text::go_quote;

/// Go's `maxCSVBytes` (`training.MaxTableBytes`).
pub const MAX_CSV_BYTES: usize = 64 << 20;
const MAX_LISTS: usize = 10;
/// The longest name of a list.
const LONGEST_NAME: usize = 60;
/// How long a call waits for a list sent with it to be read.
const PATIENCE: Duration = Duration::from_secs(2 * 60);

/// What a call is told that waited for others' lists all it can.
const BUSY: &str = "The server is busy reading other lists. Try again in a moment.";

/// Where rows a request gives came from.
#[allow(clippy::large_enum_variant)] // one a request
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

impl Drop for Sent {
    /// Frees a large file away from the core, also for a request that is
    /// refused.
    fn drop(&mut self) {
        if self.csv.len() > files::SMALL {
            files::let_go(std::mem::take(&mut self.csv));
        }
    }
}

/// The lists sent with a request, by [`list_key`].
pub type AllSent = HashMap<String, Sent>;

fn before(why: impl Into<String>) -> Error {
    Error::new(failed_precondition(), why.into())
}

/// For a call that gave up waiting for lists to be read.
pub(super) fn busy() -> Error {
    Error::new(rate_limited(), BUSY)
}

/// Whether rows are to be read through a connection.
pub fn from_query(r: &pb::SolutionRows) -> bool {
    r.connection.is_some() || !r.query.trim().is_empty()
}

/// Whether a request gives any rows of its own.
pub fn gives_rows(r: &pb::SolutionRows) -> bool {
    !r.csv.is_empty() || !r.dataset_id.is_empty() || from_query(r)
}

/// A list sent as CSV or as an Excel workbook, its first sheet, as CSV.
pub async fn list_file(b: Vec<u8>) -> Result<Vec<u8>> {
    if b.len() > MAX_CSV_BYTES {
        return Err(invalid(format!(
            "That file is too big. Lists up to {} MB work here.",
            MAX_CSV_BYTES >> 20
        )));
    }
    if !b.starts_with(b"PK\x03\x04") && !b.starts_with(excel::OLE) {
        return Ok(files::work(b.len(), move || tidy::commas(&b)).await);
    }
    files::work(b.len(), move || excel::workbook_csv(&b, MAX_CSV_BYTES))
        .await
        .map_err(|excel::Bad(why)| {
            invalid(format!(
                "That Excel file can't be read: {why}. Save it as CSV and send that."
            ))
        })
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
    /// `kept`, when there is one.
    pub(super) async fn request_rows(
        &self,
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
                rows: list_file(rows.csv).await?,
                from: Origin::Upload,
            });
        }
        if !rows.dataset_id.is_empty() {
            let d = self
                .table(p, &rows.dataset_id)
                .await?
                .map_err(|d| invalid(format!("{d} isn't a table; pick a table dataset.")))?;
            let b = files::dataset(&self.data, &d.id).await;
            return Ok(Given {
                rows: b.map_err(|e| internal("read dataset", e))?,
                from: Origin::Dataset(d),
            });
        }
        if asked {
            let (conn, connection_id) = self.query_connection(p, &rows).await?;
            let query = rows.query.trim().to_owned();
            return Ok(Given {
                rows: self.sets().fetch_csv(&conn, &query, Most::TABLE).await?,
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

    /// The saved connection a request reads rows through, and its id.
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
            return Err(invalid("Pick a saved connection to read the list through."));
        };
        if rows.query.trim().is_empty() {
            return Err(invalid(
                "Write the query that gives the list, or the path to call for a web API.",
            ));
        }
        self.sets().use_connection(p, Some(conn)).await
    }

    /// A saved solution's rows, or why they can't be read, for people.
    pub(super) async fn stored_rows(&self, sol: &Solution) -> std::result::Result<Vec<u8>, String> {
        let row = &sol.row;
        if !row.driver.is_empty() {
            return self
                .query(&row.driver, &sol.dsn, &row.source_query)
                .await
                .map_err(|why| match why {
                    NoCsv::TooBig(most) => format!(
                        "The query gives more than {} MB. Pick fewer rows or columns under Change.",
                        most >> 20
                    ),
                    NoCsv::Failed(why) => format!("The query didn't give the list: {why}"),
                });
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
    ) -> std::result::Result<Vec<u8>, NoCsv> {
        fetch::as_csv(self.db.url(), driver, dsn, query, Most::TABLE).await
    }

    /// A request's lists as they are kept, and the files sent for them. A list
    /// sent with no rows keeps the file the solution `me` has for it.
    pub(super) async fn lists_of(
        &self,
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
                let csv = list_file(rows.csv).await?;
                let called = name.clone();
                let read = move || List::read(&called, &csv).map(|list| (list, csv));
                let read = timeout(PATIENCE, SHARED.aside(read)).await;
                let (list, csv) = read.map_err(|_| busy())?.map_err(invalid)?;
                let list = Arc::new(list);
                sent.insert(list_key(&name), Sent { csv, list });
            } else if !rows.dataset_id.is_empty() {
                let d = self
                    .table(p, &rows.dataset_id)
                    .await?
                    .map_err(|d| invalid(format!("{d} isn't a table; pick a table for {name}.")))?;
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
        let sol = store::get(&db, self.secrets.as_ref(), id).await?;
        Ok(sol.filter(|s| s.team() == team))
    }

    /// Where a list of the solution `me` is read from, and what to say when it
    /// isn't there; or why there is nothing to read.
    async fn place_of(
        &self,
        l: &ListRef,
        me: &str,
        team: &str,
    ) -> std::result::Result<(ReadFrom, String), String> {
        let name = &l.name;
        if !l.dataset_id.is_empty() {
            let gone = format!("The table for {name} was deleted. Pick another one.");
            let path = table_path(&self.data, &l.dataset_id);
            return Ok((ReadFrom::File(path), gone));
        }
        let broken = |e: Error| e.message;
        if !l.connection_id.is_empty() {
            let gone = || format!("The connection for {name} is gone. Pick another one.");
            let secrets = self.secrets.as_ref().ok_or_else(gone)?;
            let db = self.db().await.map_err(broken)?;
            let c = crate::connections::store::get(&db, secrets, &l.connection_id).await;
            let c = c
                .map_err(broken)?
                .filter(|c| conns::is_database(&c.kind) || c.kind == "webapi")
                .ok_or_else(gone)?;
            let (driver, dsn) = conns::source(&c.kind, &c.settings, &c.secret);
            let query = Query {
                own: self.db.url().map(str::to_owned),
                driver,
                dsn,
                query: l.query.clone(),
            };
            return Ok((ReadFrom::Query(Arc::new(query)), gone()));
        }
        if !l.solution_id.is_empty() {
            let sol = self.other(team, &l.solution_id).await.map_err(broken)?;
            let sol = sol.ok_or_else(|| {
                format!("The solution {name} reads was deleted. Pick another one.")
            })?;
            let db = self.db().await.map_err(broken)?;
            let run = store::latest_result(&db, &sol.row.id).await;
            let run = run
                .map_err(broken)?
                .ok_or_else(|| format!("{} has no result yet. Run it first.", sol.row.name))?;
            let gone = format!("{}'s latest result is gone. Run it again.", sol.row.name);
            let path = store::result_path(&self.data, &run);
            return Ok((ReadFrom::File(path), gone));
        }
        if me.is_empty() {
            return Err(format!("Upload the file for {name}."));
        }
        let gone = format!("The file for {name} is gone. Upload it again.");
        let path = store::list_path(&self.data, me, name);
        Ok((ReadFrom::File(path), gone))
    }

    /// A list of the solution `me` as it is now, ready for `joins`, or why it
    /// can't be read.
    async fn read_list(
        &self,
        call: &mut Call,
        l: &ListRef,
        joins: Vec<Join>,
        me: &str,
        team: &str,
    ) -> std::result::Result<Arc<Table>, String> {
        let name = &l.name;
        let (from, gone) = self.place_of(l, me, team).await?;
        if let (ReadFrom::File(path), true) = (&from, call.columns) {
            let head = heads::of(path.clone(), &mut false).await;
            return Ok(Arc::new(Table::empty(head.ok_or(gone)?.columns)));
        }
        let read = SHARED.get(&from, joins, call).await;
        read.map_err(|why| match why {
            NotRead::List(Unread::Gone) => gone,
            NotRead::List(why) => why.words(name) + ".",
            NotRead::TooMuch => format!(
                "The query for {name} gives more than {} MB. Pick fewer rows or columns.",
                Most::TABLE.bytes >> 20
            ),
            NotRead::Failed(why) => format!("The query for {name} didn't give a list: {why}"),
            NotRead::Busy => BUSY.to_owned(),
        })
    }

    /// The lists of the solution `me`, "" for a new one, that `steps` look
    /// something up in, and the `others`, by [`list_key`]: those `sent` with
    /// the request, and the rest as they are now; or why they can't be read.
    pub(super) async fn load_lists(
        &self,
        call: &mut Call,
        steps: &Steps,
        others: &[String],
        sent: &AllSent,
        me: &str,
        team: &str,
    ) -> std::result::Result<Lists, String> {
        // A plan with more is refused, so nothing is made for it, nor for whoever
        // looks nothing up.
        let brings = steps.joins.iter().map(|l| l.bring.len()).sum::<usize>();
        let looks_up = brings <= MAX_COLUMNS && !call.columns;
        let mut out = Lists::new();
        for l in &steps.lists {
            let key = list_key(&l.name);
            let named = |join: &&Join| list_key(&join.list) == key;
            let mut joins: Vec<Join> = steps.joins.iter().filter(named).cloned().collect();
            if joins.is_empty() && !others.contains(&key) {
                continue;
            }
            if let Some(s) = sent.get(&key) {
                out.insert(key, s.list.clone());
                continue;
            }
            if !looks_up {
                joins.clear();
            }
            let table = self.read_list(call, l, joins, me, team).await?;
            out.insert(key, Arc::new(List::new(&l.name, table)));
        }
        Ok(out)
    }

    /// Adds the company's days off to the lists of a plan that uses them.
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
    pub(crate) async fn planned(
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
                // Those of the solution itself, which `src` was given or which
                // are read from what it keeps, as for one that another asks.
                Err(Stop::Need(Want::Lists(id))) if id == me => {
                    let lists = self.kept_lists(src, steps, me).await;
                    src.lists.insert(id, lists);
                }
                Err(Stop::Need(want)) => {
                    let read = self.load(db, src, want).await;
                    read.map_err(|e| e.message)?;
                }
            }
        }
    }

    /// The lists the solution `id` of `src`'s team keeps, that its `steps` look
    /// something up in.
    async fn kept_lists(
        &self,
        src: &mut Source,
        steps: &Steps,
        id: &str,
    ) -> std::result::Result<Arc<Lists>, String> {
        let (call, none) = (&mut src.call, AllSent::new());
        let lists = self.load_lists(call, steps, &[], &none, id, &src.team);
        lists.await.map(Arc::new)
    }

    /// A solution of `src`'s team; none when there isn't one.
    pub(super) async fn sub(
        &self,
        db: &AsyncPgDb,
        src: &mut Source,
        id: &str,
    ) -> Result<Option<Rc<Sol>>> {
        if !src.solutions.contains_key(id) {
            self.load(db, src, Want::Solution(id.to_owned())).await?;
        }
        Ok(src.solutions.get(id).cloned().flatten())
    }

    /// Whether `steps` ask solution `id`, directly or deeper down.
    pub(super) async fn asks(
        &self,
        db: &AsyncPgDb,
        src: &mut Source,
        steps: &Steps,
        id: &str,
    ) -> Result<bool> {
        loop {
            match src.asks(steps, id, 1) {
                Ok(asks) => return Ok(asks),
                Err(Stop::Failure(_)) => return Ok(false),
                Err(Stop::Need(want)) => self.load(db, src, want).await?,
            }
        }
    }

    /// Reads what a plan needs into `src`: only what is its team's.
    pub(super) async fn load(&self, db: &AsyncPgDb, src: &mut Source, want: Want) -> Result<()> {
        let team = src.team.clone();
        let theirs = |t: &Option<String>| t.as_deref().unwrap_or("") == team;
        match want {
            Want::Solution(id) => {
                let sol = store::get(db, self.secrets.as_ref(), &id).await?;
                let sol = sol.filter(|s| s.team() == team).map(|s| {
                    Rc::new(Sol {
                        steps: Steps::of(s.steps()),
                        id: s.row.id,
                        name: s.row.name,
                    })
                });
                src.solutions.insert(id, sol);
            }
            Want::Model(id) => {
                let m = self.shelf.get(db, &id).await?;
                src.models.insert(id, m.filter(|m| theirs(&m.row.team_id)));
            }
            Want::Forecast(id) => {
                let fc = crate::visits::store::forecast(db, &id).await?;
                src.forecasts.insert(id, fc.filter(|f| theirs(&f.team_id)));
            }
            Want::Ready(id) => {
                let fc = crate::visits::store::forecast(db, &id).await?;
                let ready = match fc.filter(|f| theirs(&f.team_id)) {
                    Some(fc) => self.histories.get(&self.visits(), &fc).await,
                    None => Err("It was deleted. Pick another one.".into()),
                };
                src.ready.insert(id, ready);
            }
            Want::Lists(id) => {
                let sol = src.solutions.get(&id).cloned().flatten();
                let lists = match sol {
                    Some(sol) => self.kept_lists(src, &sol.steps, &id).await,
                    None => Ok(Arc::default()),
                };
                src.lists.insert(id, lists);
            }
        }
        Ok(())
    }
}

/// The company's days off as a list a plan reads.
fn days_off(days: &[DayOff]) -> List {
    let row = |d: &DayOff| {
        vec![
            d.salesperson.clone(),
            daysoff::date(d.start),
            daysoff::date(d.end),
        ]
    };
    let header = ["person", "date", "end"].map(str::to_owned).to_vec();
    let rows: Vec<Vec<String>> = days.iter().map(row).collect();
    List::made(COMPANY_DAYS_OFF, header, &rows)
}
