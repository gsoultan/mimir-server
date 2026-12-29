// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.


//! The steps that put a solution's answers together for a row: math, a
//! decision, or keeping only some rows (Go's `combiner`, solutionmath.go),
//! and what a try counts of them (solutionchecks.go).

use mimir_api::mimir::v1 as pb;

use super::calc::{Calc, Env, ListCalc};
use super::cond::{has_column, Group};
use super::math::{self, Bad};
use super::plan::Combine;

/// One check of a decision: when it holds, the answer is its label, or its
/// math worked out.
#[derive(Clone, Debug)]
struct Rule {
    when: Group,
    label: String,
    then: Option<Calc>,
}

#[derive(Clone, Debug)]
enum Work {
    Keep(Group),
    Math(Calc),
    Decide {
        rules: Vec<Rule>,
        other: String,
        other_math: Option<Calc>,
    },
}

/// A step made ready for rows.
#[derive(Clone, Debug)]
pub struct Step {
    pub name: String,
    /// The column it writes; none for keep.
    pub at: Option<usize>,
    replace: bool,
    work: Work,
    /// The whole-list functions it reads.
    pub lists: Vec<ListCalc>,
}

/// What a step gave for a row.
#[derive(Debug, PartialEq)]
pub struct Worked {
    /// Its cell; none leaves the row's as it is.
    pub cell: Option<String>,
    /// False when the row is left out.
    pub keep: bool,
    /// Which rule answered, the number of rules for otherwise.
    pub rule: Option<usize>,
}

/// Math parsed and checked for a step named `name`; `then` words it
/// ("otherwise: ").
fn ready_math(
    name: &str,
    then: &str,
    src: &str,
    known: &[String],
    words: &[(String, String)],
    lists: &mut Vec<ListCalc>,
) -> Result<Calc, String> {
    let n = math::parse(src).map_err(|e| match e {
        Bad::Why(w) => format!("{name}: {then}{w}"),
        Bad::TooBig => format!("{name}: {then}it is too long; split it into smaller steps"),
    })?;
    math::check_columns(&n, known, words).map_err(|e| format!("{name}: {then}{e}"))?;
    Ok(Calc::of(&n, known, lists))
}

impl Step {
    /// Go's `newCombiner`: the step made ready against the columns it may
    /// read (the list's, the answers' and earlier steps'), or why it can't
    /// be. `words` are the answers' columns that hold words. `at` is left
    /// for the plan to fill, except where it changes an earlier column.
    pub fn new(
        c: &Combine,
        known: &[String],
        words: &[(String, String)],
    ) -> Result<Step, String> {
        let name = c.name.trim();
        let mut lists = Vec::new();
        let step = |work, lists| Step {
            name: name.to_owned(),
            at: None,
            replace: c.replace,
            work,
            lists,
        };
        if c.kind == "keep" {
            let what = if name.is_empty() {
                "Keep only some rows"
            } else {
                name
            };
            let g = Group::new(what, &c.r#match, &c.when, known, &mut lists)?;
            return Ok(step(Work::Keep(g), lists));
        }
        if !c.kind.is_empty() {
            return Err(format!(
                "{name}: a step is math, a decision or keep only some rows"
            ));
        }
        if name.is_empty() {
            return Err("each step needs a name for its column".into());
        }
        if c.replace && !has_column(known, name) {
            return Err(format!(
                "{name}: there's no earlier column called {name} to change"
            ));
        }
        if !c.math.trim().is_empty() {
            if !c.rules.is_empty() {
                return Err(format!("{name}: use math or rules, not both"));
            }
            let m = ready_math(name, "", &c.math, known, words, &mut lists)?;
            return Ok(step(Work::Math(m), lists));
        }
        if c.rules.is_empty() {
            return Err(format!("{name} needs math or at least one rule"));
        }
        let mut rules = Vec::with_capacity(c.rules.len());
        for r in &c.rules {
            let cs = r.conditions();
            let when = Group::new(name, &r.r#match, &cs, known, &mut lists).map_err(|e| {
                if cs.is_empty() {
                    format!("{name}: each rule needs a column to look at")
                } else {
                    e
                }
            })?;
            let mut then = None;
            if !r.math.trim().is_empty() {
                then = Some(ready_math(name, "", &r.math, known, words, &mut lists)?);
            } else if r.label.trim().is_empty() {
                return Err(format!("{name}: each rule needs what to say when it holds"));
            }
            rules.push(Rule {
                when,
                label: r.label.clone(),
                then,
            });
        }
        let other_math = if c.otherwise_math.trim().is_empty() {
            None
        } else {
            let src = &c.otherwise_math;
            Some(ready_math(
                name,
                "otherwise: ",
                src,
                known,
                words,
                &mut lists,
            )?)
        };
        let other = c.otherwise.clone();
        Ok(step(
            Work::Decide {
                rules,
                other,
                other_math,
            },
            lists,
        ))
    }

    pub fn is_keep(&self) -> bool {
        matches!(self.work, Work::Keep(_))
    }

    /// Whether the step needs the whole list.
    pub fn list_wide(&self) -> bool {
        !self.lists.is_empty()
    }

    /// The step worked out for a row. Go's `workEnv`.
    pub fn work(&self, row: &[String], env: &Env<'_>) -> Worked {
        let said = |cell: String, rule| Worked {
            cell: Some(cell),
            keep: true,
            rule,
        };
        match &self.work {
            Work::Keep(g) => Worked {
                cell: None,
                keep: g.holds(row, env),
                rule: None,
            },
            Work::Math(m) => said(m.cell(row, env), None),
            Work::Decide {
                rules,
                other,
                other_math,
            } => {
                for (i, r) in rules.iter().enumerate() {
                    if r.when.holds(row, env) {
                        return match &r.then {
                            Some(m) => said(m.cell(row, env), Some(i)),
                            None => said(r.label.clone(), Some(i)),
                        };
                    }
                }
                let last = Some(rules.len());
                match other_math {
                    Some(m) => said(m.cell(row, env), last),
                    None if self.replace && other.is_empty() => Worked {
                        cell: None,
                        keep: true,
                        rule: last,
                    },
                    None => said(other.clone(), last),
                }
            }
        }
    }
}

/// What each step did while a try answered its rows: how many rows a
/// question asked about, each rule held for, a keep step kept, and math
/// couldn't work out. The builder shows them beside each step, so a rule
/// that never holds, or always does, is plain to see. Go's `stepChecks`.
#[derive(Debug, Default)]
pub struct Checks {
    asked: Vec<i32>,
    steps: Vec<Check>,
}

#[derive(Clone, Debug, Default)]
struct Check {
    seen: i32,
    rules: Vec<i32>,
    kept: i32,
    empty: i32,
}

impl Checks {
    pub fn new(questions: usize, steps: &[Step]) -> Checks {
        Checks {
            asked: vec![0; questions],
            steps: steps
                .iter()
                .map(|s| Check {
                    rules: match &s.work {
                        Work::Decide { rules, .. } => vec![0; rules.len() + 1],
                        _ => Vec::new(),
                    },
                    ..Check::default()
                })
                .collect(),
        }
    }

    pub fn asked(&mut self, question: usize, rows: usize) {
        if let Some(n) = self.asked.get_mut(question) {
            *n = n.saturating_add(i32::try_from(rows).unwrap_or(i32::MAX));
        }
    }

    pub fn worked(&mut self, step: usize, w: &Worked, empty: bool) {
        let Some(c) = self.steps.get_mut(step) else {
            return;
        };
        c.seen += 1;
        if let Some(n) = w.rule.and_then(|r| c.rules.get_mut(r)) {
            *n += 1;
        }
        c.kept += i32::from(w.keep);
        c.empty += i32::from(empty);
    }

    /// The counts for a try's answer; `labels` are its questions'.
    pub fn proto<'a>(
        &self,
        labels: impl Iterator<Item = &'a str>,
        steps: &[Step],
    ) -> Vec<pb::SolutionStepCheck> {
        let mut out: Vec<pb::SolutionStepCheck> = labels
            .zip(&self.asked)
            .map(|(label, rows)| pb::SolutionStepCheck {
                kind: "question".into(),
                name: label.to_owned(),
                rows: *rows,
                ..pb::SolutionStepCheck::default()
            })
            .collect();
        for (s, c) in steps.iter().zip(&self.steps) {
            let mut sc = pb::SolutionStepCheck {
                name: s.name.clone(),
                rows: c.seen,
                ..pb::SolutionStepCheck::default()
            };
            match &s.work {
                Work::Keep(_) => {
                    sc.kind = "keep".into();
                    sc.kept = c.kept;
                }
                Work::Math(_) => {
                    sc.kind = "math".into();
                    sc.empty = c.empty;
                }
                Work::Decide { .. } => {
                    sc.kind = "decision".into();
                    sc.empty = c.empty;
                    sc.rules.clone_from(&c.rules);
                }
            }
            out.push(sc);
        }
        out
    }
}
