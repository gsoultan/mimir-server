// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! `TrySolution`, `CreateSolution`, `UpdateSolution`, `RunSolution`,
//! `CancelSolution`, `StartSolutionRun` and `AnswerSolution`. They ask models
//! or need the runner in this process, so they are served only where it runs.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use kakarot::{grpcx, Code, Ctx, Error, Result};
use mimir_api::mimir::v1 as pb;
use mimir_runtime::Cancel;
use mimir_store as tables;
use serde_json::Value;
use stormbreaker::driver::postgres::AsyncPgDb;

use super::answer::{Asking, Row};
use super::check::TRY_ROWS;
use super::making::{empty, Checked, Made};
use super::plan::{list_key, Source, Steps};
use super::queue::{self, Refused};
use super::service::{no_solution, run_proto, SolutionService, Solutions};
use super::shape::{given, Shape, Shaped};
use super::sources::{busy, gives_rows, list_file, AllSent, Origin, Sent};
use super::step::Checks;
use super::store::{self, Solution};
use crate::accounts::service::{actor, clean_name};
use crate::accounts::store::new_id;
use crate::asking::Stopping;
use crate::auth::{failed_precondition, rate_limited, Principal};
use crate::background::Queue;
use crate::benchmarks::store::now;
use crate::connections::fetch::MAX_COLUMNS;
use crate::files;
use crate::rows::Held;
use crate::scorings::models::{caller, endpoint, invalid};

/// How many of a list's rows a try reads to make a timeline's.
const TIMELINE_ROWS: usize = 5000;
const MAX_ANSWER_ROWS: usize = 100;
/// The most time a call that asks models may take. Each question has its
/// own limit as well.
const LONGEST: Duration = Duration::from_secs(2 * 60);
/// The longest that says what each row is.
const LONGEST_ABOUT: usize = 80;

const NOTHING: &str = "Add a question, or a step that puts the columns together.";

/// The solution calls beside a runner.
pub struct Solved {
    pub(crate) solutions: Solutions,
    queue: Queue,
}

impl Solutions {
    /// These calls, for the runner that `queue` wakes.
    pub fn beside(&self, queue: Queue) -> Rc<Solved> {
        Rc::new(Solved {
            solutions: self.clone(),
            queue,
        })
    }

    /// Adds the calls that ask models or queue work for the runner that
    /// `queue` wakes.
    pub fn add_queue_calls(&self, svc: &grpcx::Service<SolutionService>, queue: Queue) {
        let s = self.beside(queue);
        svc.unary("TrySolution", endpoint(&s, Solved::r#try));
        svc.unary("CreateSolution", endpoint(&s, Solved::create));
        svc.unary("UpdateSolution", endpoint(&s, Solved::update));
        svc.unary("RunSolution", endpoint(&s, Solved::run));
        svc.unary("CancelSolution", endpoint(&s, Solved::cancel));
        svc.unary("StartSolutionRun", endpoint(&s, Solved::start));
        svc.unary("AnswerSolution", endpoint(&s, Solved::answer));
    }
}

/// The word to stop a call that asks models: when it takes too long, or
/// when the caller leaves.
fn stopping() -> Stopping {
    Stopping(Cancel::until(Instant::now() + LONGEST))
}

/// A solution's name and what each row is, checked.
fn fields(name: &str, about: &str) -> Result<(String, String)> {
    let name = clean_name("solution", name)?;
    let about = about.trim();
    if about.chars().count() > LONGEST_ABOUT {
        return Err(invalid(format!(
            "Say what each row is in under {LONGEST_ABOUT} letters, such as \"a machine\"."
        )));
    }
    Ok((name, about.to_owned()))
}

fn before(why: &str) -> Error {
    Error::new(failed_precondition(), why)
}

/// Why a change or a run was refused; `running` says what to do about one
/// going on.
fn refused(e: Refused, running: &str) -> Error {
    match e {
        Refused::Running => before(running),
        Refused::TooMany => Error::new(
            rate_limited(),
            "Ten runs are already waiting; send more once some are done.",
        ),
        Refused::Missing => no_solution(),
        Refused::Failed(e) => e,
    }
}

/// The files kept for a solution: those sent for the lists it has.
fn list_files(data: &str, id: &str, steps: &Value, sent: AllSent) -> queue::Files {
    let lists = Steps::of(steps).lists;
    let names: HashMap<String, String> = lists
        .into_iter()
        .map(|l| (list_key(&l.name), l.name))
        .collect();
    let file = |(key, mut s): (String, Sent)| {
        let path = store::list_path(data, id, names.get(&key)?);
        Some((path, std::mem::take(&mut s.csv)))
    };
    sent.into_iter().filter_map(file).collect()
}

/// The rows, and those to keep with the solution: a file sent with it.
async fn kept_too(rows: Vec<u8>, from: &Origin) -> (Vec<u8>, Option<Vec<u8>>) {
    if !matches!(from, Origin::Upload) {
        return (rows, None);
    }
    let (rows, kept) = files::twice(rows).await;
    (rows, Some(kept))
}

fn rows_proto(rows: Vec<Row>) -> Vec<pb::Row> {
    rows.into_iter().map(|values| pb::Row { values }).collect()
}

/// A result made of a try's rows, all of it.
struct Tried {
    header: Vec<String>,
    rows: Vec<Row>,
    notes: Option<Value>,
}

fn shaped(shape: &Shape, rows: Vec<Row>, stop: &Cancel) -> std::result::Result<Tried, String> {
    let stop = || stop.is_cancelled();
    let Shaped {
        header,
        mut rows,
        notes,
        ..
    } = shape.apply(given(rows), &stop)?;
    let mut all = Vec::new();
    while let Some(row) = rows.next()? {
        all.push(row);
    }
    drop(rows);
    Ok(Tried {
        header,
        rows: all,
        notes,
    })
}

impl Solved {
    /// A solution for a reply, with its newest run and result.
    async fn proto(
        &self,
        db: &AsyncPgDb,
        sol: &Solution,
        latest: Option<&tables::SolutionRun>,
        with_result: bool,
    ) -> pb::Solution {
        let result = if with_result {
            store::latest_result(db, &sol.row.id).await.ok().flatten()
        } else {
            None
        };
        self.solutions.reply(db, sol, latest, result.as_ref()).await
    }

    /// A few rows answered now, and the result they make.
    async fn r#try(
        &self,
        ctx: Ctx,
        req: pb::TrySolutionRequest,
    ) -> Result<pb::TrySolutionResponse> {
        let (s, p) = (&self.solutions, caller(&ctx)?);
        let me = &req.solution_id;
        let rows = req.rows.unwrap_or_default();
        let rows = s.request_rows(p, rows, me).await?.rows;
        let Made { steps, sent } = s.steps_of(p, req.steps, me).await?;
        let Checked {
            rows: list,
            plan,
            shape,
        } = s.check_plan(p, rows, &steps, &sent, me).await?;
        drop(sent);
        let stopping = stopping();
        let word = &stopping.0;
        let shape = Arc::new(shape);
        let tried = rows_to_try(list, &shape, word).await.map_err(invalid)?;
        let read = i32::try_from(tried.len()).unwrap_or(i32::MAX);
        let db = s.db().await?;
        let by = Asking {
            db: &db,
            shelf: &s.shelf,
            stop: word,
        };
        let checks = Checks::new(plan.questions.len(), &plan.steps);
        let (rows, checks) = plan.answer_all(&by, tried, Some(checks)).await;
        drop(db);
        if word.is_cancelled() {
            return Err(Error::new(Code::TIMEOUT, "It took too long."));
        }
        let rows: Vec<Row> = rows.into_iter().flatten().collect();
        let checks = checks.unwrap_or_default();
        let (made, stop) = (rows.clone(), word.clone());
        let made = files::aside(move || shaped(&shape, made, &stop)).await;
        let made = made.map_err(|why| invalid(why + "."))?;
        Ok(pb::TrySolutionResponse {
            added: i32::try_from(plan.columns.len() - plan.header).unwrap_or(i32::MAX),
            read,
            checks: checks.proto(plan.questions(), &plan.steps),
            columns: plan.columns,
            rows: rows_proto(rows),
            result_columns: made.header,
            result: rows_proto(made.rows),
            notes: made.notes.map(|n| n.to_string()).unwrap_or_default(),
        })
    }

    /// A solution kept, and its first run queued.
    async fn create(
        &self,
        ctx: Ctx,
        req: pb::CreateSolutionRequest,
    ) -> Result<pb::CreateSolutionResponse> {
        let (s, p) = (&self.solutions, caller(&ctx)?);
        let (name, about) = fields(&req.name, &req.about)?;
        let Some(rows) = req.rows else {
            return Err(invalid(
                "Give the rows: a CSV or Excel file, a table dataset, or a query.",
            ));
        };
        let got = s.request_rows(p, rows, "").await?;
        let made = s.steps_of(p, req.steps, "").await?;
        if empty(&made.steps) {
            return Err(invalid(NOTHING));
        }
        let (rows, upload) = kept_too(got.rows, &got.from).await;
        let checked = s.check_plan(p, rows, &made.steps, &made.sent, "").await?;
        checked.let_go();
        let asked = super::steps::arr(&made.steps, "questions").len();
        let id = new_id();
        let mut kept = list_files(&s.data, &id, &made.steps, made.sent);
        kept.extend(upload.map(|b| (store::rows_path(&s.data, &id), b)));
        let mut row = tables::Solution {
            id: id.clone(),
            create_time: now(),
            team_id: Some(p.team().to_owned()),
            name,
            about,
            dataset_id: String::new(),
            driver: String::new(),
            dsn: String::new(),
            connection_id: String::new(),
            source_query: String::new(),
            steps: made.steps,
            created_by: actor(p),
        };
        let detail = format!("{asked} questions on {}", got.from.words());
        s.read_from(&mut row, got.from)?;
        let bytes = kept.iter().map(|(_, b)| b.len()).sum();
        let (db, data, by) = (s.db().await?, s.data.clone(), actor(p));
        let to = db.clone();
        let made = files::to_its_end(bytes, async move {
            let made = async {
                if !kept.is_empty() {
                    queue::write(&data, &id, kept).await?;
                }
                queue::create(&to, row, &by).await
            };
            let made = made.await;
            if made.is_err() {
                let _ = files::remove([store::dir(&data, &id)]).await;
            }
            made
        });
        let (row, run) = made.await?;
        s.record
            .audit(p, "solution.created", &row.name, &detail)
            .await;
        self.queue.kick();
        let sol = s.opened(row)?;
        Ok(pb::CreateSolutionResponse {
            solution: Some(self.proto(&db, &sol, Some(&run), false).await),
        })
    }

    /// A solution changed, and a run with the changes queued.
    async fn update(
        &self,
        ctx: Ctx,
        req: pb::UpdateSolutionRequest,
    ) -> Result<pb::UpdateSolutionResponse> {
        let (s, p) = (&self.solutions, caller(&ctx)?);
        let db = s.db().await?;
        let mut sol = s.owned(&db, p, &req.id).await?;
        drop(db);
        let id = sol.row.id.clone();
        (sol.row.name, sol.row.about) = fields(&req.name, &req.about)?;
        let given = req.rows.filter(gives_rows);
        let new_rows = given.is_some();
        let (rows, from) = match given {
            Some(rows) => {
                let got = s.request_rows(p, rows, "").await?;
                (got.rows, got.from)
            }
            None => {
                let rows = s.stored_rows(&sol).await;
                (rows.map_err(|why| before(&why))?, Origin::Kept)
            }
        };
        let made = s.steps_of(p, req.steps, &id).await?;
        if empty(&made.steps) {
            return Err(invalid(NOTHING));
        }
        let (rows, upload) = kept_too(rows, &from).await;
        let checked = s.check_plan(p, rows, &made.steps, &made.sent, &id).await?;
        checked.let_go();
        let lists = list_files(&s.data, &id, &made.steps, made.sent);
        sol.row.steps = made.steps;
        if new_rows {
            s.read_from(&mut sol.row, from)?;
        }
        let bytes = lists.iter().map(|(_, b)| b.len()).sum::<usize>();
        let bytes = bytes + upload.as_ref().map_or(0, Vec::len);
        let (db, data, by) = (s.db().await?, s.data.clone(), actor(p));
        let (to, row) = (db.clone(), sol.row.clone());
        let run = files::to_its_end(bytes, async move {
            queue::update(&to, &data, &row, lists, new_rows, upload, &by).await
        })
        .await
        .map_err(|e| refused(e, "It's running. Stop it first, or wait until it's done."))?;
        s.record
            .audit(p, "solution.changed", &sol.row.name, "")
            .await;
        self.queue.kick();
        Ok(pb::UpdateSolutionResponse {
            solution: Some(self.proto(&db, &sol, Some(&run), true).await),
        })
    }

    /// Queues a run of a solution over `upload`, or its saved rows when none.
    pub(crate) async fn begin(
        &self,
        db: &AsyncPgDb,
        p: &Principal,
        sol: &Solution,
        upload: Option<Vec<u8>>,
    ) -> Result<tables::SolutionRun> {
        let what = match upload {
            Some(_) => "a list an app sent",
            None => "its saved rows",
        };
        let s = &self.solutions;
        let bytes = upload.as_ref().map_or(0, Vec::len);
        let (to, data, by) = (db.clone(), s.data.clone(), actor(p));
        let id = sol.row.id.clone();
        let run = files::to_its_end(bytes, async move {
            queue::start(&to, &data, &id, upload, &by).await
        })
        .await
        .map_err(|e| refused(e, "It's already waiting to run."))?;
        s.record.audit(p, "solution.run", &sol.row.name, what).await;
        self.queue.kick();
        Ok(run)
    }

    async fn run(&self, ctx: Ctx, req: pb::RunSolutionRequest) -> Result<pb::RunSolutionResponse> {
        let p = caller(&ctx)?;
        let db = self.solutions.db().await?;
        let sol = self.solutions.owned(&db, p, &req.id).await?;
        let run = self.begin(&db, p, &sol, None).await?;
        Ok(pb::RunSolutionResponse {
            solution: Some(self.proto(&db, &sol, Some(&run), true).await),
            run: Some(run_proto(&run)),
        })
    }

    /// Its waiting and running runs stopped.
    async fn cancel(
        &self,
        ctx: Ctx,
        req: pb::CancelSolutionRequest,
    ) -> Result<pb::CancelSolutionResponse> {
        let p = caller(&ctx)?;
        let db = self.solutions.db().await?;
        let sol = self.solutions.owned(&db, p, &req.id).await?;
        let stopped = queue::cancel(&db, &sol.row.id).await?;
        if stopped.is_empty() {
            return Err(before("It isn't running."));
        }
        for id in &stopped {
            self.queue.cut(id);
        }
        let latest = store::latest_run(&db, &sol.row.id).await.ok().flatten();
        Ok(pb::CancelSolutionResponse {
            solution: Some(self.proto(&db, &sol, latest.as_ref(), true).await),
        })
    }

    /// A whole list an app sent, checked against a solution before it is
    /// queued, so that one missing a column fails at once.
    pub(crate) async fn sent_list(
        &self,
        p: &Principal,
        sol: &Solution,
        file: Vec<u8>,
    ) -> Result<Vec<u8>> {
        if file.is_empty() {
            return Err(invalid(
                "Send the list: a CSV file with a header row, or an Excel workbook.",
            ));
        }
        let rows = list_file(file).await?;
        let (rows, copy) = files::twice(rows).await;
        let checked = self.solutions.check_rows(p, copy, sol).await?;
        checked.let_go();
        Ok(rows)
    }

    /// A run over a list an app sent.
    async fn start(
        &self,
        ctx: Ctx,
        req: pb::StartSolutionRunRequest,
    ) -> Result<pb::StartSolutionRunResponse> {
        let p = caller(&ctx)?;
        let db = self.solutions.db().await?;
        let sol = self.solutions.owned(&db, p, &req.id).await?;
        let rows = self.sent_list(p, &sol, req.file).await?;
        let run = self.begin(&db, p, &sol, Some(rows)).await?;
        Ok(pb::StartSolutionRunResponse {
            run: Some(run_proto(&run)),
        })
    }

    async fn answer(
        &self,
        ctx: Ctx,
        req: pb::AnswerSolutionRequest,
    ) -> Result<pb::AnswerSolutionResponse> {
        let p = caller(&ctx)?;
        let db = self.solutions.db().await?;
        let sol = self.solutions.owned(&db, p, &req.id).await?;
        let rows = req.rows.into_iter().map(|r| r.fields).collect();
        self.answer_rows(&db, &sol, rows).await
    }

    /// Answers rows an app sent, now.
    pub(crate) async fn answer_rows(
        &self,
        db: &AsyncPgDb,
        sol: &Solution,
        rows: Vec<HashMap<String, String>>,
    ) -> Result<pb::AnswerSolutionResponse> {
        if rows.is_empty() {
            return Err(invalid("Send at least one row."));
        }
        if rows.len() > MAX_ANSWER_ROWS {
            return Err(invalid(format!(
                "Send up to {MAX_ANSWER_ROWS} rows at once."
            )));
        }
        let s = &self.solutions;
        let (header, list) = table_of(rows).await?;
        let mut src = Source::new(sol.team());
        let steps = Steps::of(sol.steps());
        let plan = s.planned(db, &mut src, &header, &steps, &sol.row.id).await;
        let plan = plan.map_err(|why| match src.call.busy {
            true => busy(),
            false => before(&why),
        })?;
        plan.prepare().await;
        let (plan, picks) = plan.for_rows();
        let stopping = stopping();
        let by = Asking {
            db,
            shelf: &s.shelf,
            stop: &stopping.0,
        };
        let (answers, _) = plan.answer_all(&by, list, None).await;
        if stopping.0.is_cancelled() {
            return Err(Error::new(
                Code::TIMEOUT,
                "It took too long. Send fewer rows at once.",
            ));
        }
        let added = plan.columns.get(header.len()..).unwrap_or_default();
        let answer = |row: Option<Row>| {
            let Some(row) = row else {
                // The answers stay in line with the rows sent.
                return pb::SolutionAnswer {
                    problem: "Left out by a step that keeps only some rows.".into(),
                    ..pb::SolutionAnswer::default()
                };
            };
            let mut problem = row.last().cloned().unwrap_or_default();
            if problem.is_empty() {
                problem = picks.left_out(&row);
            }
            let named = added.iter().take(added.len().saturating_sub(1));
            let cells = row.into_iter().skip(header.len());
            pb::SolutionAnswer {
                values: named.cloned().zip(cells).collect(),
                problem,
            }
        };
        Ok(pb::AnswerSolutionResponse {
            columns: added.to_vec(),
            main: plan.main.clone(),
            answers: answers.into_iter().map(answer).collect(),
        })
    }
}

/// Rows as a table, its columns first. Away from the core when they send much:
/// a row may have any number of cells, but a table only so many columns.
async fn table_of(mut rows: Vec<HashMap<String, String>>) -> Result<(Vec<String>, Vec<Row>)> {
    // About as much work as reading this many bytes.
    let size = rows.iter().map(HashMap::len).sum::<usize>();
    let made = files::work(size.saturating_mul(32), move || {
        let header = header_of(&rows);
        if header.len() > MAX_COLUMNS {
            return None;
        }
        let row = |r: &mut HashMap<String, String>| -> Row {
            let cell = |h: &String| r.get_mut(h).map(std::mem::take);
            header
                .iter()
                .map(cell)
                .map(Option::unwrap_or_default)
                .collect()
        };
        let list = rows.iter_mut().map(row).collect();
        Some((header, list))
    });
    made.await.ok_or_else(|| {
        invalid(format!(
            "These rows have more than {MAX_COLUMNS} different columns. Send only the ones the solution needs."
        ))
    })
}

/// Every column rows send, in the order first seen; one row's by name. It
/// ends with the first past [`MAX_COLUMNS`].
fn header_of(rows: &[HashMap<String, String>]) -> Vec<String> {
    let mut header: Vec<&str> = Vec::new();
    let mut seen: HashSet<&str> = HashSet::new();
    for r in rows {
        let names = r.keys().map(|k| k.trim()).filter(|k| !k.is_empty());
        let room = (MAX_COLUMNS + 1).saturating_sub(header.len());
        let mut new: Vec<&str> = names.filter(|k| seen.insert(k)).take(room).collect();
        new.sort_unstable();
        header.append(&mut new);
    }
    header.into_iter().map(str::to_owned).collect()
}

/// The rows a try asks about: a list's first, or, for a timeline, those of
/// a few ids, each with every period.
async fn rows_to_try(
    mut list: Held,
    shape: &Arc<Shape>,
    stop: &Cancel,
) -> std::result::Result<Vec<Row>, String> {
    let timeline = !shape.periods().is_empty();
    let first = if timeline { TIMELINE_ROWS } else { TRY_ROWS };
    let rows = list.page(first).await;
    files::let_go(list);
    if !timeline {
        return Ok(rows);
    }
    let (shape, stop) = (shape.clone(), stop.clone());
    files::aside(move || {
        let most = TRY_ROWS.max(shape.periods().len().saturating_mul(5));
        let mut made = shape.expand(given(rows), &|| stop.is_cancelled())?.rows;
        let mut out = Vec::new();
        while out.len() < most {
            match made.next()? {
                Some(row) => out.push(row),
                None => break,
            }
        }
        Ok(out)
    })
    .await
    .map_err(|why: String| why + ".")
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn a_header_is_every_column_the_rows_send() {
        let row = |cells: &[&str]| {
            let cell = |k: &&str| ((*k).to_owned(), String::new());
            cells.iter().map(cell).collect::<HashMap<_, _>>()
        };
        let rows = [row(&["b", " a ", ""]), row(&["c", "a"])];
        assert_eq!(header_of(&rows), ["a", "b", "c"]);
    }

    /// Rows with these cells, each column's value its name again.
    fn sent(rows: &[std::ops::Range<usize>]) -> Vec<HashMap<String, String>> {
        let cell = |i| (format!("c{i:05}"), format!("c{i:05}"));
        let row = |cells: &std::ops::Range<usize>| cells.clone().map(cell).collect();
        rows.iter().map(row).collect()
    }

    #[test]
    fn rows_have_as_many_columns_as_a_table_and_no_more() {
        kinetio::block_on(async {
            // The second row has two of the first's, and one it hasn't.
            let rows = sent(&[0..MAX_COLUMNS - 1, MAX_COLUMNS - 3..MAX_COLUMNS]);
            let (header, list) = table_of(rows).await.unwrap();
            assert_eq!(header.len(), MAX_COLUMNS);
            assert!(header.is_sorted());
            assert_eq!(list[0][..MAX_COLUMNS - 1], header[..MAX_COLUMNS - 1]);
            assert_eq!(list[0][MAX_COLUMNS - 1], "");
            assert_eq!(
                list[1][MAX_COLUMNS - 4..],
                ["", "c00998", "c00999", "c01000"]
            );

            // However many more there are, nobody goes through them all.
            for rows in [[0..20_000, 0..1], [0..MAX_COLUMNS, 5..MAX_COLUMNS + 1]] {
                let rows = sent(&rows);
                assert_eq!(header_of(&rows).len(), MAX_COLUMNS + 1);
                let why = table_of(rows).await.unwrap_err();
                assert_eq!(
                    why.message,
                    "These rows have more than 1001 different columns. Send only the ones the solution needs."
                );
            }
        });
    }
}
