// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Plan ahead: which action leads to the most in total from a situation, now
//! and in the steps after it.
//!
//! It learns from a log of journeys, such as each customer's offers and
//! calls in turn and what each brought. The answer column is the action
//! taken; a column names whose journey each row is part of, another may
//! say their order, and a number column says what each step brought.

mod estimate;
mod offline;
mod varying;

use std::collections::HashMap;
use std::sync::Arc;

use mimir_data::dates::parse_date;
use mimir_data::schema::{go_lower, parse_number, Column};
use mimir_data::text::go_quote;
use serde_json::{Map, Value};

use self::estimate::{estimate, Estimate};
use self::offline::{Journey, Log, Plan};
use super::cells::{dates, distinct, index, numbers, table_error, yes_no};
use super::recommend::{cell, no_column, places};
use crate::error::Result;
use crate::learner::{go_on, ByCells, Cells, How, Keeps, Learned, Learner, Makes, Watch};
use crate::module::Module;
use crate::sheet::Row;
use crate::tensors::Tensors;

/// The most actions a plan compares.
pub const MOST_ACTIONS: usize = 20;
/// The most decisions it reads.
pub const MOST_DECISIONS: usize = 200_000;
/// The fewest journeys and decisions it learns from.
const FEWEST_JOURNEYS: usize = 20;
const FEWEST_DECISIONS: usize = 100;
/// The share of the journeys kept aside to score it, and what they are
/// drawn by.
const ASIDE: f64 = 0.2;
const SEED: u64 = 17;

/// Words that name a reward surely, so they win over a column such as
/// spend_last_month that the next ones also match.
const SURE_REWARD_WORDS: &[&str] = &[
    "reward", "revenue", "profit", "outcome", "result", "return", "gain", "earned", "income",
    "margin",
];
const REWARD_WORDS: &[&str] = &[
    "reward",
    "revenue",
    "profit",
    "return",
    "gain",
    "converted",
    "conversion",
    "bought",
    "purchased",
    "clicked",
    "click",
    "accepted",
    "success",
    "outcome",
    "result",
    "won",
    "sales",
    "spend",
    "value",
    "score",
];
/// Words in the name of a column that says whose journey a row is part of.
const JOURNEY_WORDS: &[&str] = &[
    "user",
    "customer",
    "client",
    "member",
    "account",
    "buyer",
    "shopper",
    "visitor",
    "person",
    "patient",
    "student",
    "guest",
    "player",
    "machine",
    "device",
    "vehicle",
    "truck",
    "asset",
    "equipment",
    "sensor",
    "store",
    "shop",
    "branch",
    "site",
    "farm",
    "field",
    "household",
    "company",
    "lead",
    "case",
    "ticket",
    "episode",
    "journey",
    "session",
];
/// In that of a date that orders a journey's rows.
const WHEN_WORDS: &[&str] = &[
    "date", "time", "day", "week", "month", "quarter", "year", "step", "turn", "visit", "seq",
    "period", "round", "stage", "when",
];
/// What a column that numbers a journey's rows is called, but for an s and
/// a word such as number after it.
const STEP_NAMES: &[&str] = &[
    "step", "turn", "visit", "seq", "sequence", "period", "round", "stage", "week", "month", "day",
    "quarter", "year",
];
const NUMBER_NAMES: &[&str] = &["no", "nr", "number", "num", "index", "idx"];
/// In that of a yes or no column that says a journey ended for good.
const END_WORDS: &[&str] = &[
    "ended", "left", "leave", "churn", "lost", "cancel", "closed", "finished", "gone", "quit",
    "stopped", "dropped", "failed", "broke", "dead", "died",
];

fn holds(name: &str, words: &[&str]) -> bool {
    words.iter().any(|w| name.contains(w))
}

/// Whether a column's name says whose journey a row is part of: by a word,
/// or as an id.
fn names_journey(name: &str) -> bool {
    let parted = |c: char| c == '_' || c == ' ';
    let id = name.strip_suffix("id");
    let last = id.is_some_and(|r| r.is_empty() || r.ends_with(parted));
    let first = name
        .strip_prefix("id")
        .is_some_and(|r| r.starts_with(parted));
    holds(name, JOURNEY_WORDS) || last || first
}

/// Whether a column's name is that of a step number, as week or visit_no
/// are, so that a number such as days_since_signup stays part of the
/// situation.
fn names_step(name: &str) -> bool {
    let numbered = |rest: &str| {
        let rest = rest.strip_prefix(['_', ' ']).unwrap_or(rest);
        NUMBER_NAMES.contains(&rest)
    };
    let whole = |rest: &str| rest.is_empty() || numbered(rest);
    let after = STEP_NAMES
        .iter()
        .filter_map(|w| name.trim().strip_prefix(w));
    let mut after = after;
    after.any(|rest| whole(rest) || rest.strip_prefix('s').is_some_and(whole))
}

fn names_end(name: &str) -> bool {
    name == "end" || holds(name, END_WORDS)
}

/// Where a log of journeys says what.
struct Columns {
    action: usize,
    reward: usize,
    who: usize,
    /// What orders a journey's rows, and whether by date.
    when: Option<(usize, bool)>,
    ended: Option<usize>,
    /// The others.
    situation: Vec<usize>,
}

impl Columns {
    fn of(c: &Cells) -> Result<Columns> {
        let Some(action) = c.find(&c.target) else {
            return no_column(&c.target);
        };
        let mut left: Vec<usize> = (0..c.header.len()).filter(|&j| j != action).collect();
        // The first of those left whose name and cells fit, taken from
        // them.
        let mut take = |name: &dyn Fn(&str) -> bool, cells: &dyn Fn(&[&str]) -> bool| {
            let fits = |j: &usize| {
                let own = go_lower(c.header.get(*j).map_or("", String::as_str));
                name(&own) && cells(&c.column(*j))
            };
            let at = left.iter().position(fits)?;
            Some(left.remove(at))
        };
        // The reward first, so a "visit" or "result" column isn't taken
        // for something else.
        let scored = |cells: &[&str]| numbers(cells) || yes_no(cells);
        let reward = take(&|n| holds(n, SURE_REWARD_WORDS), &scored)
            .or_else(|| take(&|n| holds(n, REWARD_WORDS), &scored));
        let Some(reward) = reward else {
            return table_error("no column says what each step brought; name one reward, revenue, profit or outcome, holding numbers or yes and no");
        };
        // Whose journey: by name, or the first other column of repeated
        // names that aren't numbers or dates.
        let named = |cells: &[&str]| !dates(cells) && !numbers(cells);
        let who = take(&names_journey, &named).or_else(|| {
            let repeat =
                |cells: &[&str]| named(cells) && !yes_no(cells) && distinct(cells) < cells.len();
            take(&|_| true, &repeat)
        });
        let Some(who) = who else {
            return table_error("no column says whose journey each row is part of; name one customer, account or machine, the same on each of its rows");
        };
        let when = take(&|n| holds(n, WHEN_WORDS), &|cells| dates(cells))
            .map(|j| (j, true))
            .or_else(|| Some((take(&names_step, &|cells| numbers(cells))?, false)));
        let ended = take(&names_end, &|cells| yes_no(cells));
        Ok(Columns {
            action,
            reward,
            who,
            when,
            ended,
            situation: left,
        })
    }

    /// What a row says of a step, the i-th of the table; none when it lacks
    /// an action, a reward, whose it is or its order.
    fn step<'a>(&self, i: usize, r: Row<'a>) -> Option<(&'a str, Step)> {
        let who = cell(r, self.who);
        if cell(r, self.action).is_empty() || who.is_empty() {
            return None;
        }
        let at = match self.when {
            None => i as f64,
            Some((j, true)) => parse_date(cell(r, j))?.unix() as f64,
            Some((j, false)) => parse_number(cell(r, j))?,
        };
        let ended = self.ended.and_then(|j| yes_no_number(cell(r, j)));
        Some((
            who,
            Step {
                row: i,
                reward: yes_no_number(cell(r, self.reward))?,
                at,
                ended: ended.is_some_and(|e| e > 0.0),
            },
        ))
    }
}

/// Reads a number, or yes as 1 and no as 0.
fn yes_no_number(v: &str) -> Option<f64> {
    if let Some(v) = parse_number(v) {
        return Some(v).filter(|v| v.is_finite());
    }
    match go_lower(v).as_str() {
        "yes" | "y" | "true" | "t" => Some(1.0),
        "no" | "n" | "false" | "f" => Some(0.0),
        _ => None,
    }
}

/// One row of a journey: its place in the table, what it brought, its
/// order, and whether the journey ended for good there.
#[derive(Clone, Copy)]
struct Step {
    row: usize,
    reward: f64,
    at: f64,
    ended: bool,
}

/// Every journey's steps in order, up to the first that ended it, the
/// journeys as the table first names them.
fn journeys(c: &Cells, at: &Columns) -> Vec<Vec<Step>> {
    let mut place: HashMap<&str, usize> = HashMap::new();
    let mut out: Vec<Vec<Step>> = Vec::new();
    for (i, r) in c.rows.iter().enumerate() {
        let Some((who, step)) = at.step(i, r) else {
            continue;
        };
        let k = *place.entry(who).or_insert_with(|| {
            out.push(Vec::new());
            out.len() - 1
        });
        if let Some(j) = out.get_mut(k) {
            j.push(step);
        }
    }
    for j in &mut out {
        j.sort_by(|a, b| a.at.total_cmp(&b.at));
        if let Some(last) = j.iter().position(|s| s.ended) {
            j.truncate(last + 1);
        }
    }
    out
}

/// Refuses journeys too few, too many or too short to learn from.
fn check(c: &Cells, at: &Columns, all: &[Vec<Step>]) -> Result<()> {
    let decisions: usize = all.iter().map(Vec::len).sum();
    let long = all.iter().filter(|j| j.len() > 1).count();
    if decisions < FEWEST_DECISIONS {
        return table_error(format!("only {decisions} rows have an action, what it brought and whose journey it is; at least {FEWEST_DECISIONS} are needed"));
    }
    if decisions > MOST_DECISIONS {
        return table_error(format!("the table has {decisions} decisions; at most {MOST_DECISIONS} can be learned from at once, so keep the most recent"));
    }
    if all.len() < FEWEST_JOURNEYS {
        let who = go_quote(c.header.get(at.who).map_or("", String::as_str));
        return table_error(format!("the {who} column names only {} journeys; at least {FEWEST_JOURNEYS} are needed to learn what tends to follow what", all.len()));
    }
    if long * 5 < all.len() {
        return table_error("few journeys have more than one step, so there is nothing to plan ahead; use Pick the best action to learn from one decision each");
    }
    Ok(())
}

/// The table with only the rows that are steps, journey after journey.
fn in_order(c: &Cells, journeys: &[Vec<Step>]) -> Cells {
    let rows: Vec<usize> = journeys.iter().flatten().map(|s| s.row).collect();
    Cells {
        header: c.header.clone(),
        rows: c.rows.only(&rows),
        kinds: c.kinds.clone(),
        ..Cells::default()
    }
}

/// What [`plan`] makes of a table: each decision's situation and what was
/// done, beside what every action would have been worth there.
fn makes(c: &Cells) -> Makes {
    let Ok(at) = Columns::of(c) else {
        return Makes::default();
    };
    let all = journeys(c, &at);
    let ordered = in_order(c, &all);
    let actions = distinct(&ordered.column(at.action));
    if check(c, &at, &all).is_err() || actions > MOST_ACTIONS {
        return Makes::default();
    }
    Makes {
        rows: ordered.rows.len(),
        width: ordered.read(&at.situation).width() + actions,
        beside: ordered.rows.len() * actions,
        ..Makes::default()
    }
}

/// Whole journeys, those that went on latest; any when their steps are only
/// numbered, as nothing says then which are the latest.
fn keeps(c: &Cells) -> Keeps {
    let Ok(at) = Columns::of(c) else {
        return Keeps::Any;
    };
    if matches!(at.when, Some((_, false))) {
        return Keeps::Whole(at.who);
    }
    let mut all = journeys(c, &at);
    all.sort_by(|a, b| {
        let last = |j: &[Step]| j.last().map_or(f64::NEG_INFINITY, |s| s.at);
        last(a).total_cmp(&last(b))
    });
    let mut place = vec![i64::MIN; c.rows.len()];
    for (k, journey) in (0..).zip(&all) {
        for step in journey {
            if let Some(p) = place.get_mut(step.row) {
                *p = k;
            }
        }
    }
    Keeps::Latest(place)
}

/// The journeys as numbers, with the columns of their situations and the
/// names of the actions.
fn read(c: &Cells, at: &Columns) -> Result<(Log, Vec<Column>, Vec<String>)> {
    let all = journeys(c, at);
    check(c, at, &all)?;
    let steps = || all.iter().flatten();
    let ordered = in_order(c, &all);
    let actions = index(&ordered.column(at.action));
    let target = go_quote(&c.target);
    if actions.len() < 2 {
        return table_error(format!(
            "the {target} column names only one action, so there is nothing to choose between"
        ));
    }
    if actions.len() > MOST_ACTIONS {
        return table_error(format!(
            "the {target} column names {} actions; at most {MOST_ACTIONS} can be planned with",
            actions.len()
        ));
    }
    let (columns, situations) = if at.situation.is_empty() {
        (Vec::new(), Vec::new())
    } else {
        ordered.encode(&at.situation)
    };
    let place = places(&actions);
    let taken = ordered.rows.iter();
    let taken = taken.map(|r| place.get(cell(r, at.action)).copied().unwrap_or(0));
    let mut from = 0;
    let journeys = all.iter().map(|j| {
        let steps = from..from + j.len();
        from = steps.end;
        Journey {
            steps,
            ended: j.last().is_some_and(|s| s.ended),
        }
    });
    let log = Log {
        features: columns.iter().map(Column::width).sum(),
        actions: actions.len(),
        situations,
        journeys: journeys.collect(),
        taken: taken.collect(),
        reward: steps().map(|s| s.reward).collect(),
    };
    Ok((log, columns, actions))
}

/// How the plan did, as a run's report keeps it: steps is how many
/// decisions a journey has on average, in the whole log.
fn report(e: &Estimate, steps: f64) -> Map<String, Value> {
    let mut out = Map::new();
    out.insert("kind".into(), "plan".into());
    out.insert("examples".into(), e.journeys.into());
    let figures = [
        ("plan_logged", e.logged),
        ("plan_value", e.plan),
        ("plan_low", e.low),
        ("plan_high", e.high),
        ("plan_effective", e.effective),
        ("plan_agrees", e.agrees),
        ("plan_steps", steps),
    ];
    for (name, v) in figures.into_iter().filter(|(_, v)| *v != 0.0) {
        out.insert(name.into(), v.into());
    }
    out
}

/// Learns what to do next from a log of journeys.
fn plan(c: &Cells, w: &dyn Watch) -> Result<Learned> {
    let at = Columns::of(c)?;
    let (log, columns, actions) = read(c, &at)?;
    go_on(w)?;
    let steps = log.taken.len() as f64 / log.journeys.len() as f64;
    let (train, held) = log.split(ASIDE, SEED);
    drop(log);
    let model = Plan::learn(&train, w)?;
    let plan = Plan::open(model.shape().unwrap_or_default(), &model)?;
    let e = estimate(&plan, &train, &held, SEED, w)?;
    Ok(Learned {
        model,
        columns,
        labels: actions,
        report: report(&e, steps),
        ..Learned::default()
    })
}

fn open(shape: &str, t: &Tensors) -> Result<Arc<dyn Module>> {
    Ok(Arc::new(Plan::open(shape, t)?))
}

pub static PLANNER: Learner = Learner {
    how: How::Cells(ByCells {
        learn: plan,
        makes,
        keeps,
    }),
    build: open,
    merge: None,
    holds_back: false,
};

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn knows_columns_by_their_names() {
        for name in ["customer", "id", "case_id", "id_no", "the id", "machine 2"] {
            assert!(names_journey(name), "{name}");
        }
        for name in ["paid", "idea", "plan"] {
            assert!(!names_journey(name), "{name}");
        }
        for name in ["step", "steps", "visit_no", "week number", "days", "seqidx"] {
            assert!(names_step(name), "{name}");
        }
        for name in ["days_since_signup", "stepped", "a week", "weekno1"] {
            assert!(!names_step(name), "{name}");
        }
        assert!(names_end("end") && names_end("has_left") && !names_end("weekend"));
    }

    #[test]
    fn journeys_run_by_date_until_they_end() {
        let rows = [
            ["2026-02-01", "ann", "call", "2", "yes"],
            ["2026-01-01", "ann", "mail", "1", "no"],
            ["2026-03-01", "ann", "call", "9", "no"],
            ["2026-01-05", "bob", "mail", "", "no"],
            ["2026-01-06", "bob", "mail", "4", "no"],
        ];
        let c = Cells {
            header: ["date", "customer", "action", "revenue", "churned"]
                .map(String::from)
                .to_vec(),
            rows: rows.into_iter().collect(),
            target: "action".into(),
            ..Cells::default()
        };
        let at = Columns::of(&c).unwrap();
        assert_eq!((at.reward, at.who, at.when), (3, 1, Some((0, true))));
        assert_eq!((at.ended, at.situation.len()), (Some(4), 0));
        let all = journeys(&c, &at);
        let brought: Vec<Vec<f64>> = all
            .iter()
            .map(|j| j.iter().map(|s| s.reward).collect())
            .collect();
        assert_eq!(brought, [vec![1.0, 2.0], vec![4.0]]);
        let e = read(&c, &at).unwrap_err().to_string();
        assert!(e.contains("only 3 rows have an action"), "{e}");
    }
}
