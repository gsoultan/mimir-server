// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! A solution's steps made ready for a list: Go's `planSolution`
//! (solutionrun.go, solutionlookup.go, solutioncond.go, solutionmath.go)
//! as far as a plan goes, which is what `CheckSolution` needs: the
//! columns each step adds, which is the answer, and why the steps can't
//! be planned, worded as Go words it. Nothing here asks a model.
//!
//! Planning reads solutions, models, forecasts and lists. They are read
//! beforehand where they can be (`Source`); one that wasn't stops the
//! plan with `Stop::Need`, and the caller reads it and plans again, which
//! gives the same answer since planning is the same each time. A step
//! only the Go server can plan (an order forecast's history, a details
//! model's extractor in its weights) stops it with `Stop::Pass`.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use mimir_api::mimir::v1 as pb;
use mimir_store as tables;
use serde_json::Value;

use super::cond::{check_group, eq_fold, go_lower, has_column, is_digit, is_letter, Condition};
use super::math::{self, Bad};
use super::steps::{arr, s};
use crate::datasets::archs::Trait;
use crate::scorings::models::{self as models, CLASS, DETAILS, RANKED, SEVERAL};
use crate::text::go_quote;

/// Go's `maxSolutionDepth`.
pub const MAX_DEPTH: usize = 3;
/// Go's `maxNestedAsks`.
pub const MAX_NESTED_ASKS: usize = 10_000;
/// Go's `maxLookupRows`.
const MAX_LOOKUP_ROWS: usize = 1_000_000;
/// Go's `colProblem`, `colAnswer`, `colConfidence` and `colSuggestions`.
pub const COL_PROBLEM: &str = "problem";
const COL_ANSWER: &str = "predicted";
const COL_CONFIDENCE: &str = "confidence";
const COL_SUGGESTIONS: &str = "suggestions";
/// forecast's `ColCustomer`.
pub const COL_CUSTOMER: &str = "customer_id";

fn b(v: &Value, k: &str) -> bool {
    v[k].as_bool().unwrap_or(false)
}

fn strs(v: &Value, k: &str) -> Vec<String> {
    arr(v, k)
        .iter()
        .map(|x| x.as_str().unwrap_or("").to_owned())
        .collect()
}

fn conds(v: &Value, k: &str) -> Vec<Condition> {
    arr(v, k)
        .iter()
        .map(|c| Condition {
            column: s(c, "column"),
            op: s(c, "op"),
            value: s(c, "value"),
            value2: s(c, "value2"),
            value_column: s(c, "value_column"),
        })
        .collect()
}

/// Go's `store.SolutionQuestion`.
#[derive(Clone, Debug, Default)]
pub struct Question {
    pub model_id: String,
    pub solution_id: String,
    pub forecast_id: String,
    pub label: String,
    /// Go's map, by key; a value that isn't a string reads as "".
    pub matches: Vec<(String, String)>,
    pub only_when: Vec<Condition>,
    pub r#match: String,
}

impl Question {
    /// `q.Matches[c]`.
    fn matched(&self, c: &str) -> Option<&str> {
        self.matches
            .iter()
            .find(|(k, _)| k == c)
            .map(|(_, v)| v.as_str())
    }

    /// Go's `cmpOr(q.Matches[c], c)`.
    fn or_match<'a>(&'a self, c: &'a str) -> &'a str {
        match self.matched(c) {
            Some(v) if !v.is_empty() => v,
            _ => c,
        }
    }
}

/// Go's `store.SolutionJoin`.
#[derive(Clone, Debug, Default)]
pub struct Join {
    pub list: String,
    pub column: String,
    pub list_column: String,
    pub bring: Vec<String>,
    pub several: String,
    pub none: String,
}

/// Go's `store.SolutionRule`.
#[derive(Clone, Debug, Default)]
pub struct Rule {
    pub label: String,
    pub column: String,
    pub op: String,
    pub value: String,
    pub math: String,
    pub when: Vec<Condition>,
    pub r#match: String,
}

impl Rule {
    /// Go's `Conditions`: the rule's conditions, its old single one too.
    fn conditions(&self) -> Vec<Condition> {
        if !self.when.is_empty() || self.column.is_empty() {
            return self.when.clone();
        }
        vec![Condition {
            column: self.column.clone(),
            op: self.op.clone(),
            value: self.value.clone(),
            ..Condition::default()
        }]
    }
}

/// Go's `store.SolutionCombine`.
#[derive(Clone, Debug, Default)]
pub struct Combine {
    pub kind: String,
    pub name: String,
    pub math: String,
    pub rules: Vec<Rule>,
    pub otherwise: String,
    pub otherwise_math: String,
    pub replace: bool,
    pub when: Vec<Condition>,
    pub r#match: String,
}

/// Go's `store.SolutionList`.
#[derive(Clone, Debug, Default)]
pub struct ListRef {
    pub name: String,
    pub dataset_id: String,
    pub connection_id: String,
    pub query: String,
    pub solution_id: String,
}

/// What planning reads of `store.SolutionSteps`, read from their JSON as
/// Go's encoding/json reads them: a value of the wrong type is left
/// empty, the rest still read.
#[derive(Clone, Debug, Default)]
pub struct Steps {
    pub lists: Vec<ListRef>,
    pub joins: Vec<Join>,
    pub questions: Vec<Question>,
    pub combines: Vec<Combine>,
    /// `Result.Main`.
    pub main: String,
}

impl Steps {
    pub fn of(st: &Value) -> Steps {
        Steps {
            lists: arr(st, "lists")
                .iter()
                .map(|l| ListRef {
                    name: s(l, "name"),
                    dataset_id: s(l, "dataset_id"),
                    connection_id: s(l, "connection_id"),
                    query: s(l, "query"),
                    solution_id: s(l, "solution_id"),
                })
                .collect(),
            joins: arr(st, "joins")
                .iter()
                .map(|j| Join {
                    list: s(j, "list"),
                    column: s(j, "column"),
                    list_column: s(j, "list_column"),
                    bring: strs(j, "bring"),
                    several: s(j, "several"),
                    none: s(j, "none"),
                })
                .collect(),
            questions: arr(st, "questions")
                .iter()
                .map(|q| {
                    let mut matches: Vec<(String, String)> = q["matches"]
                        .as_object()
                        .map(|m| {
                            m.iter()
                                .map(|(k, v)| (k.clone(), v.as_str().unwrap_or("").to_owned()))
                                .collect()
                        })
                        .unwrap_or_default();
                    matches.sort();
                    Question {
                        model_id: s(q, "model_id"),
                        solution_id: s(q, "solution_id"),
                        forecast_id: s(q, "forecast_id"),
                        label: s(q, "label"),
                        matches,
                        only_when: conds(q, "only_when"),
                        r#match: s(q, "match"),
                    }
                })
                .collect(),
            combines: arr(st, "combines")
                .iter()
                .map(|c| Combine {
                    kind: s(c, "kind"),
                    name: s(c, "name"),
                    math: s(c, "math"),
                    rules: arr(c, "rules")
                        .iter()
                        .map(|r| Rule {
                            label: s(r, "label"),
                            column: s(r, "column"),
                            op: s(r, "op"),
                            value: s(r, "value"),
                            math: s(r, "math"),
                            when: conds(r, "when"),
                            r#match: s(r, "match"),
                        })
                        .collect(),
                    otherwise: s(c, "otherwise"),
                    otherwise_math: s(c, "otherwise_math"),
                    replace: b(c, "replace"),
                    when: conds(c, "when"),
                    r#match: s(c, "match"),
                })
                .collect(),
            main: s(&st["result"], "main"),
        }
    }
}

/// A solution as planning reads it.
#[derive(Debug)]
pub struct Sol {
    pub id: String,
    pub name: String,
    pub steps: Steps,
}

/// What a plan needs that the caller reads.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Want {
    Solution(String),
    Model(String),
    Forecast(String),
    /// The lists of a solution, by its id.
    Lists(String),
}

/// Why planning stopped.
#[derive(Debug, PartialEq)]
pub enum Stop {
    /// What's wrong with the steps, for people.
    Failure(String),
    /// Something only the Go server can plan.
    Pass(String),
    /// Read this, then plan again.
    Need(Want),
}

fn fail(msg: impl Into<String>) -> Stop {
    Stop::Failure(msg.into())
}

/// A solution's lists as read for a plan: each by `listKey`, with its
/// header and how many rows it has; or why they can't be read.
pub type Lists = Result<HashMap<String, (Vec<String>, usize)>, String>;

/// Go's `stepSource`, for one team: what answers the questions, read
/// beforehand. A missing entry is read when a plan needs it.
#[derive(Default)]
pub struct Source {
    /// By id; None when it isn't there or is another team's.
    pub solutions: HashMap<String, Option<Rc<Sol>>>,
    pub models: HashMap<String, Option<tables::MlModel>>,
    pub forecasts: HashMap<String, Option<tables::VisitForecast>>,
    pub lists: HashMap<String, Lists>,
    /// Model types people describe.
    pub customs: Vec<Trait>,
    /// Go's `reached`: how many questions per row asking a solution comes
    /// to, all levels down, by its id.
    reached: RefCell<HashMap<String, usize>>,
}

impl Source {
    fn solution(&self, id: &str) -> Result<Option<Rc<Sol>>, Stop> {
        match self.solutions.get(id) {
            Some(s) => Ok(s.clone()),
            None => Err(Stop::Need(Want::Solution(id.to_owned()))),
        }
    }

    fn model(&self, id: &str) -> Result<Option<&tables::MlModel>, Stop> {
        match self.models.get(id) {
            Some(m) => Ok(m.as_ref()),
            None => Err(Stop::Need(Want::Model(id.to_owned()))),
        }
    }

    fn forecast(&self, id: &str) -> Result<Option<&tables::VisitForecast>, Stop> {
        match self.forecasts.get(id) {
            Some(f) => Ok(f.as_ref()),
            None => Err(Stop::Need(Want::Forecast(id.to_owned()))),
        }
    }

    /// Go's `askedBy` through the source: the customer, unless the
    /// forecast is the team's and from a history.
    fn asked_by(&self, id: &str) -> Result<Vec<String>, Stop> {
        Ok(match self.forecast(id)? {
            Some(fc) => asked_by(fc),
            None => vec![COL_CUSTOMER.to_owned()],
        })
    }

    /// Go's `nestedAsks`.
    fn nested_asks(&self, st: &Steps, depth: usize) -> Result<usize, Stop> {
        let mut n = 0usize;
        for q in &st.questions {
            if q.solution_id.is_empty() || depth >= MAX_DEPTH {
                continue;
            }
            let cached = self.reached.borrow().get(&q.solution_id).copied();
            let got = match cached {
                Some(g) => g,
                None => {
                    let Some(sub) = self.solution(&q.solution_id)? else {
                        continue;
                    };
                    let g = (sub.steps.questions.len()
                        + self.nested_asks(&sub.steps, depth + 1)?)
                    .min(MAX_NESTED_ASKS + 1);
                    self.reached.borrow_mut().insert(q.solution_id.clone(), g);
                    g
                }
            };
            n = (n + got).min(MAX_NESTED_ASKS + 1);
        }
        Ok(n)
    }
}

/// Go's `askedBy`: the columns forecast fc is asked by.
pub fn asked_by(fc: &tables::VisitForecast) -> Vec<String> {
    if crate::visits::service::from_history(fc) {
        return crate::visits::history::Spec::of(&fc.spec).normal().who();
    }
    vec![COL_CUSTOMER.to_owned()]
}

/// Go's `unique`: name, or name_2, name_3... when columns has it.
pub fn unique(columns: &[String], name: &str) -> String {
    if !columns.iter().any(|c| c == name) {
        return name.to_owned();
    }
    (2..)
        .map(|i| format!("{name}_{i}"))
        .find(|n| !columns.iter().any(|c| c == n))
        .unwrap_or_default()
}

/// Go's `normal`: lower-case letters and digits only.
pub fn normal(name: &str) -> String {
    go_lower(name)
        .chars()
        .filter(|&c| is_letter(c) || is_digit(c))
        .collect()
}

/// Go's `suggest`: the list column most likely to hold column want.
pub fn suggest(header: &[String], want: &str) -> String {
    let w = normal(want);
    if w.is_empty() {
        return String::new();
    }
    if let Some(h) = header.iter().find(|h| normal(h) == w) {
        return h.clone();
    }
    header
        .iter()
        .find(|h| {
            let n = normal(h);
            n.len() >= 3 && (n.contains(&w) || w.contains(&n))
        })
        .cloned()
        .unwrap_or_default()
}

fn cmp_or<'a>(a: &'a str, b: &'a str) -> &'a str {
    if a.is_empty() {
        b
    } else {
        a
    }
}

/// A solution's steps made ready for a list: Go's `solutionPlan`, as far
/// as planning goes.
#[derive(Debug)]
pub struct Plan {
    /// How many of `columns` are the list's own.
    pub header: usize,
    /// The list's columns, every answer's, every combined answer's, then
    /// the problem column.
    pub columns: Vec<String>,
    /// The column that is the answer.
    pub main: String,
    /// Some step needs the whole list.
    pub list_wide: bool,
}

/// Go's `newLookup`, as far as checking it goes: the columns it brings.
fn lookup_names(
    l: &Join,
    known: &[String],
    header: &[String],
    rows: usize,
) -> Result<Vec<String>, String> {
    let name = cmp_or(l.list.trim(), "another list");
    let several = go_lower(&l.several);
    match cmp_or(&several, "first") {
        "first" | "sum" | "avg" | "count" | "min" | "max" => {}
        _ => {
            return Err(format!(
                "{name}: when several rows match, take the first, sum, avg, count, min or max"
            ))
        }
    }
    match go_lower(&l.none).as_str() {
        "" | "empty" | "drop" => {}
        _ => {
            return Err(format!(
                "{name}: when no row matches, leave it empty or drop the row"
            ))
        }
    }
    if rows > MAX_LOOKUP_ROWS {
        return Err(format!("{name} has more than {MAX_LOOKUP_ROWS} rows"));
    }
    let at = |cols: &[String], c: &str| cols.iter().position(|k| eq_fold(k, c.trim()));
    let col = l.column.trim();
    if !col.is_empty() {
        if at(known, col).is_none() {
            return Err(format!(
                "{name}: there's no column called {col} in your list"
            ));
        }
        if at(header, cmp_or(l.list_column.trim(), col)).is_none() {
            return Err(format!(
                "{name} has no column called {} to match with",
                cmp_or(&l.list_column, col)
            ));
        }
    }
    if l.bring.is_empty() {
        return Err(format!("{name}: pick at least one column to bring in"));
    }
    let mut names = Vec::new();
    for b in &l.bring {
        let Some(i) = at(header, b) else {
            return Err(format!("{name} has no column called {b}"));
        };
        names.push(header[i].clone());
    }
    Ok(names)
}

/// Math parsed and checked for a step named `name`; `then` words it
/// ("otherwise: ").
fn check_math(
    name: &str,
    then: &str,
    src: &str,
    known: &[String],
    words: &[(String, String)],
) -> Result<bool, Stop> {
    let n = match math::parse(src) {
        Ok(n) => n,
        Err(Bad::Why(w)) => return Err(fail(format!("{name}: {then}{w}."))),
        Err(Bad::TooBig) => return Err(Stop::Pass("This math is too long to read here.".into())),
    };
    math::check_columns(&n, known, words).map_err(|e| fail(format!("{name}: {then}{e}.")))?;
    Ok(math::list_wide(&n))
}

/// Go's `newCombiner`, for a plan: whether the step needs the whole list.
fn check_combine(c: &Combine, known: &[String], words: &[(String, String)]) -> Result<bool, Stop> {
    let name = c.name.trim();
    if c.kind == "keep" {
        let what = cmp_or(name, "Keep only some rows");
        return check_group(what, &c.r#match, &c.when, known).map_err(|e| fail(e + "."));
    }
    if !c.kind.is_empty() {
        return Err(fail(format!(
            "{name}: a step is math, a decision or keep only some rows."
        )));
    }
    if name.is_empty() {
        return Err(fail("each step needs a name for its column."));
    }
    if c.replace && !has_column(known, name) {
        return Err(fail(format!(
            "{name}: there's no earlier column called {name} to change."
        )));
    }
    if !c.math.trim().is_empty() {
        if !c.rules.is_empty() {
            return Err(fail(format!("{name}: use math or rules, not both.")));
        }
        return check_math(name, "", &c.math, known, words);
    }
    if c.rules.is_empty() {
        return Err(fail(format!("{name} needs math or at least one rule.")));
    }
    let mut wide = false;
    for r in &c.rules {
        let cs = r.conditions();
        match check_group(name, &r.r#match, &cs, known) {
            Ok(w) => wide |= w,
            Err(_) if cs.is_empty() => {
                return Err(fail(format!(
                    "{name}: each rule needs a column to look at."
                )))
            }
            Err(e) => return Err(fail(e + ".")),
        }
        if !r.math.trim().is_empty() {
            wide |= check_math(name, "", &r.math, known, words)?;
        } else if r.label.trim().is_empty() {
            return Err(fail(format!(
                "{name}: each rule needs what to say when it holds."
            )));
        }
    }
    if !c.otherwise_math.trim().is_empty() {
        wide |= check_math(name, "otherwise: ", &c.otherwise_math, known, words)?;
    }
    Ok(wide)
}

/// Go's `answerColumns`: what model m's answer fills, the answer first.
pub fn answer_columns(t: &Trait, m: &tables::MlModel) -> Vec<String> {
    let mut added = vec![COL_ANSWER.to_owned()];
    match t.answers.as_str() {
        CLASS => added.push(COL_CONFIDENCE.to_owned()),
        RANKED => added.push(COL_SUGGESTIONS.to_owned()),
        SEVERAL | DETAILS => added.extend(m.labels.iter().skip(1).cloned()),
        _ => {}
    }
    added
}

/// Go's `modelColumns`: up to n of the columns m reads.
fn model_columns(m: &tables::MlModel, n: usize) -> Vec<String> {
    let mut names = models::columns(m);
    if names.len() > n {
        names.truncate(n);
        names.push("…".to_owned());
    }
    names
}

/// Go's `mainColumn`.
fn main_column(st: &Steps, added: &[String]) -> String {
    if !st.main.is_empty() {
        if let Some(c) = added.iter().find(|c| eq_fold(c, &st.main)) {
            return c.clone();
        }
    }
    if let Some(last) = st.combines.last() {
        if let Some(c) = added.iter().find(|c| eq_fold(c, &last.name)) {
            return c.clone();
        }
    }
    added.first().cloned().unwrap_or_default()
}

/// Go's `listKey`.
pub fn list_key(name: &str) -> String {
    go_lower(name.trim())
}

/// Go's `wordColumns`.
fn word_column(c: &str) -> bool {
    c == "why" || c == COL_SUGGESTIONS
}

impl Source {
    /// Go's `planSolution`: steps made ready for a list with header;
    /// depth is how deep it is (1 for a solution itself) and path the
    /// solutions above it.
    pub fn plan(
        &self,
        header: &[String],
        st: &Steps,
        depth: usize,
        path: &[String],
    ) -> Result<Plan, Stop> {
        let mut known: Vec<String> = header.to_vec();
        if path.len() <= 1 && self.nested_asks(st, depth)? > MAX_NESTED_ASKS {
            return Err(fail(format!("The solutions this one asks add up to more than {MAX_NESTED_ASKS} questions for each row. Ask fewer solutions, or ask their models directly.")));
        }
        // A solution asked by another reads its own saved lists.
        let me = path.last().cloned().unwrap_or_default();
        for l in &st.joins {
            let lists = match self.lists.get(&me) {
                Some(ls) => ls,
                None => return Err(Stop::Need(Want::Lists(me))),
            };
            let (lh, rows) = match lists {
                Err(failure) => {
                    return Err(fail(format!(
                        "The list {} can't be read: {}",
                        l.list,
                        failure.strip_suffix('.').unwrap_or(failure)
                    )))
                }
                Ok(m) => match m.get(&list_key(&l.list)) {
                    Some((h, n)) => (h, *n),
                    None => {
                        return Err(fail(format!(
                            "The list {0} can't be read: there's no list called {0}; add it first",
                            l.list
                        )))
                    }
                },
            };
            let names = lookup_names(l, &known, lh, rows).map_err(|e| fail(e + "."))?;
            for n in names {
                let n = unique(&known, &n);
                known.push(n);
            }
        }
        // The answers' columns that hold words, with their question's
        // answer column, by name in lower case.
        let mut words: Vec<(String, String)> = Vec::new();
        for q in &st.questions {
            if !q.only_when.is_empty() {
                let what = format!("{}: only ask when", q.label);
                let wide = check_group(&what, &q.r#match, &q.only_when, &known)
                    .map_err(|e| fail(e + "."))?;
                if wide {
                    return Err(fail(format!("{}: only ask when can't compare with the whole list. Use keep only some rows after the questions instead.", q.label)));
                }
            }
            let added = if !q.solution_id.is_empty() {
                self.solution_asker(q, &known, depth, path)?
            } else if !q.forecast_id.is_empty() {
                if self.forecast(&q.forecast_id)?.is_none() {
                    return Err(fail(format!(
                        "{}: It was deleted. Pick another one.",
                        q.label
                    )));
                }
                return Err(Stop::Pass(
                    "An order forecast's history is read by the Go server.".into(),
                ));
            } else {
                let Some(m) = self.model(&q.model_id)? else {
                    return Err(fail(format!(
                        "The model for {} was deleted. Pick another one.",
                        go_quote(&q.label)
                    )));
                };
                self.row_asker(m, &known, &q.matches).map_err(|e| match e {
                    Stop::Failure(f) => fail(format!("{}: {f}", q.label)),
                    other => other,
                })?
            };
            let mut first = String::new();
            for (i, c) in added[..added.len().saturating_sub(1)].iter().enumerate() {
                let name = if i == 0 {
                    q.label.clone()
                } else {
                    format!("{} {c}", q.label)
                };
                let name = unique(&known, &name);
                if i == 0 {
                    first = name.clone();
                } else if word_column(c) {
                    let low = go_lower(&name);
                    match words.iter_mut().find(|(w, _)| *w == low) {
                        Some(w) => w.1 = first.clone(),
                        None => words.push((low, first.clone())),
                    }
                }
                known.push(name);
            }
        }
        let mut list_wide = false;
        for c in &st.combines {
            let wide = check_combine(c, &known, &words)?;
            if c.kind != "keep" && !c.replace {
                let n = unique(&known, c.name.trim());
                known.push(n);
            }
            list_wide |= wide;
        }
        let problem = unique(&known, COL_PROBLEM);
        known.push(problem);
        let main = main_column(st, &known[header.len()..known.len() - 1]);
        Ok(Plan {
            header: header.len(),
            columns: known,
            main,
            list_wide,
        })
    }

    /// Go's `newRowAsker`, as far as planning goes: the columns model m's
    /// answers fill, the problem column last.
    fn row_asker(
        &self,
        m: &tables::MlModel,
        header: &[String],
        matches: &[(String, String)],
    ) -> Result<Vec<String>, Stop> {
        let t = models::scorable(models::lookup(&m.architecture, &self.customs))
            .map_err(|e| fail(format!("{} can't answer table rows: {e}.", m.name)))?;
        let mut used = header.iter().any(|h| models::reads(m, h));
        for (col, from) in matches {
            if !from.is_empty() && header.contains(from) && models::reads(m, col) {
                used = true;
            }
        }
        if !used {
            return Err(fail(format!(
                "None of the columns is one {} reads. It reads {}.",
                m.name,
                model_columns(m, 8).join(", ")
            )));
        }
        if t.answers == DETAILS {
            return Err(Stop::Pass(
                "A details model's extractor is read from its weights by the Go server.".into(),
            ));
        }
        let mut added = answer_columns(t, m);
        added.push(COL_PROBLEM.to_owned());
        Ok(added)
    }

    /// Go's `solutionAsker`, as far as planning goes: the columns another
    /// solution's answers fill, its main answer first, the problem column
    /// last.
    fn solution_asker(
        &self,
        q: &Question,
        known: &[String],
        depth: usize,
        path: &[String],
    ) -> Result<Vec<String>, Stop> {
        let Some(sub) = self.solution(&q.solution_id)? else {
            return Err(fail(format!(
                "The solution for {} was deleted. Pick another one.",
                go_quote(&q.label)
            )));
        };
        if path.contains(&sub.id) {
            return Err(fail(format!(
                "{} asks {}, which asks it back. A solution can't ask itself.",
                go_quote(&q.label),
                sub.name
            )));
        }
        if depth >= MAX_DEPTH {
            return Err(fail(format!(
                "{} asks {}, which goes more than {MAX_DEPTH} solutions deep. Ask its models directly instead.",
                go_quote(&q.label),
                sub.name
            )));
        }
        // The other solution reads the list's columns under its own names.
        let mut header = known.to_vec();
        for (want, from) in &q.matches {
            if let Some(i) = known.iter().position(|k| k == from) {
                if !want.is_empty() && !known.contains(want) {
                    header[i] = want.clone();
                }
            }
        }
        let mut sub_path = path.to_vec();
        sub_path.push(sub.id.clone());
        let sp = self
            .plan(&header, &sub.steps, depth + 1, &sub_path)
            .map_err(|e| match e {
                Stop::Failure(f) => fail(format!("{} (in {}): {f}", q.label, sub.name)),
                other => other,
            })?;
        if sp.list_wide {
            return Err(fail(format!("{}: {} compares rows with its whole list, so it can't answer one row at a time. Ask its models directly, or move that step into this solution.", q.label, sub.name)));
        }
        let added = &sp.columns[header.len()..sp.columns.len() - 1];
        let mut names: Vec<String> = added.iter().filter(|c| **c == sp.main).cloned().collect();
        names.truncate(1);
        let mut first_main = true;
        for c in added {
            if *c == sp.main && first_main && !names.is_empty() {
                first_main = false;
                continue;
            }
            names.push(c.clone());
        }
        names.push(COL_PROBLEM.to_owned());
        Ok(names)
    }

    /// Go's `needs`: the list columns steps read, in the order first read,
    /// mapped through each question's matches.
    pub fn needs(&self, st: &Steps, depth: usize) -> Result<Vec<String>, Stop> {
        let mut out: Vec<String> = Vec::new();
        let mut made: Vec<String> = Vec::new();
        fn add(out: &mut Vec<String>, made: &[String], c: &str) {
            if c.is_empty() || out.iter().any(|o| o == c) {
                return;
            }
            let low = go_lower(c);
            if made
                .iter()
                .any(|m| low == *m || low.starts_with(&format!("{m} ")))
            {
                return;
            }
            out.push(c.to_owned());
        }
        let add_conds = |out: &mut Vec<String>, made: &[String], cs: &[Condition]| {
            for c in cs {
                add(out, made, &c.column);
                add(out, made, &c.value_column);
            }
        };
        let add_math = |out: &mut Vec<String>, made: &[String], src: &str| {
            if let Ok(n) = math::parse(src) {
                let mut cols = Vec::new();
                math::columns(&n, &mut cols);
                for col in cols {
                    if !eq_fold(&col, "today") {
                        add(out, made, &col);
                    }
                }
            }
        };
        for l in &st.joins {
            add(&mut out, &made, &l.column);
            made.extend(l.bring.iter().map(|b| go_lower(b)));
        }
        for q in &st.questions {
            add_conds(&mut out, &made, &q.only_when);
            if !q.solution_id.is_empty() {
                if let Some(sub) = self.solution(&q.solution_id)? {
                    if depth < MAX_DEPTH {
                        for c in self.needs(&sub.steps, depth + 1)? {
                            add(&mut out, &made, q.or_match(&c));
                        }
                    }
                }
            } else if !q.forecast_id.is_empty() {
                for c in self.asked_by(&q.forecast_id)? {
                    add(&mut out, &made, q.or_match(&c));
                }
            } else if let Some(m) = self.model(&q.model_id)? {
                for c in models::columns(m) {
                    add(&mut out, &made, q.or_match(&c));
                }
            }
            made.push(go_lower(&q.label));
        }
        for c in &st.combines {
            add_math(&mut out, &made, &c.math);
            add_math(&mut out, &made, &c.otherwise_math);
            add_conds(&mut out, &made, &c.when);
            for r in &c.rules {
                add_conds(&mut out, &made, &r.conditions());
                add_math(&mut out, &made, &r.math);
            }
            if c.kind != "keep" && !c.replace {
                made.push(go_lower(&c.name));
            }
        }
        Ok(out)
    }

    /// Go's `asks`: whether steps ask solution id, directly or deeper.
    fn asks(&self, st: &Steps, id: &str, depth: usize) -> Result<bool, Stop> {
        if depth > MAX_DEPTH + 1 {
            return Ok(false);
        }
        for q in &st.questions {
            if q.solution_id.is_empty() {
                continue;
            }
            if q.solution_id == id {
                return Ok(true);
            }
            if let Some(sub) = self.solution(&q.solution_id)? {
                if self.asks(&sub.steps, id, depth + 1)? {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }

    /// Go's `solutionAdds`: the columns solution sol adds as a question,
    /// after its main answer; none when it can't be planned.
    fn solution_adds(&self, sol: &Sol) -> Result<Vec<String>, Stop> {
        let needs = self.needs(&sol.steps, 1)?;
        let sp = match self.plan(&needs, &sol.steps, 2, std::slice::from_ref(&sol.id)) {
            Ok(sp) => sp,
            Err(Stop::Failure(_)) => return Ok(Vec::new()),
            Err(other) => return Err(other),
        };
        Ok(sp.columns[needs.len()..sp.columns.len() - 1]
            .iter()
            .filter(|c| **c != sp.main)
            .cloned()
            .collect())
    }

    /// Go's `fitOfSolution`: how solution sol fits a list with header, as
    /// a question of solution parent ("" for a new one).
    pub fn fit_of_solution(
        &self,
        sol: &Sol,
        header: &[String],
        parent: &str,
    ) -> Result<pb::ModelFit, Stop> {
        let mut f = pb::ModelFit {
            kind: "solution".into(),
            model_id: sol.id.clone(),
            model_name: sol.name.clone(),
            answers: "solution".into(),
            ..pb::ModelFit::default()
        };
        if sol.id == parent && !parent.is_empty() {
            f.why = "This is the solution you're building; a solution can't ask itself.".into();
            return Ok(f);
        }
        if !parent.is_empty() && self.asks(&sol.steps, parent, 1)? {
            f.why = "It asks the solution you're building, so this one can't ask it back.".into();
            return Ok(f);
        }
        let reads = self.needs(&sol.steps, 1)?;
        fit_of_columns(&mut f, reads, header);
        f.adds = self.solution_adds(sol)?;
        f.fits = true;
        Ok(f)
    }
}

/// Go's `fitOfColumns`.
fn fit_of_columns(f: &mut pb::ModelFit, reads: Vec<String>, header: &[String]) {
    for n in &reads {
        if header.contains(n) {
            f.found.push(n.clone());
        } else {
            f.missing.push(n.clone());
            f.suggestions.push(suggest(header, n));
        }
    }
    f.reads = reads;
}

/// Go's `fitOf`: how model m fits a list with header.
pub fn fit_of(m: &tables::MlModel, header: &[String], customs: &[Trait]) -> pb::ModelFit {
    let mut f = pb::ModelFit {
        kind: "model".into(),
        model_id: m.id.clone(),
        model_name: m.name.clone(),
        ..pb::ModelFit::default()
    };
    let t = match models::scorable(models::lookup(&m.architecture, customs)) {
        Ok(t) => t,
        Err(e) => {
            f.why = match e.strip_prefix("its ") {
                Some(rest) => format!("Its {rest}."),
                None => format!("It {e}."),
            };
            return f;
        }
    };
    f.answers = models::answers_of(t).to_owned();
    f.adds = answer_columns(t, m).split_off(1);
    f.reads = models::columns(m);
    for n in &f.reads {
        if models::reads(m, n) && header.contains(n) {
            f.found.push(n.clone());
        } else {
            f.missing.push(n.clone());
            f.suggestions.push(suggest(header, n));
        }
    }
    f.fits = true;
    f
}

/// Go's `fitOfForecast`: how order forecast fc, settled, fits a list.
pub fn fit_of_forecast(fc: &tables::VisitForecast, header: &[String]) -> pb::ModelFit {
    let single = !fc.question.is_empty();
    let mut f = pb::ModelFit {
        kind: "forecast".into(),
        model_id: fc.id.clone(),
        model_name: fc.name.clone(),
        answers: "forecast".into(),
        ..pb::ModelFit::default()
    };
    if single {
        f.answers = if fc.question == "chance" {
            "chance".into()
        } else {
            "number".into()
        };
    }
    if !crate::visits::service::ready(fc) {
        f.why = "It isn't taught yet. Teach it, and use it once its models are made.".into();
        return f;
    }
    fit_of_columns(&mut f, asked_by(fc), header);
    f.adds = if single {
        vec!["why".into()]
    } else {
        vec!["chance".into(), "amount".into(), "why".into()]
    };
    f.fits = true;
    f
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;
    use serde_json::json;

    fn cols(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| (*s).to_owned()).collect()
    }

    fn model(id: &str, arch: &str, features: &[&str], labels: &[&str]) -> tables::MlModel {
        let now = chrono::Utc::now();
        tables::MlModel {
            id: id.into(),
            name: format!("model {id}"),
            description: String::new(),
            architecture: arch.into(),
            size_bytes: 0,
            sha256: String::new(),
            create_time: now,
            update_time: now,
            input_shape: vec![],
            labels: labels.iter().map(|s| (*s).to_owned()).collect(),
            features: features.iter().map(|s| (*s).to_owned()).collect(),
            job_id: String::new(),
            accuracy: 0.0,
            team_id: Some("t".into()),
            worker_id: String::new(),
            columns: json!([]),
            instructions: String::new(),
            temperature: 0.0,
            max_tokens: 0,
            on_device: false,
            version_id: String::new(),
            base_model_id: String::new(),
            trial_version_id: String::new(),
            trial_share: 0,
            trial_shadow: false,
            trial_start: None,
            new_version_share: 0,
            renew_every_seconds: 0,
            renew_use: 0,
            renew_warned_for: None,
            cutoff_label: String::new(),
            cutoff_percent: 0,
            review_below: 0,
            retrain_on_alert: false,
        }
    }

    fn sol(id: &str, steps: Value) -> Rc<Sol> {
        Rc::new(Sol {
            id: id.into(),
            name: format!("sol {id}"),
            steps: Steps::of(&steps),
        })
    }

    #[test]
    fn plans_as_go_plans() {
        let mut src = Source::default();
        src.models.insert(
            "m".into(),
            Some(model("m", "table-forest", &["age", "plan"], &["no", "yes"])),
        );
        let inner = sol(
            "s1",
            json!({"questions": [{"model_id": "m", "label": "Churn"}],
                   "combines": [{"name": "Risk", "math": "[Churn confidence] * 100"},
                                {"name": "Big", "rules": [{"label": "yes", "when": [{"column": "Risk", "op": "over", "value": "50"}]}]}],
                   "result": {"main": "risk"}}),
        );
        src.solutions.insert("s1".into(), Some(inner.clone()));
        let needs = src.needs(&inner.steps, 1).unwrap();
        assert_eq!(needs, cols(&["age", "plan"]));
        let p = src.plan(&needs, &inner.steps, 2, &["s1".into()]).unwrap();
        assert_eq!(
            p.columns,
            cols(&[
                "age",
                "plan",
                "Churn",
                "Churn confidence",
                "Risk",
                "Big",
                "problem"
            ])
        );
        assert_eq!(p.main, "Risk");
        assert!(!p.list_wide);
        let f = src
            .fit_of_solution(&inner, &cols(&["Age", "plan_name"]), "")
            .unwrap();
        assert_eq!(f.adds, cols(&["Churn", "Churn confidence", "Big"]));
        assert_eq!(f.found, Vec::<String>::new());
        assert_eq!(f.missing, cols(&["age", "plan"]));
        assert_eq!(f.suggestions, cols(&["Age", "plan_name"]));

        // An outer solution asks the inner one: its main answer first.
        let outer = sol(
            "s2",
            json!({"questions": [{"solution_id": "s1", "label": "Inner", "matches": {"age": "years"}}]}),
        );
        src.solutions.insert("s2".into(), Some(outer.clone()));
        assert_eq!(
            src.needs(&outer.steps, 1).unwrap(),
            cols(&["years", "plan"])
        );
        let f = src.fit_of_solution(&outer, &cols(&["years"]), "").unwrap();
        assert_eq!(
            f.adds,
            cols(&["Inner Churn", "Inner Churn confidence", "Inner Big"])
        );
        let f = src
            .fit_of_solution(&outer, &cols(&["years"]), "s1")
            .unwrap();
        assert_eq!(
            f.why,
            "It asks the solution you're building, so this one can't ask it back."
        );
        // Something not read yet is asked for.
        let lost = sol(
            "s3",
            json!({"questions": [{"solution_id": "s9", "label": "Q"}]}),
        );
        assert_eq!(
            src.needs(&lost.steps, 1),
            Err(Stop::Need(Want::Solution("s9".into())))
        );
        src.solutions.insert("s9".into(), None);
        let p = src.plan(&[], &lost.steps, 2, &["s3".into()]);
        assert_eq!(
            p.unwrap_err(),
            fail("The solution for \"Q\" was deleted. Pick another one.")
        );
    }

    #[test]
    fn refuses_as_go_refuses() {
        let mut src = Source::default();
        src.models.insert(
            "m".into(),
            Some(model("m", "table-forest", &["age"], &["no", "yes"])),
        );
        src.models.insert("gone".into(), None);
        src.lists.insert(
            "s".into(),
            Ok(HashMap::from([(
                "people".to_owned(),
                (cols(&["Name", "City"]), 3),
            )])),
        );
        let plan = |steps: Value, header: &[&str]| {
            src.plan(&cols(header), &Steps::of(&steps), 2, &["s".into()])
                .map(|p| p.columns)
        };
        let failure = |steps: Value, header: &[&str]| match plan(steps, header) {
            Err(Stop::Failure(f)) => f,
            other => panic!("{other:?}"),
        };
        assert_eq!(
            failure(
                json!({"questions": [{"model_id": "gone", "label": "Q"}]}),
                &["age"]
            ),
            "The model for \"Q\" was deleted. Pick another one."
        );
        assert_eq!(
            failure(
                json!({"questions": [{"model_id": "m", "label": "Q"}]}),
                &["x"]
            ),
            "Q: None of the columns is one model m reads. It reads age."
        );
        assert_eq!(
            plan(
                json!({"questions": [{"model_id": "m", "label": "Q", "matches": {"age": "x"}}]}),
                &["x"]
            )
            .unwrap(),
            cols(&["x", "Q", "Q confidence", "problem"])
        );
        assert_eq!(
            plan(
                json!({"joins": [{"list": "People", "column": "who", "list_column": "name", "bring": ["city"]}]}),
                &["who", "City"]
            )
            .unwrap(),
            cols(&["who", "City", "City_2", "problem"])
        );
        assert_eq!(
            failure(
                json!({"joins": [{"list": "Staff", "bring": ["city"]}]}),
                &["who"]
            ),
            "The list Staff can't be read: there's no list called Staff; add it first"
        );
        assert_eq!(
            failure(
                json!({"joins": [{"list": "People", "column": "x", "bring": ["city"]}]}),
                &["who"]
            ),
            "People: there's no column called x in your list."
        );
        assert_eq!(
            failure(
                json!({"joins": [{"list": "People", "several": "Most", "bring": ["city"]}]}),
                &["who"]
            ),
            "People: when several rows match, take the first, sum, avg, count, min or max."
        );
        assert_eq!(
            failure(
                json!({"joins": [{"list": "People", "bring": []}]}),
                &["who"]
            ),
            "People: pick at least one column to bring in."
        );
        assert_eq!(
            failure(json!({"combines": [{"name": "A", "math": "b +"}]}), &["b"]),
            "A: it ends too soon."
        );
        assert_eq!(
            failure(json!({"combines": [{"name": "A", "math": "c"}]}), &["b"]),
            "A: there's no column called c."
        );
        assert_eq!(
            failure(json!({"combines": [{"name": "A"}]}), &["b"]),
            "A needs math or at least one rule."
        );
        assert_eq!(
            failure(json!({"combines": [{"name": " "}]}), &["b"]),
            "each step needs a name for its column."
        );
        assert_eq!(
            failure(json!({"combines": [{"name": "A", "kind": "odd"}]}), &["b"]),
            "A: a step is math, a decision or keep only some rows."
        );
        assert_eq!(
            failure(
                json!({"combines": [{"name": "A", "replace": true, "math": "1"}]}),
                &["b"]
            ),
            "A: there's no earlier column called A to change."
        );
        assert_eq!(
            failure(
                json!({"combines": [{"name": "A", "rules": [{"label": "x"}]}]}),
                &["b"]
            ),
            "A: each rule needs a column to look at."
        );
        assert_eq!(
            failure(
                json!({"combines": [{"name": "A", "rules": [{"column": "b", "op": "over", "value": "1"}]}]}),
                &["b"]
            ),
            "A: each rule needs what to say when it holds."
        );
        assert_eq!(
            failure(json!({"combines": [{"kind": "keep"}]}), &["b"]),
            "Keep only some rows needs at least one condition."
        );
        assert_eq!(
            failure(json!({"questions": [{"model_id": "m", "label": "Q", "only_when": [{"column": "age", "op": "top", "value": "10"}]}]}), &["age"]),
            "Q: only ask when can't compare with the whole list. Use keep only some rows after the questions instead."
        );
        assert_eq!(
            failure(
                json!({"questions": [{"model_id": "m", "label": "Q"}], "combines": [{"name": "A", "otherwise_math": "[Q why]", "rules": [{"label": "x", "column": "age", "op": "over", "value": "1"}]}]}),
                &["age"]
            ),
            "A: otherwise: there's no column called Q why."
        );
        let wide = plan(
            json!({"combines": [{"name": "A", "math": "rank(b)"}, {"kind": "keep", "when": [{"column": "A", "op": "over", "value": "0.5"}]}]}),
            &["b"],
        )
        .unwrap();
        assert_eq!(wide, cols(&["b", "A", "problem"]));
    }
}
