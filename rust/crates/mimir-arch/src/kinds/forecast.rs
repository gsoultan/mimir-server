// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Forecast: the values to come from the values so far. The answer column is
//! the value; a date column says when, and a category column, when there is
//! one and dates repeat, which series each row is of.
//!
//! What it learns is kept as a table of the values to come: asking only
//! looks them up.

mod lags;
mod smooth;
mod sparse;

use std::sync::Arc;

use mimir_data::schema::{Column, KEY, NUMBER};
use mimir_data::text::go_quote;
use serde::{Deserialize, Serialize};

use self::lags::{Inputs, Lags, Reads};
use self::smooth::smooth;
use self::sparse::{demand, sparse};
use super::cells::{numbers, table_error};
use super::daysoff::{self, INPUTS};
use super::recommend::no_column;
use super::steps::{latest, row_of, Cadence, Columns, Histories};
use crate::error::{Error, Result};
use crate::learner::{go_on, tended, ByCells, Cells, How, Learned, Learner, Makes, Stage, Watch};
use crate::module::{questions, Module};
use crate::tensors::Tensors;

/// The fewest steps of history to forecast from.
const FEWEST: usize = 12;
/// How many steps to forecast without a column of dates.
const STEPS: usize = 30;

/// What sizes an [`Ahead`], as the file notes it.
#[derive(Clone, Copy, Serialize, Deserialize)]
struct Shape {
    #[serde(rename = "Rows")]
    rows: usize,
    #[serde(rename = "Steps")]
    steps: usize,
    /// Whether a question leads with the place of its series; otherwise
    /// there is one row.
    #[serde(rename = "Keyed")]
    keyed: bool,
}

/// Answers from a table of values worked out when it was taught: that of a
/// series some steps ahead. Steps ahead are rounded and kept between 1 and
/// the table's last.
struct Ahead {
    shape: Shape,
    table: Vec<f32>,
}

impl Module for Ahead {
    fn width(&self) -> usize {
        1 + usize::from(self.shape.keyed)
    }

    fn answers(&self) -> usize {
        1
    }

    fn run(&self, rows: &[f32], out: &mut [f32]) -> Result<()> {
        questions(self.width(), rows)?;
        for (q, out) in rows.chunks_exact(self.width()).zip(out) {
            let (row, ahead) = match *q {
                [series, ahead] => (row_of(series, self.shape.rows), ahead),
                [ahead] => (0, ahead),
                _ => continue,
            };
            // An empty cell reads as the first step.
            let step = ahead.clamp(1.0, self.shape.steps as f32) - 0.5;
            let at = row * self.shape.steps + step.max(0.0) as usize;
            *out = self.table.get(at).copied().unwrap_or_default();
        }
        Ok(())
    }
}

fn open(shape: &str, t: &Tensors) -> Result<Arc<dyn Module>> {
    let shape: Shape = serde_json::from_str(shape)
        .map_err(|e| Error::Weights(format!("a forecast's shape: {e}")))?;
    let size = shape.rows.checked_mul(shape.steps).filter(|n| *n > 0);
    let Some(size) = size else {
        return Err(Error::Weights("a forecast of nothing".into()));
    };
    let table = t.floats_of("Table", size)?;
    Ok(Arc::new(Ahead { shape, table }))
}

/// How a table's series are forecast.
struct Forecaster {
    reads: Reads,
    /// How many steps to forecast.
    horizon: usize,
    /// The days-off columns of the steps of the longest series and of
    /// those to come, when days off are known.
    inputs: Option<Vec<[f32; INPUTS]>>,
    longest: usize,
}

/// How a series fared on its last steps, forecast from the others.
#[derive(Clone, Copy, Default)]
struct Off {
    sum: f64,
    n: usize,
}

impl Off {
    fn of(forecast: &[f32], held: &[f32]) -> Off {
        let known = forecast.iter().zip(held).filter(|(_, w)| !w.is_nan());
        known.fold(Off::default(), |e, (v, want)| Off {
            sum: e.sum + f64::from((v - want).abs()),
            n: e.n + 1,
        })
    }

    fn mean(self) -> f64 {
        self.sum / self.n as f64
    }
}

/// What the trees read of each step of series as long as longest at most.
fn reads(c: &Cells, longest: usize, cadence: Option<Cadence>) -> Reads {
    let season = cadence.map_or(0, Cadence::season);
    let season = if longest < 3 * season { 0 } else { season };
    Reads {
        lags: (2 * season).max(14).min(longest / 3).max(4),
        season,
        inputs: cadence.is_some() && !c.days_off.is_empty(),
    }
}

impl Forecaster {
    fn new(c: &Cells, h: &Histories, cadence: Option<Cadence>) -> Forecaster {
        let longest = h.longest();
        let reads = reads(c, longest, cadence);
        let horizon = cadence.map_or(STEPS, Cadence::horizon);
        let inputs = cadence
            .filter(|_| reads.inputs)
            .map(|cad| daysoff::inputs(&c.days_off, h.last, longest, horizon, cad));
        Forecaster {
            reads,
            horizon,
            inputs,
            longest,
        }
    }

    /// The days-off columns of a series of n steps, from its first on.
    fn inputs(&self, n: usize) -> Inputs<'_> {
        self.inputs
            .as_deref()?
            .get(self.longest.saturating_sub(n)..)
    }

    /// Boosted trees that learn from every series long enough at once;
    /// none when none is. `whole` holds the series whole, and each is
    /// learned from but for its last back steps.
    fn trees(&self, whole: &[Vec<f32>], back: usize, w: &dyn Watch) -> Result<Option<Lags>> {
        let long: Vec<(&[f32], Inputs<'_>)> = whole
            .iter()
            .map(|s| (before(s, back), self.inputs(s.len())))
            .filter(|(s, _)| s.len() >= self.reads.fewest())
            .collect();
        if long.is_empty() {
            return Ok(None);
        }
        tended(w, || Lags::fit(self.reads, &long)).map(Some)
    }

    /// Forecasts one series on its own: by Holt-Winters smoothing, or, for
    /// one with demand at few steps such as a slow seller, by Croston's
    /// method.
    fn alone(&self, s: &[f32], steps: usize) -> Option<Vec<f32>> {
        if sparse(s) {
            return Some(vec![demand(s); steps]);
        }
        let season = self.reads.season;
        let season = if s.len() < 2 * season { 0 } else { season };
        smooth(s, season, steps)
    }

    /// Scores the ways to forecast on each series' last back steps, having
    /// learned from the rest: the mean error of the better one of each, and
    /// which series did better on their own.
    ///
    /// A series sold at few steps is not judged by its mean error, which a
    /// forecast of 0 wins, though it plans no stock.
    fn judge(&self, whole: &[Vec<f32>], back: usize, w: &dyn Watch) -> Result<(f64, Vec<bool>)> {
        let mut alone = vec![false; whole.len()];
        if back == 0 {
            return Ok((0.0, alone));
        }
        // Trees that can't be scored don't stop the table being learned.
        let trees = self.trees(whole, back, w).unwrap_or_default();
        let by_trees = self.by_trees(trees.as_ref(), whole, back, back)?;
        let mut all = Off::default();
        for ((s, forecast), alone) in whole.iter().zip(by_trees).zip(&mut alone) {
            go_on(w)?;
            let short = before(s, back);
            let held = s.get(short.len()..).unwrap_or_default();
            let theirs = Off::of(&forecast.unwrap_or_default(), held);
            let own = self.alone(short, held.len());
            let own = Off::of(&own.unwrap_or_default(), held);
            *alone = own.n > 0 && (theirs.n == 0 || own.mean() < theirs.mean() || sparse(short));
            let best = if *alone { own } else { theirs };
            all = Off {
                sum: all.sum + best.sum,
                n: all.n + best.n,
            };
        }
        Ok((if all.n > 0 { all.mean() } else { 0.0 }, alone))
    }

    /// What the trees forecast for each series long enough, from all but
    /// its last back steps.
    fn by_trees(
        &self,
        trees: Option<&Lags>,
        whole: &[Vec<f32>],
        back: usize,
        steps: usize,
    ) -> Result<Vec<Option<Vec<f32>>>> {
        let mut out = vec![None; whole.len()];
        let Some(trees) = trees else {
            return Ok(out);
        };
        let (at, long): (Vec<usize>, Vec<_>) = whole
            .iter()
            .enumerate()
            .map(|(i, s)| (i, (before(s, back), self.inputs(s.len()))))
            .filter(|(_, (s, _))| s.len() >= self.reads.fewest())
            .unzip();
        for (i, f) in at.into_iter().zip(trees.ahead(&long, steps)?) {
            if let Some(o) = out.get_mut(i) {
                *o = Some(f);
            }
        }
        Ok(out)
    }

    /// The values to come of every series: on its own for those that did
    /// better so or are too short for the trees, and by the trees for the
    /// others. None for a series too short for either.
    fn ahead(
        &self,
        whole: &[Vec<f32>],
        alone: &[bool],
        w: &dyn Watch,
    ) -> Result<Vec<Option<Vec<f32>>>> {
        let trees = self.trees(whole, 0, w)?;
        go_on(w)?;
        let by_trees = self.by_trees(trees.as_ref(), whole, 0, self.horizon)?;
        let mut out = Vec::with_capacity(whole.len());
        for ((s, trees), alone) in whole.iter().zip(by_trees).zip(alone) {
            go_on(w)?;
            let own = if *alone || trees.is_none() || sparse(s) {
                self.alone(s, self.horizon)
            } else {
                None
            };
            out.push(own.or(trees));
        }
        Ok(out)
    }
}

/// A series without its last back steps.
fn before(s: &[f32], back: usize) -> &[f32] {
    s.get(..s.len().saturating_sub(back)).unwrap_or_default()
}

/// What a table says over time: its columns, its series, and how far apart
/// their steps are when it says when.
fn past(c: &Cells) -> Result<(Columns, Histories, Option<Cadence>)> {
    let Some(value) = c.find(&c.target) else {
        return no_column(&c.target);
    };
    if !numbers(&c.column(value)) {
        return table_error(format!(
            "the {} column needs a number in every row to forecast",
            go_quote(&c.target)
        ));
    }
    let at = Columns::of(c, value);
    let times = at.times(c);
    let cadence = at.when.map(|_| Cadence::of(&times));
    let history = match cadence {
        Some(cadence) => Histories::read(c, &at, &times, cadence)?,
        None => Histories::in_order(c, value),
    };
    Ok((at, history, cadence))
}

/// What [`forecast`] makes of a table: a row of the latest values for every
/// step that has one, beside the series, which have a place for every step
/// from their first on, and what is known of the days off of each.
fn makes(c: &Cells) -> Makes {
    let Ok((_, history, cadence)) = past(c) else {
        return Makes::default();
    };
    let longest = history.longest();
    let reads = reads(c, longest, cadence);
    let known = history.series.iter().flatten().filter(|v| !v.is_nan());
    let days_off = if reads.inputs { INPUTS * longest } else { 0 };
    Makes {
        rows: known.count(),
        width: reads.width(),
        beside: history.steps() + days_off,
        ..Makes::default()
    }
}

/// Learns the values to come.
fn forecast(c: &Cells, w: &dyn Watch) -> Result<Learned> {
    let (at, history, cadence) = past(c)?;
    let longest = history.longest();
    let fewest = cadence.map_or(FEWEST, Cadence::fewest);
    if longest < fewest {
        return table_error(format!(
            "a forecast needs at least {fewest} steps of history; the longest series has {longest}"
        ));
    }
    go_on(w)?;
    let stage = |at| Stage {
        of: 2,
        at,
        whole: w,
    };
    let f = Forecaster::new(c, &history, cadence);
    let back = f.horizon.min(longest / 5);
    let (mae, alone) = f.judge(&history.series, back, &stage(0))?;
    w.progress(1, 2);
    let ahead = f.ahead(&history.series, &alone, &stage(1))?;
    if ahead.iter().all(Option::is_none) {
        return table_error("each series needs at least 3 steps of history");
    }
    let steps = f.horizon;
    let mut table = Vec::with_capacity((ahead.len() + 1) * steps);
    let mut total = vec![0f32; steps];
    for values in ahead {
        let values = values.unwrap_or_else(|| vec![0.0; steps]);
        total.iter_mut().zip(&values).for_each(|(t, v)| *t += v);
        table.extend(values);
    }
    let mut columns = Vec::new();
    if let Some(j) = at.series {
        // A series it hasn't seen, or none named, gets the total.
        table.extend(total);
        columns.push(Column {
            name: c.header.get(j).cloned().unwrap_or_default(),
            kind: KEY.into(),
            values: history.names,
            ..Column::default()
        });
    }
    columns.push(Column {
        name: format!("{} ahead", cadence.map_or("steps", Cadence::name)),
        kind: NUMBER.into(),
        fill: 1.0,
        ..Column::default()
    });
    let shape = Shape {
        rows: table.len() / steps,
        steps,
        keyed: at.series.is_some(),
    };
    let mut model = Tensors::new();
    model.put_floats("Table", &[table.len(), 1], &table);
    w.progress(2, 2);
    Ok(Learned {
        model: model.with_shape(serde_json::to_string(&shape)?),
        columns,
        labels: vec![c.target.clone()],
        mae,
        ..Learned::default()
    })
}

pub static FORECASTER: Learner = Learner {
    how: How::Cells(ByCells {
        learn: forecast,
        makes,
        keeps: latest,
    }),
    build: open,
    merge: None,
    holds_back: false,
};

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::learner::{DayOff, Unwatched};
    use mimir_data::gotime::from_unix;

    fn table(header: &[&str], rows: Vec<Vec<String>>, target: &str) -> Cells {
        Cells {
            header: header.iter().map(|h| (*h).to_owned()).collect(),
            rows: rows.into_iter().collect(),
            target: target.to_owned(),
            ..Cells::default()
        }
    }

    fn ask(l: &Learned, rows: &[f32]) -> Vec<f32> {
        let m = open(l.model.shape().unwrap(), &l.model).unwrap();
        m.ask(rows).unwrap()
    }

    #[test]
    fn forecasts_rows_without_dates() {
        let wave = |t: usize| 50.0 + 10.0 * (t % 5) as f32;
        let rows = (0..60).map(|t| vec![wave(t).to_string()]).collect();
        let l = forecast(&table(&["sold"], rows, "sold"), &Unwatched).unwrap();
        assert_eq!(l.columns.len(), 1);
        assert_eq!(l.columns[0].name, "steps ahead");
        let next = ask(&l, &[1.0, 2.0, f32::NAN, 99.0]);
        assert!((next[0] - wave(60)).abs() < 4.0, "{next:?}");
        assert!((next[1] - wave(61)).abs() < 4.0, "{next:?}");
        // Nothing said is the next step, and too far is the last.
        assert_eq!(next[2], next[0]);
        assert_eq!(next[3], ask(&l, &[30.0])[0]);
    }

    #[test]
    fn a_day_off_shows_in_the_forecast() {
        // Closed on the 5th, 15th and 25th day of every 30, which only the
        // days off say: 100 sold on others.
        let first = 20_000i64;
        let closed = |d: i64| d % 10 == 5;
        let rows = (0..300)
            .map(|d| {
                let day = from_unix((first + d) * 86_400, 0).date_only();
                let sold = if closed(d) { "0" } else { "100" };
                vec![day, sold.to_owned()]
            })
            .collect();
        let mut c = table(&["day", "sold"], rows, "sold");
        // Moved to an odd place for the days to come.
        c.days_off = (0..300)
            .filter(|d| closed(*d))
            .chain([303, 312])
            .map(|d| DayOff {
                first: first + d,
                last: first + d,
                name: "closed".into(),
            })
            .collect();
        let l = forecast(&c, &Unwatched).unwrap();
        assert_eq!(l.columns[0].name, "days ahead");
        let next = ask(&l, &[3.0, 4.0, 5.0, 13.0]);
        assert!(next[1] < 40.0 && next[3] < 40.0, "{next:?}");
        assert!(next[0] > 60.0 && next[2] > 60.0, "{next:?}");
    }

    /// Forecasts by quarter, fewer than the dozen steps shorter ones need,
    /// stay near the values taught.
    #[test]
    fn forecasts_by_quarter() {
        for years in [3, 4, 6, 10] {
            let mut rows = Vec::new();
            for (y, q) in (0..years).flat_map(|y| (0..4).map(move |q| (y, q))) {
                for (k, who) in ["andi", "budi", "citra"].into_iter().enumerate() {
                    let sold = 1000 + 200 * q + 50 * y + 100 * k + (y * 7 + q * 3 + k) % 5 * 10;
                    let day = format!("{}-{:02}-01", 2015 + y, q * 3 + 1);
                    rows.push(vec![day, who.to_owned(), sold.to_string()]);
                }
            }
            let c = table(&["quarter", "salesman", "sales"], rows, "sales");
            let l = forecast(&c, &Unwatched).unwrap();
            assert_eq!(l.columns.len(), 2);
            assert_eq!(l.columns[1].name, "quarters ahead");
            for who in 0..3 {
                let asked: Vec<f32> = (1..=8).flat_map(|step| [who as f32, step as f32]).collect();
                let next = ask(&l, &asked);
                assert!(
                    next.iter().all(|v| (500.0..3000.0).contains(v)),
                    "{years} years: {next:?}"
                );
            }
        }
    }

    #[test]
    fn says_what_a_table_lacks() {
        let why = |c: &Cells| forecast(c, &Unwatched).unwrap_err().to_string();
        let few = (0..5).map(|t| vec![t.to_string()]).collect();
        assert_eq!(
            why(&table(&["sold"], few, "sold")),
            "this table doesn't fit: a forecast needs at least 12 steps of history; the longest series has 5"
        );
        let words = vec![vec!["many".to_owned()]];
        assert_eq!(
            why(&table(&["sold"], words, "sold")),
            "this table doesn't fit: the \"sold\" column needs a number in every row to forecast"
        );
    }
}
