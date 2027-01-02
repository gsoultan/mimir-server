// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What the kinds taught from past rows and how each turned out share: the
//! numbers that describe a row, and boosted trees kept as a part of a
//! model of another kind.

use std::borrow::Cow;
use std::sync::Arc;

use ferrostat::ml::Loss;
use mimir_data::schema::{go_lower, Column};
use mimir_data::text::go_quote;
use serde_json::Value;

use super::cells::table_error;
use super::fitted::table;
use super::trees::{boosted_beside, boosted_on, Folded, Settings};
use crate::error::{Error, Result};
use crate::learner::{Cells, Data, Inputs, Keeps, Made, Makes, Task, Watch};
use crate::module::Module;
use crate::sheet::Row;
use crate::tensors::Tensors;

/// Yes or no, as trees learn them.
pub(super) const YES_OR_NO: Task = Task::Classification(2);

/// Where the column picked as the answer is.
pub(super) fn answer(c: &Cells) -> Result<usize> {
    match c.find(&c.target) {
        Some(j) => Ok(j),
        None => no_column(&c.target),
    }
}

/// There is no column of this name.
pub(super) fn no_column<T>(name: &str) -> Result<T> {
    table_error(format!("there is no column called {}", go_quote(name)))
}

/// What row r says in column j, trimmed.
pub(super) fn cell(r: Row<'_>, j: usize) -> &str {
    r.cell(j)
}

/// Whether the name of column j holds one of words, without regard to case.
pub(super) fn named(c: &Cells, j: usize, words: &[&str]) -> bool {
    let name = go_lower(c.header.get(j).map_or("", String::as_str));
    words.iter().any(|w| name.contains(w))
}

/// The table with only the rows at these places, in their order: itself
/// when those are all of them.
pub(super) fn only<'a>(c: &'a Cells, rows: &[usize]) -> Cow<'a, Cells> {
    if rows.len() == c.rows.len() && rows.iter().enumerate().all(|(k, &i)| k == i) {
        return Cow::Borrowed(c);
    }
    Cow::Owned(Cells {
        header: c.header.clone(),
        rows: c.rows.only(rows),
        kinds: c.kinds.clone(),
        ..Cells::default()
    })
}

/// What the rows that some picks become, read by the columns other than skip:
/// what most kinds here learn from.
pub(super) fn made_from(c: &Cells, skip: &[usize], some: impl Fn(Row<'_>) -> bool) -> Makes {
    let rows = c.rows.iter().enumerate().filter(|(_, r)| some(*r));
    let rows: Vec<usize> = rows.map(|(i, _)| i).collect();
    let sub = only(c, &rows);
    let read = sub.read(&sub.situation(skip));
    Makes {
        rows: rows.len(),
        width: read.width(),
        folded: Folded::of(&read.columns),
        beside: 0,
    }
}

/// The same for the rows whose answer fits, read by the other columns.
pub(super) fn answered(c: &Cells, fits: impl Fn(&str) -> bool) -> Makes {
    match c.find(&c.target) {
        Some(ans) => made_from(c, &[ans], |r| fits(cell(r, ans))),
        None => Makes::default(),
    }
}

/// Any rows, but with every answer as common among them as it was.
pub(super) fn shares(c: &Cells) -> Keeps {
    c.find(&c.target).map_or(Keeps::Any, Keeps::Shares)
}

/// The numbers that describe each row of a table.
pub(super) struct Described {
    pub columns: Vec<Column>,
    /// The rows end to end, width numbers each.
    pub x: Vec<f32>,
    pub width: usize,
}

impl Described {
    /// What the columns at idx say of c's rows.
    pub fn by(c: &Cells, idx: &[usize]) -> Described {
        let (columns, x) = c.encode(idx);
        let width = columns.iter().map(Column::width).sum();
        Described { columns, x, width }
    }

    pub fn row(&self, i: usize) -> &[f32] {
        self.x
            .get(i * self.width..(i + 1) * self.width)
            .unwrap_or_default()
    }

    /// The rows at these places, end to end.
    pub fn take(&self, rows: &[usize]) -> Vec<f32> {
        let mut out = Vec::with_capacity(rows.len() * self.width);
        for &i in rows {
            out.extend_from_slice(self.row(i));
        }
        out
    }

    /// The rows at these places, each with its answer.
    pub fn data(&self, rows: &[usize], y: impl Fn(usize) -> f32) -> Data {
        Data {
            x: self.take(rows),
            features: self.width,
            y: rows.iter().map(|&i| y(i)).collect(),
        }
    }
}

/// Boosted trees grown here: what to keep of them, and themselves opened
/// again, to ask.
pub(super) struct Trees {
    pub made: Made,
    model: Arc<dyn Module>,
}

impl Trees {
    fn new(made: Made) -> Result<Trees> {
        let model = table(made.shape().unwrap_or_default(), &made)?;
        Ok(Trees { made, model })
    }

    /// Trees grown on d as s says. A tenth of its rows are held back to
    /// know when to stop. columns are those d's numbers come from, or none
    /// when they aren't one kept as it was read.
    pub fn grow(
        d: &Data,
        task: Task,
        columns: &[Column],
        w: &dyn Watch,
        s: Settings,
        loss: Loss,
    ) -> Result<Trees> {
        Trees::new(boosted_on(d, task, &known(columns), w, s, loss)?)
    }

    /// Trees grown on all of train, that stop once more of them no longer
    /// help held.
    pub fn beside(
        train: Data,
        held: Option<Data>,
        task: Task,
        of: &Inputs<'_>,
        w: &dyn Watch,
        s: Settings,
    ) -> Result<Trees> {
        Trees::new(boosted_beside(train, held, task, of, w, s)?)
    }

    /// Their shape, to note in that of the model they are a part of.
    pub fn shape(&self) -> Result<Value> {
        Ok(serde_json::from_str(self.made.shape().unwrap_or_default())?)
    }

    /// What they answer each row of x.
    pub fn ask(&self, x: &[f32]) -> Result<Vec<f32>> {
        self.model.ask(x)
    }

    /// The chance of a yes for each row of x.
    pub fn chances(&self, x: &[f32]) -> Result<Vec<f32>> {
        Ok(chances(&self.model.ask(x)?).collect())
    }
}

fn known(columns: &[Column]) -> Inputs<'_> {
    Inputs {
        columns,
        ..Inputs::default()
    }
}

/// These columns and one more, of a kind and values, that the numbers after
/// theirs are: for trees to read those of a category as one.
pub(super) fn with(columns: &[Column], kind: &str, values: Vec<String>) -> Vec<Column> {
    let more = Column {
        kind: kind.to_owned(),
        values,
        ..Column::default()
    };
    columns.iter().cloned().chain([more]).collect()
}

/// The chances of a yes that two-way answers say, each a score for no and
/// one for yes.
pub(super) fn chances(y: &[f32]) -> impl Iterator<Item = f32> + '_ {
    y.as_chunks::<2>()
        .0
        .iter()
        .map(|[no, yes]| 1.0 / (1.0 + (no - yes).exp()))
}

/// Opens the trees kept under name in a model of another kind, which asks
/// them rows of width numbers and takes as many answers.
pub(super) fn part(
    shape: &Value,
    t: &Tensors,
    name: &str,
    width: usize,
    answers: usize,
) -> Result<Arc<dyn Module>> {
    let m = table(&shape.to_string(), &t.part(name))?;
    if (m.width(), m.answers()) != (width, answers) {
        return Err(Error::Weights(format!(
            "{name} reads {} numbers and answers {}, not {width} and {answers}",
            m.width(),
            m.answers()
        )));
    }
    Ok(m)
}

/// Asks m, which may have been taught from a table where no column
/// describes the rows: then a question holds no numbers, and none at all
/// are one question.
pub(super) fn ask_even_nothing(m: &dyn Module, rows: &[f32]) -> Result<Vec<f32>> {
    let n = if m.width() == 0 && rows.is_empty() {
        1
    } else {
        crate::module::questions(m.width(), rows)?
    };
    let mut out = vec![0.0; n * m.answers()];
    m.run(rows, &mut out)?;
    Ok(out)
}

/// The first `part`th of what was shuffled, kept aside to score a first
/// fit on, and the rest, to learn from.
pub(super) fn aside<T>(shuffled: &[T], part: usize) -> (&[T], &[T]) {
    shuffled.split_at(shuffled.len() / part.max(1))
}

/// The q quantile of sorted values, between the two nearest it.
pub(super) fn quantile(sorted: &[f64], q: f64) -> f64 {
    let Some(last) = sorted.len().checked_sub(1) else {
        return 0.0;
    };
    let i = q.clamp(0.0, 1.0) * last as f64;
    let lo = (i.floor() as usize).min(last);
    let at = |i: usize| sorted.get(i.min(last)).copied().unwrap_or_default();
    at(lo) + (at(lo + 1) - at(lo)) * (i - lo as f64)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn cells() -> Cells {
        Cells {
            header: vec!["Discount %".into(), "won".into()],
            rows: [["5", " yes "], ["10", ""], ["0", "no"]]
                .into_iter()
                .collect(),
            target: "won".into(),
            ..Cells::default()
        }
    }

    #[test]
    fn keeps_only_some_rows() {
        let c = cells();
        assert!(matches!(only(&c, &[0, 1, 2]), Cow::Borrowed(_)));
        let some = only(&c, &[0, 2]);
        assert_eq!(some.column(1), ["yes", "no"]);
        assert_eq!(cell(c.rows.get(0).unwrap(), 1), "yes");
        assert_eq!(cell(c.rows.get(0).unwrap(), 9), "");
        assert!(named(&c, 0, &["discount"]) && !named(&c, 1, &["discount"]));
        assert_eq!(answer(&c).unwrap(), 1);
        let gone = Cells {
            target: "o\"k".into(),
            ..c
        };
        assert_eq!(
            answer(&gone).unwrap_err().to_string(),
            "this table doesn't fit: there is no column called \"o\\\"k\""
        );
    }

    #[test]
    fn finds_a_quantile() {
        assert_eq!(quantile(&[], 0.5), 0.0);
        assert_eq!(quantile(&[1.0, 2.0, 4.0], 0.5), 2.0);
        assert_eq!(quantile(&[1.0, 2.0, 4.0], 0.75), 3.0);
        assert_eq!(quantile(&[1.0, 2.0, 4.0], 1.0), 4.0);
    }

    #[test]
    fn two_scores_say_a_chance() {
        let y = [0.0, 0.0, 0.25f32.ln(), 0.75f32.ln()];
        let p: Vec<f32> = chances(&y).collect();
        assert_eq!(p.first(), Some(&0.5));
        assert!((p.last().unwrap() - 0.75).abs() < 1e-6);
    }
}
