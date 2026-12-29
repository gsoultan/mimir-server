// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What ranks a plan's customers: which of a model's answers says how
//! likely each one is to order, and whether a model is about visiting
//! customers at all. Go's `planModel`, `positiveLabel` and `aboutVisits`.

use crate::forecast::go_lower;
use crate::teach::COL_WINDOW;

use super::customers::Fields;
use super::people::first_n;

/// A time-to-event model's question: the chance within that many days.
/// Go's `arch.WithinColumn`.
pub const WITHIN: &str = "within_days";

/// Columns only a model about salespeople's visits reads.
const VISIT_COLUMNS: [&str; 3] = [COL_WINDOW, "days_since_last_visit", WITHIN];

/// What a model answers a table's rows with.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Answers<'a> {
    /// One of these labels.
    Label(&'a [String]),
    Number,
    Other,
}

/// A model that can rank customers, and how.
#[derive(Clone, Debug, PartialEq)]
pub struct Ranker {
    pub name: String,
    /// The columns it reads.
    pub columns: Vec<String>,
    /// It answers days until the next order, not a chance.
    pub number: bool,
    /// The label that means they order.
    pub positive: usize,
    /// It reads how many days ahead a row looks.
    pub window: bool,
    /// It reads `within_days`: a time-to-event model.
    pub within: bool,
}

/// One answer of a model: its numbers, or each label's chance.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Answer {
    pub output: Vec<f32>,
    pub probability: Vec<f32>,
}

/// The label of a yes-or-no model that means they order.
fn positive_label(labels: &[String]) -> Option<usize> {
    let words: Vec<String> = labels.iter().map(|l| go_lower(l.trim())).collect();
    let find = |among: &[&str]| words.iter().position(|w| among.contains(&w.as_str()));
    find(&[
        "yes", "y", "true", "1", "ya", "order", "ordered", "buy", "buys", "bought",
    ])
    .or_else(|| {
        if labels.len() != 2 {
            return None;
        }
        find(&["no", "n", "false", "0", "tidak"]).map(|no| 1 - no)
    })
}

impl Ranker {
    /// Checks that a model can rank customers. Go's `newPlanModel`.
    pub fn new(name: &str, columns: Vec<String>, answers: Answers<'_>) -> Result<Ranker, String> {
        let (number, positive) = match answers {
            Answers::Number => (true, 0),
            Answers::Label(labels) => match positive_label(labels) {
                Some(i) => (false, i),
                None => {
                    return Err(format!(
                    "{name} answers {}; pick a model that answers yes or no, or a number of days.",
                    labels.join(", ")
                ))
                }
            },
            Answers::Other => {
                return Err(format!(
                    "{name} doesn't answer yes or no, or a number of days; pick another model."
                ))
            }
        };
        let reads = |c: &str| columns.iter().any(|x| x == c);
        Ok(Ranker {
            window: reads(COL_WINDOW),
            within: reads(WITHIN),
            name: name.to_owned(),
            columns,
            number,
            positive,
        })
    }

    /// Whether it reads the column `name`.
    pub fn reads(&self, name: &str) -> bool {
        self.columns.iter().any(|c| c == name)
    }

    /// What to ask it about someone `known` so well, for the `days` ahead:
    /// the columns it reads.
    pub fn question(&self, mut known: Fields, days: i64) -> Fields {
        known.retain(|k, _| self.reads(k));
        for (reads, column) in [(self.window, COL_WINDOW), (self.within, WITHIN)] {
            if reads {
                known
                    .entry(column.to_owned())
                    .or_insert_with(|| days.to_string());
            }
        }
        known
    }

    /// The columns it reads, a few of them, for a message.
    pub(super) fn some_columns(&self) -> String {
        first_n(&self.columns, 8).join(", ")
    }

    /// The chance from which a customer that didn't fit counts as likely:
    /// 60%, or for a model of days, due within the plan.
    pub(super) fn likely(&self) -> f64 {
        if self.number {
            0.5
        } else {
            0.6
        }
    }

    /// How likely an answer says a customer is to order in the plan's
    /// `days`; none when it doesn't say.
    pub fn chance(&self, a: &Answer, days: i64) -> Option<f64> {
        if self.number {
            // Days until the next order: due on the first day is 1, at the
            // end of the plan 0.5, and less the later after it.
            let d = crate::forecast::go_max(f64::from(*a.output.first()?), 0.0);
            let days = days as f64;
            return Some(days / (days + d));
        }
        a.probability.get(self.positive).map(|&p| f64::from(p))
    }
}

/// What a model of amounts says a customer would order, in whole money;
/// none when it says nothing or no amount.
pub fn expected(a: &Answer) -> Option<f64> {
    let v = f64::from(*a.output.first()?);
    (v > 0.0 && v.is_finite()).then(|| v.round())
}

/// Whether a model that reads `columns` is about visiting customers, so
/// its answer can rank them for a plan. Go's `aboutVisits`.
pub fn about_visits(columns: &[String]) -> bool {
    columns
        .iter()
        .any(|c| VISIT_COLUMNS.contains(&go_lower(c.trim()).as_str()))
}
