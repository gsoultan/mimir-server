// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! A solution's plan worked for rows: Go's `solutionPlan.answer`,
//! `forRows`, `leftOut` and `finish` (solutionrun.go), many rows at a
//! time, so that a question's rows are asked of its model together.

use std::future::Future;
use std::pin::Pin;

use mimir_runtime::Cancel;
use stormbreaker::driver::postgres::AsyncPgDb;

use super::calc::{self, Env};
use super::join::Lookup;
use super::plan::{Asked, Asker, Nested, Plan};
use super::step::{Checks, Step};
use crate::asking::{problem, Cells, Shelf};
use crate::files;

/// A row of a table.
pub type Row = Vec<String>;

/// What questions are asked with.
pub struct Asking<'a> {
    pub db: &'a AsyncPgDb,
    pub shelf: &'a Shelf,
    pub stop: &'a Cancel,
}

/// A row on its way through a plan.
struct Going {
    row: Row,
    problems: Vec<String>,
    /// False once a step leaves it out.
    kept: bool,
}

impl Going {
    /// The row, its problem cell last; none when a step left it out.
    fn done(self) -> Option<Row> {
        let mut row = self.row;
        row.push(self.problems.join("; "));
        self.kept.then_some(row)
    }
}

/// The steps left for when every row is answered, which can go to another
/// thread with the rows.
#[derive(Clone)]
pub struct Rest {
    steps: Vec<Step>,
    /// Where they begin among the plan's.
    from: usize,
    today: f64,
}

/// Works `step`, the plan's number `i`, into `row`; false means it leaves
/// the row out.
fn work(
    i: usize,
    step: &Step,
    row: &mut Row,
    env: &Env<'_>,
    checks: &mut Option<&mut Checks>,
) -> bool {
    let w = step.work(row, env);
    let mut empty = true;
    if let Some(cell) = step.at.and_then(|at| row.get_mut(at)) {
        if let Some(new) = &w.cell {
            cell.clone_from(new);
        }
        empty = cell.is_empty();
    }
    if let Some(c) = checks {
        c.worked(i, &w, empty);
    }
    w.keep
}

impl Plan {
    /// Reads the lists its lookups bring columns from by their keys, away
    /// from the core when they are long.
    pub fn prepare(&self) -> Pin<Box<dyn Future<Output = ()> + '_>> {
        Box::pin(async {
            for l in &self.lookups {
                l.prepare().await;
            }
            for q in &self.questions {
                if let Asker::Solution(n) = &q.by {
                    n.plan.prepare().await;
                }
            }
        })
    }

    /// The plan for the per row API, which answers each row an app sends
    /// whatever the steps that pick rows say: no keep step leaves a row
    /// out, and a row a looked-up list doesn't hold gets that list's
    /// columns empty. An app sends a row to get its answers, and keep
    /// steps that compare with the whole list can't judge a row sent
    /// alone. [`Picks::left_out`] says when a whole run would leave the
    /// row out. Go's `forRows`.
    pub fn for_rows(mut self) -> (Plan, Picks) {
        let picks = Picks {
            header: self.header,
            lookups: self.lookups.clone(),
            keeps: self
                .steps
                .iter()
                .filter(|s| s.is_keep() && !s.list_wide())
                .cloned()
                .collect(),
        };
        self.steps.retain(|s| !s.is_keep());
        let split = self.steps.iter().position(Step::list_wide);
        self.split = split.unwrap_or(self.steps.len());
        for l in &mut self.lookups {
            l.drop = false;
        }
        (self, picks)
    }

    /// The steps that need the whole list; none when there are none.
    pub fn rest(&self) -> Option<Rest> {
        let steps = self.steps.get(self.split..).filter(|s| !s.is_empty())?;
        Some(Rest {
            steps: steps.to_vec(),
            from: self.split,
            today: calc::today(),
        })
    }

    /// Answers rows, in their order: each as long as the list's header,
    /// with the columns lookups bring, every answer, every combined answer
    /// and the problem cell after it; none for a row a step leaves out.
    /// Steps that need the whole list are left empty here and worked out
    /// by [`Rest::finish`]. Go's `answer`, for many rows.
    pub fn answer<'a>(
        &'a self,
        by: &'a Asking<'_>,
        rows: Vec<Row>,
        checks: Option<&'a mut Checks>,
    ) -> Pin<Box<dyn Future<Output = Vec<Option<Row>>> + 'a>> {
        Box::pin(async move {
            let mut checks = checks;
            let today = calc::today();
            let mut going: Vec<Going> = rows.into_iter().map(|r| self.begin(r)).collect();
            for (i, q) in self.questions.iter().enumerate() {
                let asked = q.ask(by, &mut going, today).await;
                if let Some(c) = &mut checks {
                    c.asked(i, asked);
                }
            }
            for g in going.iter_mut().filter(|g| g.kept) {
                g.row
                    .resize(self.columns.len().saturating_sub(1), String::new());
                let env = Env {
                    today,
                    row: 0,
                    lists: &[],
                };
                g.kept = self
                    .steps
                    .iter()
                    .take(self.split)
                    .enumerate()
                    .all(|(i, s)| work(i, s, &mut g.row, &env, &mut checks));
            }
            going.into_iter().map(Going::done).collect()
        })
    }

    /// Answers rows and works out the steps that need all of them, which
    /// are these rows.
    pub async fn answer_all(
        &self,
        by: &Asking<'_>,
        rows: Vec<Row>,
        mut checks: Option<Checks>,
    ) -> (Vec<Option<Row>>, Option<Checks>) {
        let rows = self.answer(by, rows, checks.as_mut()).await;
        match self.rest() {
            Some(rest) if !by.stop.is_cancelled() => rest.finish_aside(rows, checks).await,
            _ => (rows, checks),
        }
    }

    /// A row of the list with what the lookups bring.
    fn begin(&self, mut row: Row) -> Going {
        row.resize(self.header, String::new());
        let mut kept = true;
        for l in &self.lookups {
            let (cells, found) = l.cells(&row);
            if !found && l.drop {
                kept = false;
                break;
            }
            row.extend(cells);
        }
        Going {
            row,
            problems: Vec::new(),
            kept,
        }
    }
}

impl Asked {
    /// Asks the question about the rows it is about and puts its answers
    /// after them, empty for the others; how many it asked about.
    async fn ask(&self, by: &Asking<'_>, going: &mut [Going], today: f64) -> usize {
        let env = Env {
            today,
            row: 0,
            lists: &[],
        };
        let mut rows: Vec<&mut Going> = Vec::with_capacity(going.len());
        for g in going.iter_mut().filter(|g| g.kept) {
            if self.only.as_ref().is_none_or(|o| o.holds(&g.row, &env)) {
                rows.push(g);
            } else {
                g.row.extend((0..self.fills).map(|_| String::new()));
            }
        }
        if rows.is_empty() {
            return 0;
        }
        let about: Vec<&[String]> = rows.iter().map(|g| g.row.as_slice()).collect();
        let answers = match &self.by {
            Asker::Model(m) => m.ask(by.shelf.engine(), &about, by.stop).await,
            Asker::Forecast(f) => {
                f.ask(by.shelf.engine(), by.shelf, by.db, &about, by.stop)
                    .await
            }
            Asker::Solution(n) => n.ask(by, &about).await,
        };
        let none = std::iter::repeat_with(|| problem(self.fills + 1, "stopped"));
        let asked = rows.len();
        for (g, a) in rows.into_iter().zip(answers.into_iter().chain(none)) {
            let mut cells = a.cells;
            let why = cells.pop().unwrap_or_default();
            cells.resize(self.fills, String::new());
            g.row.append(&mut cells);
            if a.bad || !why.is_empty() {
                g.problems.push(format!("{}: {why}", self.label));
            }
        }
        asked
    }
}

impl Nested {
    /// The other solution's answers about rows, its main one first; empty
    /// for a row it leaves out.
    async fn ask(&self, by: &Asking<'_>, rows: &[&[String]]) -> Vec<Cells> {
        let rows = rows.iter().map(|r| r.to_vec()).collect();
        let answers = self.plan.answer(by, rows, None).await;
        let cells = |mut row: Row| {
            let why = row.pop().unwrap_or_default();
            let bad = !why.is_empty();
            let mut cells: Vec<String> = self
                .order
                .iter()
                .map(|i| row.get_mut(self.plan.header + i).map(std::mem::take))
                .map(Option::unwrap_or_default)
                .collect();
            cells.push(why);
            Cells { cells, bad }
        };
        answers
            .into_iter()
            .map(|a| {
                a.map_or_else(
                    || Cells {
                        cells: vec![String::new(); self.order.len() + 1],
                        bad: false,
                    },
                    cells,
                )
            })
            .collect()
    }
}

impl Rest {
    /// Works out the steps that need the whole list over rows, in order,
    /// as [`Plan::answer`] left them; a row such a step leaves out becomes
    /// none. Go's `finish`.
    pub fn finish(&self, rows: &mut [Option<Row>], mut checks: Option<&mut Checks>) {
        for (k, step) in self.steps.iter().enumerate() {
            let live: Vec<&Row> = rows.iter().flatten().collect();
            let lists: Vec<Vec<f64>> = step
                .lists
                .iter()
                .map(|l| l.work(&live, self.today))
                .collect();
            let mut at = 0;
            for slot in rows.iter_mut() {
                let Some(row) = slot else {
                    continue;
                };
                let env = Env {
                    today: self.today,
                    row: at,
                    lists: &lists,
                };
                at += 1;
                if !work(self.from + k, step, row, &env, &mut checks) {
                    *slot = None;
                }
            }
        }
    }

    /// [`Rest::finish`], away from the core when there are many rows.
    pub async fn finish_aside(
        self,
        mut rows: Vec<Option<Row>>,
        mut checks: Option<Checks>,
    ) -> (Vec<Option<Row>>, Option<Checks>) {
        // About as much work as reading this many bytes.
        let size = rows.len().saturating_mul(100 * self.steps.len());
        files::work(size, move || {
            self.finish(&mut rows, checks.as_mut());
            (rows, checks)
        })
        .await
    }
}

/// What picks a solution's rows, for saying when a run would leave out a
/// row that an app sent.
pub struct Picks {
    header: usize,
    lookups: Vec<Lookup>,
    keeps: Vec<Step>,
}

impl Picks {
    /// Why a run over the whole list would leave out `row`, as the plan
    /// for rows answered it, or "" when it wouldn't. Steps that compare
    /// with the whole list aren't judged. Go's `leftOut`.
    pub fn left_out(&self, row: &[String]) -> String {
        let mut own: Row = row.iter().take(self.header).cloned().collect();
        for l in &self.lookups {
            let (cells, found) = l.cells(&own);
            if !found && l.drop {
                return format!(
                    "A run over the whole list would leave this row out: {} has no row for it.",
                    l.name
                );
            }
            own.extend(cells);
        }
        let env = Env {
            today: calc::today(),
            row: 0,
            lists: &[],
        };
        if self.keeps.iter().all(|s| s.work(row, &env).keep) {
            return String::new();
        }
        "A run over the whole list would leave this row out: a step keeps only some rows, and this one isn't among them.".to_owned()
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::solutions::plan::{Source, Steps};
    use serde_json::json;

    fn plan(header: &[&str], steps: serde_json::Value) -> Plan {
        let header: Vec<String> = header.iter().map(|h| (*h).to_owned()).collect();
        let source = Source::default();
        let plan = source.plan(&header, &Steps::of(&steps), 1, &[]);
        assert!(plan.is_ok(), "{:?}", plan.err());
        plan.ok().unwrap()
    }

    fn row(cells: &[&str]) -> Row {
        cells.iter().map(|c| (*c).to_owned()).collect()
    }

    #[test]
    fn an_app_gets_answers_for_rows_a_run_would_leave_out() {
        let full = plan(
            &["customer_id", "chance"],
            json!({"combines": [
                {"kind": "keep", "when": [{"column": "chance", "op": "over", "value": "0.5"}]},
                {"name": "twice", "math": "chance * 2"},
                {"kind": "keep", "when": [{"column": "chance", "op": "top", "value": "20"}]},
            ]}),
        );
        assert!(full.list_wide());
        let (p, picks) = full.for_rows();
        assert_eq!((p.steps.len(), p.split), (1, 1));
        assert!(!p.list_wide());
        assert!(!picks.left_out(&row(&["A", "0.2", "0.4", ""])).is_empty());
        assert_eq!(picks.left_out(&row(&["B", "0.9", "1.8", ""])), "");
    }
}
