// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Steps as people send them, checked and made ready to be kept.

use std::collections::HashSet;
use std::sync::Arc;

use kakarot::{Code, Result};
use mimir_api::mimir::v1 as pb;
use serde_json::Value;
use stormbreaker::driver::postgres::AsyncPgDb;

use super::cond::go_lower;
use super::input::{self, Object};
use super::lists::union_rows;
use super::plan::{list_key, Plan, Source, Steps};
use super::schedule::{minute_of, months_in};
use super::service::Solutions;
use super::shape::Shape;
use super::sources::AllSent;
use super::steps;
use crate::auth::{internal, Principal};
use crate::datasets::store as datasets;
use crate::files;
use crate::rows::Held;
use crate::scorings::models::{self, invalid};
use crate::text::go_quote;
use crate::visits::zone::{self, Found};

/// The longest name of a step, in letters.
const LONGEST_NAME: usize = 80;
/// The longest kind of row.
const LONGEST_KIND: usize = 60;
/// The most steps of one kind. Planning takes time by the square of them, and
/// a table has room for few more columns than this.
const MOST_STEPS: usize = 500;

/// Steps checked, with the files sent for their lists.
pub struct Made {
    /// As they are kept.
    pub steps: Value,
    pub sent: AllSent,
}

/// A list and what a solution's steps do with it, ready to answer.
pub struct Checked {
    pub rows: Held,
    pub plan: Plan,
    pub shape: Shape,
}

/// Whether steps ask nothing and work nothing out.
pub fn empty(st: &Value) -> bool {
    let result = &st["result"];
    // One that recommends from what similar ids have only counts.
    let counts = result["shape"].as_str() == Some("recommend")
        && !steps::s(result, "from_list").trim().is_empty();
    steps::arr(st, "questions").is_empty() && steps::arr(st, "combines").is_empty() && !counts
}

/// The names of a request's steps, no two alike.
#[derive(Default)]
struct Names(HashSet<String>);

impl Names {
    fn check(&mut self, name: &str, what: &str) -> Result<()> {
        let name = name.trim();
        if name.is_empty() {
            return Err(invalid(format!("Give each {what} a name.")));
        }
        short(name)?;
        if self.0.insert(go_lower(name)) {
            return Ok(());
        }
        Err(invalid(format!(
            "Two steps are called {}; give each its own name.",
            go_quote(name)
        )))
    }
}

fn short(name: &str) -> Result<()> {
    if name.chars().count() <= LONGEST_NAME {
        return Ok(());
    }
    Err(invalid(format!(
        "{} is too long; keep names under {LONGEST_NAME} letters.",
        go_quote(name)
    )))
}

fn not_too_many(given: &pb::SolutionSteps) -> Result<()> {
    let kinds = [
        (given.questions.len(), "questions"),
        (given.combines.len(), "combined answers"),
        (given.joins.len(), "lookups in other lists"),
        (given.adds.len(), "lists whose rows are added"),
    ];
    match kinds.iter().find(|(n, _)| *n > MOST_STEPS) {
        Some((_, what)) => Err(invalid(format!(
            "A solution can have up to {MOST_STEPS} {what}."
        ))),
        None => Ok(()),
    }
}

/// The rows of other lists put under a list's own.
fn adds(
    given: &[pb::SolutionAdd],
    main_kind: &str,
    lists: &[pb::SolutionList],
) -> Result<Vec<Value>> {
    let mut out = Vec::with_capacity(given.len());
    for a in given {
        let name = a.list.trim();
        if !lists.iter().any(|l| list_key(&l.name) == list_key(name)) {
            return Err(invalid(format!(
                "Add the list {} before adding its rows.",
                go_quote(name)
            )));
        }
        let long = |kind: &str| kind.chars().count() > LONGEST_KIND;
        if long(&a.kind) || long(main_kind) {
            return Err(invalid(format!(
                "Keep each kind under {LONGEST_KIND} letters, such as Customer or Lead."
            )));
        }
        let add = Object::default().always("list", name).text("kind", &a.kind);
        out.push(add.done());
    }
    Ok(out)
}

impl Solutions {
    /// A request's steps, checked but for their columns, which
    /// [`Solutions::check_plan`] checks against the rows. `me` is the solution
    /// being changed, "" for a new one.
    pub(super) async fn steps_of(
        &self,
        p: &Principal,
        given: Option<pb::SolutionSteps>,
        me: &str,
    ) -> Result<Made> {
        let mut given = given.unwrap_or_default();
        not_too_many(&given)?;
        let named: Vec<pb::SolutionList> = given
            .lists
            .iter()
            .map(|l| pb::SolutionList {
                name: l.name.clone(),
                ..pb::SolutionList::default()
            })
            .collect();
        let lists = std::mem::take(&mut given.lists);
        let (lists, sent) = self.lists_of(p, lists, me).await?;
        let schedule = self.schedule_of(p, given.schedule.as_ref(), me).await?;
        let main_kind = given.main_kind.trim();
        let adds = adds(&given.adds, main_kind, &named)?;
        let mut names = Names::default();
        let mut questions = Vec::with_capacity(given.questions.len());
        let db = self.db().await?;
        let mut src = Source::new(p.team());
        for q in &given.questions {
            names.check(&q.label, "question")?;
            self.check_question(&db, &mut src, p, q, me).await?;
            questions.push(input::question(q));
        }
        drop(db);
        for c in &given.combines {
            match c.kind.trim() {
                // Keeping rows adds no column, so its name is only a label.
                "keep" => short(c.name.trim())?,
                // It changes an earlier column, so it takes that one's name.
                _ if c.replace && c.name.trim().is_empty() => {
                    return Err(invalid("Say which column a step changes."));
                }
                _ if c.replace => {}
                _ => names.check(&c.name, "combined answer")?,
            }
        }
        if given.joins.iter().any(|j| j.list.trim().is_empty()) {
            return Err(invalid("Pick the list to add columns from."));
        }
        let result = given.result.as_ref().map(input::result);
        let kept = Object::default()
            .list("lists", lists)
            .list("joins", given.joins.iter().map(input::join).collect())
            .list("questions", questions)
            .list(
                "combines",
                given.combines.iter().map(input::combine).collect(),
            )
            .always("result", result.unwrap_or_else(|| serde_json::json!({})))
            .list("adds", adds)
            .text("main_kind", main_kind);
        let kept = match schedule {
            Some(schedule) => kept.always("schedule", schedule),
            None => kept,
        };
        Ok(Made {
            steps: kept.done(),
            sent,
        })
    }

    /// Whether what answers a question is there, the team's, and able to.
    async fn check_question(
        &self,
        db: &AsyncPgDb,
        src: &mut Source,
        p: &Principal,
        q: &pb::SolutionQuestion,
        me: &str,
    ) -> Result<()> {
        let label = go_quote(q.label.trim());
        let by = [&q.model_id, &q.solution_id, &q.forecast_id];
        if by.iter().filter(|id| !id.is_empty()).count() != 1 {
            return Err(invalid(format!(
                "{label} needs one model, solution or order forecast to answer it."
            )));
        }
        let gone = |what: &str| {
            invalid(format!(
                "The {what} for {label} isn't there. Pick another one."
            ))
        };
        if !q.solution_id.is_empty() {
            let sub = self.sub(db, src, &q.solution_id).await?;
            let sub = sub.ok_or_else(|| gone("solution"))?;
            if !me.is_empty() && (sub.id == me || self.asks(db, src, &sub.steps, me).await?) {
                return Err(invalid(format!(
                    "{label} asks {}, which is this solution or asks it. A solution can't ask itself.",
                    sub.name
                )));
            }
        } else if !q.forecast_id.is_empty() {
            let fc = crate::visits::store::forecast(db, &q.forecast_id).await?;
            let theirs = |f: &mimir_store::VisitForecast| f.team_id.as_deref() == Some(p.team());
            fc.filter(theirs).ok_or_else(|| gone("order forecast"))?;
        } else {
            let m = models::owned(db, p, &q.model_id).await;
            let m = m.map_err(|e| match e.is(Code::NOT_FOUND) {
                true => gone("model"),
                false => e,
            })?;
            let customs = datasets::customs(db)
                .await
                .map_err(|e| internal("architectures", e))?;
            models::scorable(models::lookup(&m.architecture, &customs))
                .map_err(|why| invalid(format!("{} can't answer {label}: {why}.", m.name)))?;
        }
        Ok(())
    }

    /// When a solution runs again on its own, checked.
    async fn schedule_of(
        &self,
        p: &Principal,
        given: Option<&pb::SolutionSchedule>,
        me: &str,
    ) -> Result<Option<Value>> {
        let Some(s) = given.filter(|s| !s.every.is_empty() || !s.after.is_empty()) else {
            return Ok(None);
        };
        let months = months_in(&s.every);
        if months.is_none() && !matches!(s.every.as_str(), "" | "hour" | "day" | "week") {
            return Err(invalid(
                "Run it every hour, day, week, month, quarter, half year or year.",
            ));
        }
        // Only monthly to yearly runs have a day and a month.
        let (day, month) = months.map_or((0, 0), |_| (s.day, s.month));
        if !(0..=31).contains(&day) {
            return Err(invalid(
                "Pick a day of the month from 1 to 31, or the last day.",
            ));
        }
        if u32::try_from(month).map_or(true, |m| m > months.unwrap_or(0)) {
            return Err(invalid("Pick a month of the period, or the last one."));
        }
        let (at, zone) = (s.at.trim(), s.time_zone.trim());
        if !at.is_empty() && minute_of(at).is_none() {
            return Err(invalid("Give the time as HH:MM, such as 06:00."));
        }
        if !(0..=6).contains(&s.weekday) {
            return Err(invalid("Pick a day of the week."));
        }
        if !zone.is_empty() && !matches!(zone::find(zone), Found::Zone(_)) {
            return Err(invalid(format!("{} isn't a time zone.", go_quote(zone))));
        }
        self.check_after(p.team(), &s.after, me).await?;
        let kept = Object::default()
            .text("every", &s.every)
            .text("at", at)
            .int("weekday", s.weekday)
            .text("time_zone", zone)
            .text("after", &s.after)
            .int("day", day)
            .int("month", month);
        Ok(Some(kept.done()))
    }

    /// Whether solution `me` may run after `after`: following the solutions
    /// each runs after must not come back to one of them, or they would
    /// run each other forever.
    async fn check_after(&self, team: &str, after: &str, me: &str) -> Result<()> {
        if !after.is_empty() && after == me {
            return Err(invalid("A solution can't run after itself."));
        }
        let mut seen = HashSet::from([me.to_owned()]);
        let mut next = after.to_owned();
        while !next.is_empty() {
            if !seen.insert(next.clone()) {
                return Err(invalid("That would run these solutions after each other forever. Pick another one to run after."));
            }
            let Some(other) = self.other(team, &next).await? else {
                return Err(invalid(
                    "The solution to run after isn't there. Pick another one.",
                ));
            };
            next = steps::s(&other.steps()["schedule"], "after");
        }
        Ok(())
    }

    /// Checks steps against rows, as a run would, with the result they make.
    /// `me` is the solution they are for, "" for a new one.
    pub(super) async fn check_plan(
        &self,
        p: &Principal,
        rows: Vec<u8>,
        steps: &Value,
        sent: &AllSent,
        me: &str,
    ) -> Result<Checked> {
        self.ready(rows, steps, sent, me, p.team(), false)
            .await
            .map_err(invalid)
    }

    /// Rows and what steps do with them, ready to answer, or why they
    /// can't, for people. `look_up` picks the column every question asks
    /// about by as the id results are looked up by when none is picked.
    pub(super) async fn ready(
        &self,
        rows: Vec<u8>,
        kept: &Value,
        sent: &AllSent,
        me: &str,
        team: &str,
        look_up: bool,
    ) -> std::result::Result<Checked, String> {
        let steps = Steps::of(kept);
        let mut lists = self.load_lists(&steps.lists, sent, me, team).await?;
        self.add_company_days_off(&kept["result"], &mut lists).await;
        let lists = Arc::new(lists);
        let (given, all) = (kept.clone(), lists.clone());
        let rows = files::work(rows.len(), move || union_rows(rows, &given, &all)).await;
        let (header, rows) =
            Held::open(rows.map_err(|why| why + ".")?).ok_or(super::check::NO_HEADER)?;
        let mut src = Source::new(team);
        src.lists.insert(me.to_owned(), Ok(lists.clone()));
        let db = self.db().await.map_err(|e| e.message)?;
        let plan = self.planned(&db, &mut src, &header, &steps, me).await?;
        drop(db);
        let mut result = kept["result"].clone();
        let id = plan.asked_ids().first().and_then(|i| header.get(*i));
        if let Some(id) = id.filter(|_| look_up && steps::s(&result, "key").trim().is_empty()) {
            // With no id column picked, the one every question asks about by
            // is the id, so an app can still look rows up by it; of several
            // together, the first, such as the customer of each product.
            result["key"] = id.as_str().into();
        }
        let shape = Shape::new(&result, &plan.columns, plan.header, &plan.main, lists)
            .map_err(|why| why + ".")?;
        plan.prepare().await;
        Ok(Checked { rows, plan, shape })
    }
}
