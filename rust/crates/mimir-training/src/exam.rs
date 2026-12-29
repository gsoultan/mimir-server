// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The test questions people saved for a model of a table: how many of
//! them a version gets right decides whether one that kept learning may go
//! live (Go's internal/exam).

use std::collections::HashMap;

use mimir_arch::ask::{encode, Files};
use mimir_arch::registry::output;
use mimir_arch::{Architecture, Spec};
use mimir_data::schema::Column;
use serde::{Deserialize, Serialize};

use crate::error::Result;
use crate::task::{resolve, Follow};

/// Has a yes or no model say label whenever it gives it a chance of at
/// least percent in 100, instead of whichever of its two answers is the
/// likelier. No label, or a percent outside 1 to 99, turns it off.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Cutoff {
    pub label: String,
    pub percent: i32,
}

impl Cutoff {
    pub fn on(&self) -> bool {
        !self.label.is_empty() && (1..=99).contains(&self.percent)
    }

    /// Whether it applies to a model with these answers: it is on, there
    /// are exactly two, and its own is one of them.
    pub fn fits(&self, labels: &[String]) -> bool {
        self.on() && labels.len() == 2 && labels.contains(&self.label)
    }

    /// Whether a chance of its label reaches it. The chance counts in whole
    /// steps of 1%, as a run's report counts it, so a model answers as the
    /// report's picture of the cut-off showed it would.
    pub fn says(&self, chance: f32) -> bool {
        ((f64::from(chance) * 100.0) as i32).min(99) >= self.percent
    }
}

/// A question whose answer is known (Go's `store.TestQuestion`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Question {
    pub id: String,
    /// Its cells, by column name.
    pub fields: HashMap<String, String>,
    /// The right answer: a label, or a number for a model that gives one.
    pub label: String,
    pub value: f64,
}

/// A version of a model, as far as asking it goes.
#[derive(Clone, Copy, Debug)]
pub struct Version<'a> {
    pub columns: &'a [Column],
    pub features: &'a [String],
    pub input_shape: &'a [usize],
    pub labels: &'a [String],
}

impl Version<'_> {
    fn spec(&self, a: &Architecture) -> Spec {
        let own = Spec {
            input_shape: self.input_shape.to_vec(),
            labels: self.labels.to_vec(),
            ..Spec::default()
        };
        resolve(a, &own)
    }
}

/// How a version answered one test question.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Answered {
    pub question: String,
    pub label: String,
    pub value: f64,
    pub right: bool,
    /// Why it couldn't answer; right is false then.
    pub error: String,
}

/// How a version did on a model's test questions.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Score {
    pub right: usize,
    pub total: usize,
    pub results: Vec<Answered>,
}

impl Score {
    /// Whether it got fewer questions right than was.
    pub fn fewer(&self, was: &Score) -> bool {
        self.right < was.right
    }
}

/// Why a version can't have known answers or test questions; None when it
/// can. They are for models asked by column name that pick an answer or
/// give a number.
pub fn unsupported(v: &Version<'_>, a: &Architecture) -> Option<&'static str> {
    if a.answers != output::CLASS && a.answers != output::NUMBER {
        return Some(
            "Known answers and test questions are for models that pick an answer or give a number.",
        );
    }
    if v.columns.is_empty() {
        return Some("Known answers and test questions are for models asked by column name, such as models taught from a table.");
    }
    None
}

/// Has version v, whose file ask runs, answer the questions. cutoff is the
/// model's, for one that answers yes or no by one.
pub fn take(
    a: &Architecture,
    v: &Version<'_>,
    cutoff: &Cutoff,
    questions: &[Question],
    ask: &dyn Fn(&[f32]) -> Result<Vec<f32>>,
    follow: &dyn Follow,
) -> Score {
    let labels = v.spec(a).labels;
    let cutoff = Some(cutoff).filter(|c| a.answers == output::CLASS && c.fits(&labels));
    let results: Vec<Answered> = questions
        .iter()
        .map(|q| {
            let answer = encode(a, v.columns, v.features, &q.fields, Files::default())
                .map_err(Into::into)
                .and_then(|input| ask(&input));
            let mut got = Answered {
                question: q.id.clone(),
                ..Answered::default()
            };
            match answer {
                Ok(out) if a.answers == output::NUMBER => {
                    got.value = out.first().copied().map_or(0.0, f64::from);
                    got.right = near(got.value, q.value);
                }
                Ok(out) => {
                    got.label = pick(&out, &labels, cutoff);
                    got.right = got.label == q.label;
                }
                Err(_) if follow.stopped() => {
                    got.error = "It was stopped before it answered.".to_owned();
                }
                Err(e) => got.error = format!("It couldn't answer: {e}"),
            }
            got
        })
        .collect();
    Score {
        right: results.iter().filter(|r| r.right).count(),
        total: questions.len(),
        results,
    }
}

/// Has the version whose file is weights answer the questions. When the
/// file can't be opened, it answers none of them.
pub fn take_file(
    a: &Architecture,
    v: &Version<'_>,
    cutoff: &Cutoff,
    questions: &[Question],
    weights: &[u8],
    follow: &dyn Follow,
) -> Score {
    let opened = mimir_arch::open(a, &v.spec(a), weights);
    let ask = |input: &[f32]| match &opened {
        Ok(model) => Ok(model.ask(input)?),
        Err(e) => Err(e.clone().into()),
    };
    take(a, v, cutoff, questions, &ask, follow)
}

/// Whether a number is close enough to the real one to count as right:
/// within 10% of it, or 0.1 when it is 0, as a run's report counts it.
fn near(got: f64, real: f64) -> bool {
    let give = if real == 0.0 { 0.1 } else { 0.1 * real.abs() };
    (got - real).abs() <= give
}

/// The answer a model with these logits gives.
fn pick(logits: &[f32], labels: &[String], cutoff: Option<&Cutoff>) -> String {
    let name = |i: usize| labels.get(i).cloned().unwrap_or_else(|| i.to_string());
    if let (Some(c), [a, b]) = (cutoff, logits) {
        let at = usize::from(labels.first() != Some(&c.label));
        let (own, other) = if at == 0 { (a, b) } else { (b, a) };
        let chance = 1.0 / (1.0 + (other - own).exp());
        return name(if c.says(chance) { at } else { 1 - at });
    }
    // The first of the likeliest.
    let mut best: Option<(usize, f32)> = None;
    for (i, &x) in logits.iter().enumerate() {
        if best.is_none_or(|(_, top)| x > top) {
            best = Some((i, x));
        }
    }
    best.map(|(i, _)| name(i)).unwrap_or_default()
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::error::Error;
    use crate::task::Nobody;

    fn words(ws: &[&str]) -> Vec<String> {
        ws.iter().map(|w| (*w).to_owned()).collect()
    }

    #[test]
    fn a_version_takes_its_test_questions() {
        let a = mimir_arch::lookup("table-mlp").unwrap();
        let columns = [Column {
            name: "width".into(),
            kind: "number".into(),
            ..Column::default()
        }];
        let labels = words(&["apple", "pear"]);
        let v = Version {
            columns: &columns,
            features: &[],
            input_shape: &[1],
            labels: &labels,
        };
        assert_eq!(unsupported(&v, a), None);
        assert!(unsupported(&Version { columns: &[], ..v }, a).is_some());
        let q = |id: &str, width: &str, label: &str| Question {
            id: id.into(),
            fields: HashMap::from([("width".into(), width.into())]),
            label: label.into(),
            value: 0.0,
        };
        let qs = [
            q("1", "1", "apple"),
            q("2", "-1", "apple"),
            q("3", "0", "pear"),
        ];
        // Apple for a positive width; the third question can't be answered.
        let ask = |input: &[f32]| match input.first() {
            Some(&w) if w > 0.0 => Ok(vec![2.0, 0.0]),
            Some(&w) if w < 0.0 => Ok(vec![0.0, 2.0]),
            _ => Err(Error::other("broken")),
        };
        let s = take(a, &v, &Cutoff::default(), &qs, &ask, &Nobody);
        assert_eq!((s.right, s.total), (1, 3));
        let said: Vec<&str> = s.results.iter().map(|r| &*r.label).collect();
        assert_eq!(said, ["apple", "pear", ""]);
        assert_eq!(s.results[2].error, "It couldn't answer: broken");

        // Apple has a chance of 88% and 12%: a cut-off moves the answer.
        let by = |label: &str, percent| {
            let c = Cutoff {
                label: label.into(),
                percent,
            };
            let s = take(a, &v, &c, &qs[..2], &ask, &Nobody);
            words(&s.results.iter().map(|r| &*r.label).collect::<Vec<_>>())
        };
        assert_eq!(by("apple", 10), ["apple", "apple"]);
        assert_eq!(by("apple", 90), ["pear", "pear"]);
        assert_eq!(by("pear", 90), ["apple", "apple"]);
        assert_eq!(by("pear", 88), ["apple", "pear"]);
        assert_eq!(by("plum", 10), ["apple", "pear"]);

        let of = |right| Score {
            right,
            ..Score::default()
        };
        assert!(of(1).fewer(&of(2)) && !of(2).fewer(&of(2)));
    }

    #[test]
    fn a_number_counts_when_it_is_close() {
        assert!(near(109.0, 100.0) && !near(111.0, 100.0));
        assert!(near(-109.0, -100.0) && near(0.1, 0.0) && !near(0.2, 0.0));
    }
}
