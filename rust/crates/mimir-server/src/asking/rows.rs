// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Asking one model about the rows of a table (Go's rowask.go), many rows
//! at a time. Scorings and solutions share it.

use std::collections::HashMap;
use std::rc::Rc;

use mimir_arch::ask::{encode, Files};
use mimir_arch::registry::output;
use mimir_runtime::{Answer, Cancel, Guess};

use super::engine::{Engine, Fault};
use super::model::Ready;
use crate::files;
use crate::solutions::excel::gostr::format_g;

/// Go's `maxTopK`: the most answers one question lists.
pub const MAX_TOP_K: usize = 100;

/// What a row's answer fills.
const COL_ANSWER: &str = "predicted";
const COL_CONFIDENCE: &str = "confidence";
const COL_SUGGESTIONS: &str = "suggestions";
const COL_PROBLEM: &str = "problem";

/// Said of a model whose file is no model that pulls details.
const UNREADABLE: &str = "The model couldn't be read.";

/// One row's answer, as cells of the result: the last says why it has none.
/// Go's `asked`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Cells {
    pub cells: Vec<String>,
    pub bad: bool,
}

/// A row without an answer, with why in the last of its n cells. Go's
/// `problem`.
pub fn problem(n: usize, why: impl Into<String>) -> Cells {
    let mut cells = vec![String::new(); n];
    if let Some(last) = cells.last_mut() {
        *last = why.into();
    }
    Cells { cells, bad: true }
}

/// Go's `scorable`: why a kind of model can't answer a table's rows; the
/// kind is `None` when it is gone from this server.
pub fn unfit(m: Option<&Ready>) -> Option<&'static str> {
    let Some(m) = m else {
        return Some("its type isn't available on this server anymore");
    };
    if m.kind.input != mimir_arch::registry::input::TABLE || m.kind.fixed() {
        return Some("it doesn't read table rows");
    }
    match m.kind.answers.as_str() {
        output::CLASS | output::NUMBER | output::RANKED | output::SEVERAL | output::DETAILS => None,
        _ => Some("it doesn't answer with a label or a number"),
    }
}

/// Asks one model about rows of the table whose header it was made for.
pub struct RowAsker {
    model: Rc<Ready>,
    /// The columns its answers fill, the answer first; the last says why a
    /// row wasn't answered.
    pub added: Vec<String>,
    /// Each column it reads and where in a row it is.
    reads: Vec<(String, usize)>,
}

/// The columns the answers of m fill, the answer first. Go's
/// `answerColumns`.
fn answer_columns(m: &Ready) -> Vec<String> {
    let mut added = vec![COL_ANSWER.to_owned()];
    match m.kind.answers.as_str() {
        output::CLASS => added.push(COL_CONFIDENCE.to_owned()),
        output::RANKED => added.push(COL_SUGGESTIONS.to_owned()),
        output::SEVERAL | output::DETAILS => added.extend(m.spec.labels.iter().skip(1).cloned()),
        _ => {}
    }
    added
}

impl RowAsker {
    /// Go's `newRowAsker` for a model `name` over a table with header;
    /// matches says which column of the table, under another name, holds
    /// one the model reads. It fails with why, for people.
    pub fn new(
        name: &str,
        m: Option<&Rc<Ready>>,
        header: &[String],
        matches: &[(String, String)],
    ) -> Result<RowAsker, String> {
        let model = match (m, unfit(m.map(Rc::as_ref))) {
            (Some(m), None) => m.clone(),
            (_, why) => {
                return Err(format!(
                    "{name} can't answer table rows: {}.",
                    why.unwrap_or_default()
                ))
            }
        };
        let mut reads: Vec<(String, usize)> = Vec::new();
        for (i, h) in header.iter().enumerate() {
            if model.reads(h) && !reads.iter().any(|(c, _)| c == h) {
                reads.push((h.clone(), i));
            }
        }
        for (col, from) in matches {
            let at = header.iter().position(|h| h == from);
            let Some(i) = at.filter(|_| !from.is_empty() && model.reads(col)) else {
                continue;
            };
            match reads.iter_mut().find(|(c, _)| c == col) {
                Some(r) => r.1 = i,
                None => reads.push((col.clone(), i)),
            }
        }
        if reads.is_empty() {
            let mut names = model.column_names();
            if names.len() > 8 {
                names.truncate(8);
                names.push("…".to_owned());
            }
            return Err(format!(
                "None of the columns is one {name} reads. It reads {}.",
                names.join(", ")
            ));
        }
        let mut added = answer_columns(&model);
        added.push(COL_PROBLEM.to_owned());
        Ok(RowAsker {
            model,
            added,
            reads,
        })
    }

    /// Whether the model can be read, where that is known before it is
    /// asked, so that one that can't is told of once and not for every row.
    /// It fails with why, for people.
    pub async fn check(&self, engine: &Engine) -> Result<(), String> {
        if self.model.kind.answers != output::DETAILS {
            return Ok(());
        }
        let read = engine.puller(&self.model).await;
        read.map(drop).map_err(|_| UNREADABLE.to_owned())
    }

    /// The answers about rows, in their order.
    pub async fn ask<R: AsRef<[String]>>(
        &self,
        engine: &Engine,
        rows: &[R],
        stop: &Cancel,
    ) -> Vec<Cells> {
        if self.model.kind.answers == output::DETAILS {
            return self.pull(engine, rows, stop).await;
        }
        let mut out: Vec<Cells> = Vec::with_capacity(rows.len());
        let (mut inputs, mut asked) = (Vec::with_capacity(rows.len()), Vec::new());
        for (i, row) in rows.iter().enumerate() {
            match self.encode(row.as_ref()) {
                Ok(x) => {
                    inputs.push(x);
                    asked.push(i);
                    out.push(Cells::default());
                }
                Err(why) => out.push(problem(self.added.len(), why)),
            }
        }
        let answers = engine.answer_all(&self.model, inputs, stop).await;
        for (i, a) in asked.into_iter().zip(answers) {
            if let Some(o) = out.get_mut(i) {
                *o = self.cells(engine, a, stop);
            }
        }
        out
    }

    /// The details in the text of each row, looked for by this process
    /// whatever worker the model is placed on.
    async fn pull<R: AsRef<[String]>>(
        &self,
        engine: &Engine,
        rows: &[R],
        stop: &Cancel,
    ) -> Vec<Cells> {
        let n = self.added.len();
        let Ok(puller) = engine.puller(&self.model).await else {
            return rows.iter().map(|_| problem(n, UNREADABLE)).collect();
        };
        let read = self.reads.iter().find(|(c, _)| *c == puller.text);
        let text = |r: &R| r.as_ref().get(read?.1).cloned();
        let texts: Vec<String> = rows.iter().map(|r| text(r).unwrap_or_default()).collect();
        let stop = stop.clone();
        files::aside(move || {
            let answer = |text: String| {
                if stop.is_cancelled() {
                    return problem(n, "stopped");
                }
                let found = puller.pull(&text).into_iter().map(|d| d.text);
                let mut cells: Vec<String> = found.take(n.saturating_sub(1)).collect();
                cells.resize(n, String::new());
                Cells { cells, bad: false }
            };
            texts.into_iter().map(answer).collect()
        })
        .await
    }

    fn encode(&self, row: &[String]) -> Result<Vec<f32>, String> {
        let fields: HashMap<String, String> = self
            .reads
            .iter()
            .filter_map(|(c, i)| Some((c.clone(), row.get(*i)?.clone())))
            .collect();
        let m = &self.model;
        encode(&m.kind, &m.columns, &m.features, &fields, Files::default()).map_err(|e| reason(&e))
    }

    fn cells(&self, engine: &Engine, a: Result<Answer, Fault>, stop: &Cancel) -> Cells {
        let n = self.added.len();
        let a = match a {
            Ok(a) => a,
            Err(_) if stop.is_cancelled() => return problem(n, "stopped"),
            Err(Fault::TimedOut) => {
                let took = mimir_data::gofmt::duration(engine.timeout());
                return problem(n, format!("took longer than {took}"));
            }
            Err(e) => return problem(n, format!("the model couldn't answer: {e}")),
        };
        self.spell(&a).map_or_else(
            || problem(n, "the model gave no answer"),
            |mut cells| {
                cells.resize(n, String::new());
                Cells { cells, bad: false }
            },
        )
    }

    /// The answer as the first of a row's cells; `None` for an empty one.
    fn spell(&self, a: &Answer) -> Option<Vec<String>> {
        let (m, labels) = (&self.model, &self.model.spec.labels);
        // Excel writes 1.5E+06 where Go's 'g' writes 1.5e+06.
        let number = |v: &f32| format_g(f64::from(*v), 6).replace('E', "e");
        match m.kind.answers.as_str() {
            output::NUMBER => Some(vec![number(a.output.first()?)]),
            output::SEVERAL => {
                a.output.first()?;
                let most = self.added.len().saturating_sub(1);
                Some(a.output.iter().take(most).map(number).collect())
            }
            output::RANKED => {
                let k = match usize::try_from(m.kind.items) {
                    Ok(items) if items > 0 => items.min(MAX_TOP_K),
                    _ => labels.len().min(10),
                };
                let top = a.top(labels, k);
                let names: Vec<&str> = top.iter().map(|g| g.label.as_str()).collect();
                Some(vec![top.first()?.label.clone(), names.join("; ")])
            }
            _ => {
                let mut top = a.top_with(labels, 1, &m.cutoff);
                let Guess { label, probability } = top.drain(..).next()?;
                Some(vec![label, format!("{probability:.4}")])
            }
        }
    }
}

/// What is wrong with a question, for whoever asked it. Go's `ask.Reason`.
pub fn reason(e: &mimir_arch::Error) -> String {
    match e {
        mimir_arch::Error::Question(m) => m.clone(),
        e => e.to_string(),
    }
}
