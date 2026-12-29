// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Whole tables asked about: the rows sent with score_table, and those of
//! a dataset with score_dataset.

use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap};

use kakarot::{Code, Ctx};
use mimir_api::mimir::v1 as pb;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::answers::Answer;
use super::toolbox::{bad, fields, or_default, top_k, Done, Toolbox, Why};
use super::tools::{MAX_ROWS, MAX_SCORED_ROWS};
use crate::auth::Principal;
use crate::csv::{Read, Reader};
use crate::files;
use crate::text::go_quote;

/// How many rows score_dataset returns when it doesn't say, and at most:
/// as many as fit an answer; the count says how many more.
const USUAL_ROWS: usize = 20;
const MOST_ROWS: usize = 100;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Table {
    #[serde(default, deserialize_with = "or_default")]
    model: String,
    #[serde(default, deserialize_with = "or_default")]
    rows: Vec<HashMap<String, Value>>,
    #[serde(default, deserialize_with = "or_default")]
    top_k: i32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Dataset {
    #[serde(default, deserialize_with = "or_default")]
    model: String,
    #[serde(default, deserialize_with = "or_default")]
    dataset: String,
    #[serde(default, rename = "where", deserialize_with = "or_default")]
    only: BTreeMap<String, String>,
    #[serde(default, deserialize_with = "or_default")]
    answer: String,
    #[serde(default, deserialize_with = "or_default")]
    order: String,
    #[serde(default, deserialize_with = "or_default")]
    limit: i32,
}

#[derive(Serialize)]
struct RowAnswer {
    row: usize,
    #[serde(flatten)]
    answer: Answer,
    #[serde(skip_serializing_if = "String::is_empty")]
    error: String,
}

#[derive(Serialize)]
pub(super) struct Answered {
    rows: Vec<RowAnswer>,
    failed: usize,
}

/// A row of a dataset with a model's answer about it.
#[derive(Debug, Serialize)]
pub struct Scored {
    row: usize,
    pub values: BTreeMap<String, String>,
    #[serde(flatten)]
    pub answer: Answer,
}

impl Scored {
    /// What it is sorted by: a number, or how sure the label is.
    fn score(&self) -> f64 {
        let chance = || self.answer.chance.map(f64::from);
        self.answer.value.or_else(chance).unwrap_or(0.0)
    }
}

/// The most telling rows of a dataset.
#[derive(Debug, Serialize)]
pub struct Found {
    pub dataset: String,
    /// How many rows the filter kept, how many of them the model was asked
    /// about, and how many of its answers are the one asked for.
    pub matched: usize,
    asked: usize,
    pub kept: usize,
    failed: usize,
    pub rows: Vec<Scored>,
    #[serde(skip_serializing_if = "str::is_empty")]
    note: &'static str,
}

/// Which rows come first.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Order {
    Highest,
    Lowest,
}

impl Order {
    fn of(asked: &str) -> Done<Order> {
        match asked {
            "" | "most_likely" | "highest" => Ok(Order::Highest),
            "lowest" => Ok(Order::Lowest),
            _ => bad("order is most_likely, highest or lowest"),
        }
    }

    fn compare(self, a: &Scored, b: &Scored) -> Ordering {
        match self {
            Order::Highest => b.score().total_cmp(&a.score()),
            Order::Lowest => a.score().total_cmp(&b.score()),
        }
    }
}

/// The rows of a table that hold the values asked for.
#[derive(Debug, Default, PartialEq)]
struct Matching {
    header: Vec<String>,
    /// How many there are.
    matched: usize,
    /// The first of them, each with its number, counting from 1 after the
    /// header.
    rows: Vec<(usize, Vec<String>)>,
}

/// Reads a CSV table and keeps up to `most` of the rows whose columns hold
/// the values of `only`, alike when trimmed and in any case.
fn matching(b: &[u8], only: &BTreeMap<String, String>, most: usize) -> Done<Matching> {
    let mut table = Reader::new(b);
    let Read::Record(header) = table.read() else {
        return bad("the dataset's table can't be read");
    };
    let clean = |name: String| name.trim_start_matches('\u{feff}').trim().to_owned();
    let mut out = Matching {
        header: header.into_iter().map(clean).collect(),
        ..Matching::default()
    };
    let mut wanted = Vec::with_capacity(only.len());
    for (name, value) in only {
        let asked = name.trim().to_lowercase();
        let Some(at) = out.header.iter().position(|h| h.to_lowercase() == asked) else {
            return bad(format!(
                "the dataset has no column {}; its columns are {}",
                go_quote(name),
                out.header.join(", ")
            ));
        };
        wanted.push((at, value.trim().to_lowercase()));
    }
    for n in 1.. {
        let cells = match table.read() {
            Read::Record(cells) => cells,
            Read::Broken(_) => continue,
            Read::End => break,
        };
        let holds = |(at, want): &(usize, String)| {
            let cell = cells.get(*at);
            cell.is_some_and(|c| c.trim().to_lowercase() == *want)
        };
        if wanted.iter().all(holds) {
            out.matched += 1;
            if out.rows.len() < most {
                out.rows.push((n, cells));
            }
        }
    }
    Ok(out)
}

impl Toolbox {
    pub(super) async fn score_table(
        &self,
        ctx: &Ctx,
        p: &Principal,
        asked: Table,
    ) -> Done<Answered> {
        if asked.rows.is_empty() {
            return bad("send at least one row");
        }
        if asked.rows.len() > MAX_ROWS {
            return bad(format!("send at most {MAX_ROWS} rows at once"));
        }
        let top_k = top_k(asked.top_k)?.max(1);
        let model = self.model(p, &asked.model).await?;
        let mut out = Answered {
            rows: Vec::with_capacity(asked.rows.len()),
            failed: 0,
        };
        for (i, row) in asked.rows.into_iter().enumerate() {
            let done = match fields(row) {
                Ok(fields) => self.about(ctx, &model, fields, top_k).await,
                Err(e) => Err(e),
            };
            let (answer, error) = match done {
                Ok(answer) => (answer, String::new()),
                // This row's problem; the others are still asked.
                Err(Why::Args(why)) => (Answer::default(), why),
                Err(Why::Failed(e)) if e.is(Code::INVALID) => (Answer::default(), e.message),
                // The model or the server can't answer at all.
                Err(e) => return Err(e),
            };
            out.failed += usize::from(!error.is_empty());
            out.rows.push(RowAnswer {
                row: i + 1,
                answer,
                error,
            });
        }
        Ok(out)
    }

    async fn about(
        &self,
        ctx: &Ctx,
        model: &str,
        fields: HashMap<String, String>,
        top_k: i32,
    ) -> Done<Answer> {
        let req = pb::PredictRequest {
            model_id: model.to_owned(),
            fields,
            top_k,
            ..pb::PredictRequest::default()
        };
        Ok(self.asks.predict(ctx.clone(), req).await?.into())
    }

    /// Asks a model about the rows of a dataset that match a filter and
    /// returns the most telling: those given the answer asked for, most
    /// confident first, or the highest or lowest numbers.
    pub(super) async fn score_dataset(
        &self,
        ctx: &Ctx,
        p: &Principal,
        asked: Dataset,
    ) -> Done<Found> {
        let order = Order::of(&asked.order)?;
        let limit = match usize::try_from(asked.limit) {
            Ok(n) if n > 0 => n.min(MOST_ROWS),
            _ => USUAL_ROWS,
        };
        let model = self.model(p, &asked.model).await?;
        let dataset = self.dataset(p, &asked.dataset).await?;
        let (d, rows) = self.datasets.table(p, &dataset).await?;
        let only = asked.only;
        let read = move || matching(&rows, &only, MAX_SCORED_ROWS);
        let table = files::aside(read).await?;
        let mut out = Found {
            dataset: d.name,
            matched: table.matched,
            asked: 0,
            kept: 0,
            failed: 0,
            rows: Vec::new(),
            note: if table.matched > MAX_SCORED_ROWS {
                "Only the first rows that matched were asked about; narrow the filter to ask about the rest."
            } else {
                ""
            },
        };
        let wanted = asked.answer.to_lowercase();
        for (row, cells) in table.rows {
            let values: BTreeMap<String, String> =
                table.header.iter().cloned().zip(cells).collect();
            let given = values.iter().filter(|(name, _)| **name != d.target);
            let given = given.map(|(name, v)| (name.clone(), v.clone())).collect();
            out.asked += 1;
            let mut answer = match self.about(ctx, &model, given, 3).await {
                Ok(answer) => answer,
                Err(Why::Failed(e)) if e.is(Code::INVALID) => {
                    out.failed += 1;
                    continue;
                }
                Err(e) => return Err(e),
            };
            if !wanted.is_empty() && answer.label.to_lowercase() != wanted {
                continue;
            }
            answer.prediction_id.clear();
            out.rows.push(Scored {
                row,
                values,
                answer,
            });
        }
        if out.asked > 0 && out.failed == out.asked {
            return bad(
                "the model couldn't read any of these rows: its columns may not be the dataset's",
            );
        }
        out.kept = out.rows.len();
        out.rows.sort_by(|a, b| order.compare(a, b));
        out.rows.truncate(limit);
        Ok(out)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;

    const TABLE: &[u8] =
        b"\xef\xbb\xbfname, City\nann,Surabaya\nbo, surabaya \ncy,Malang\ndi,SURABAYA\n";

    fn only(all: &[(&str, &str)]) -> BTreeMap<String, String> {
        let own = |(c, v): &(&str, &str)| ((*c).to_owned(), (*v).to_owned());
        all.iter().map(own).collect()
    }

    #[test]
    fn rows_that_hold_the_values_are_kept_and_counted() {
        let t = matching(TABLE, &only(&[("city", "Surabaya")]), 2).unwrap();
        assert_eq!(t.header, ["name", "City"]);
        assert_eq!(t.matched, 3);
        let numbers: Vec<usize> = t.rows.iter().map(|(n, _)| *n).collect();
        assert_eq!(numbers, [1, 2]);
        assert_eq!(matching(TABLE, &only(&[]), 9).unwrap().matched, 4);
        let Err(Why::Args(why)) = matching(TABLE, &only(&[("colour", "red")]), 9) else {
            panic!("a column that isn't there was found");
        };
        let want = "the dataset has no column \"colour\"; its columns are name, City";
        assert_eq!(why, want);
    }

    #[test]
    fn the_most_telling_come_first() {
        let scored = |chance| Scored {
            row: 1,
            values: BTreeMap::new(),
            answer: Answer {
                chance: Some(chance),
                ..Answer::default()
            },
        };
        let mut all = [scored(0.5), scored(0.9), scored(0.7)];
        let chances =
            |all: &[Scored]| -> Vec<Option<f32>> { all.iter().map(|s| s.answer.chance).collect() };
        all.sort_by(|a, b| Order::Highest.compare(a, b));
        assert_eq!(chances(&all), [Some(0.9), Some(0.7), Some(0.5)]);
        all.sort_by(|a, b| Order::Lowest.compare(a, b));
        assert_eq!(chances(&all), [Some(0.5), Some(0.7), Some(0.9)]);
        let one = serde_json::to_string(&scored(0.9)).unwrap();
        assert_eq!(one, r#"{"row":1,"values":{},"chance":0.9}"#);
    }
}
