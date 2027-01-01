// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Unusual days: how unusual a value measured over time is on its day.
//!
//! It learns how the value usually goes, by series, and says how far one
//! is from the usual value of a day, in the series' usual spread. The day
//! is one the table holds, or one of the steps after it.

use std::collections::HashMap;
use std::sync::Arc;

use mimir_data::gotime::{self, GoTime, Tok};
use mimir_data::schema::{Column, KEY, NUMBER};
use mimir_data::text::go_quote;
use serde::{Deserialize, Serialize};

use super::cells::{numbers, table_error};
use super::recommend::{cell, no_column};
use super::steps::{latest, row_of, Cadence, Columns, Histories, MOST_STEPS};
use crate::error::{Error, Result};
use crate::learner::{go_on, ByCells, Cells, How, Learned, Learner, Makes, Watch};
use crate::module::{questions, Module};
use crate::tensors::Tensors;

/// The most steps a model keeps, the latest ones; an older day reads as
/// unknown.
const MOST_DAYS: usize = 3000;
/// The fewest steps of history that say what is usual.
const FEWEST: usize = 14;
/// How many spreads from the usual value a step is before it counts as
/// unusual: its score is then about 0.6.
const UNUSUAL_AT: f32 = 2.9;

/// The shape of a model of usual values, as the file notes it.
#[derive(Clone, Copy, Serialize, Deserialize)]
struct Shape {
    #[serde(rename = "Rows")]
    rows: usize,
    #[serde(rename = "Days")]
    days: usize,
    /// Whether a question leads with the place of its series.
    #[serde(rename = "Keyed")]
    keyed: bool,
}

/// Scores how unusual a value is on a day: from 0 to 1, with the usual
/// value, and the low and high ends of the usual range.
struct Unusual {
    shape: Shape,
    /// The usual value of each day, series after series.
    expected: Vec<f32>,
    /// Each series' spread about it.
    spread: Vec<f32>,
}

impl Module for Unusual {
    fn width(&self) -> usize {
        2 + usize::from(self.shape.keyed)
    }

    fn answers(&self) -> usize {
        4
    }

    fn run(&self, rows: &[f32], out: &mut [f32]) -> Result<()> {
        questions(self.width(), rows)?;
        let s = &self.shape;
        let answers = out.as_chunks_mut::<4>().0;
        for (q, out) in rows.chunks_exact(self.width()).zip(answers) {
            let (row, day, value) = match *q {
                [series, day, value] => (row_of(series, s.rows), day, value),
                [day, value] => (0, day, value),
                _ => continue,
            };
            let at = row * s.days + row_of(day, s.days);
            let usual = self.expected.get(at).copied().unwrap_or_default();
            let spread = self.spread.get(row).copied().unwrap_or(1.0);
            let z = (value - usual) / spread / 3.0;
            let band = spread * UNUSUAL_AT;
            *out = [1.0 - (-z * z).exp(), usual, usual - band, usual + band];
        }
        Ok(())
    }
}

fn open(shape: &str, t: &Tensors) -> Result<Arc<dyn Module>> {
    let shape: Shape = serde_json::from_str(shape)
        .map_err(|e| Error::Weights(format!("an unusual-days model's shape: {e}")))?;
    let size = shape.rows.checked_mul(shape.days).filter(|n| *n > 0);
    let Some(size) = size else {
        return Err(Error::Weights(
            "a model of the usual days of nothing".into(),
        ));
    };
    Ok(Arc::new(Unusual {
        shape,
        expected: t.floats_of("Expected", size)?,
        spread: t.floats_of("Spread", shape.rows)?,
    }))
}

/// The median of the numbers in v that aren't NaN, if there are any. It
/// takes those that are out and reorders the rest.
fn median(v: &mut Vec<f64>) -> Option<f64> {
    v.retain(|x| !x.is_nan());
    v.sort_unstable_by(f64::total_cmp);
    let mid = v.len() / 2;
    let high = *v.get(mid)?;
    if v.len() % 2 == 1 {
        return Some(high);
    }
    Some((v.get(mid.checked_sub(1)?)? + high) / 2.0)
}

/// What is usual for a series.
struct Usual {
    /// The value usual at each of its steps; NaN where nothing says.
    expected: Vec<f64>,
    spread: f64,
    /// Its level at the end, and how each place in the season usually sits
    /// above or below that.
    level: f64,
    season: Vec<f64>,
    /// Its median value.
    typical: f64,
}

impl Usual {
    /// Works out the value usual at each step of s: the median of the
    /// steps around it, leaving it out, plus how its place in the season
    /// usually sits above or below that.
    fn of(s: &[f32], season: usize) -> Usual {
        let mut some = Vec::new();
        let w = season.max(3);
        let mut around = |t: usize, until: usize| {
            some.clear();
            let steps = s.iter().enumerate().skip(t.saturating_sub(w));
            let near = steps.take_while(|(k, _)| *k < until);
            some.extend(near.filter(|(k, _)| *k != t).map(|(_, v)| f64::from(*v)));
            median(&mut some).unwrap_or(f64::NAN)
        };
        let levels: Vec<f64> = (0..s.len()).map(|t| around(t, t + w + 1)).collect();
        let level = around(s.len(), s.len());
        let mut offsets = vec![0.0; season.max(1)];
        if season >= 2 && s.len() >= 2 * season {
            for (p, offset) in offsets.iter_mut().enumerate() {
                let same = s.iter().zip(&levels).skip(p).step_by(season);
                some.clear();
                some.extend(same.map(|(v, l)| f64::from(*v) - l));
                *offset = median(&mut some).unwrap_or(0.0);
            }
        }
        let places = offsets.iter().cycle();
        let expected: Vec<f64> = levels.iter().zip(places).map(|(l, o)| l + o).collect();
        some.clear();
        some.extend(off(s, &expected));
        let away = median(&mut some).unwrap_or(0.0);
        some.clear();
        some.extend(s.iter().map(|v| f64::from(v.abs())));
        let size = median(&mut some).unwrap_or(0.0);
        some.clear();
        some.extend(s.iter().map(|v| f64::from(*v)));
        Usual {
            expected,
            // A flat series has no spread; any change from it is unusual,
            // but not infinitely so.
            spread: (1.4826 * away).max(0.02 * size).max(1e-6),
            level,
            season: offsets,
            typical: median(&mut some).unwrap_or(0.0),
        }
    }

    /// The value usual at its step at, which may be after its last.
    fn at(&self, at: usize) -> f64 {
        let usual = match self.expected.get(at) {
            Some(v) => *v,
            None => {
                let place = at.checked_rem(self.season.len()).unwrap_or(0);
                self.level + self.season.get(place).copied().unwrap_or(0.0)
            }
        };
        if usual.is_nan() {
            self.typical
        } else {
            usual
        }
    }
}

/// How far each value of s is from the one expected, where both are known.
fn off<'a>(s: &'a [f32], expected: &'a [f64]) -> impl Iterator<Item = f64> + 'a {
    let both = s.iter().zip(expected);
    both.map(|(v, e)| (f64::from(*v) - e).abs())
        .filter(|d| !d.is_nan())
}

/// The ways a date may be written, as Go writes a layout, in the order they
/// are tried.
const LAYOUTS: [&str; 13] = [
    "2006-01-02T15:04:05Z07:00",
    "2006-01-02T15:04:05",
    "2006-01-02T15:04",
    "2006-01-02 15:04:05",
    "2006-01-02 15:04",
    "2006-01-02",
    "2006/01/02",
    "2006-01",
    "2006/01",
    "02.01.2006",
    "Jan 2006",
    "January 2006",
    "2 Jan 2006",
];

/// The pieces of a layout, the longer of two that start alike first.
const PIECES: [(&str, Tok); 10] = [
    ("2006", Tok::LongYear),
    ("Z07:00", Tok::ColonTz),
    ("January", Tok::LongMonth),
    ("Jan", Tok::Month),
    ("01", Tok::ZeroMonth),
    ("02", Tok::ZeroDay),
    ("04", Tok::ZeroMinute),
    ("05", Tok::ZeroSecond),
    ("15", Tok::Hour),
    ("2", Tok::Day),
];

/// Reads a layout.
fn pieces(layout: &'static str) -> Vec<Tok> {
    let mut out = Vec::new();
    let mut rest = layout;
    while let Some(c) = rest.chars().next() {
        let piece = PIECES
            .iter()
            .find_map(|(p, tok)| Some((*tok, rest.strip_prefix(p)?)));
        let (tok, after) = piece.unwrap_or_else(|| {
            let (mark, after) = rest.split_at(c.len_utf8());
            (Tok::Lit(mark), after)
        });
        out.push(tok);
        rest = after;
    }
    out
}

const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

/// Writes the start of a step the way layout does.
fn write(t: &GoTime, layout: &[Tok]) -> String {
    let month = || {
        let place = usize::try_from(t.month).unwrap_or(1).saturating_sub(1);
        MONTHS.get(place).copied().unwrap_or_default()
    };
    let one = |tok: &Tok| match tok {
        Tok::Lit(s) => (*s).to_owned(),
        Tok::LongYear => format!("{:04}", t.year),
        Tok::ZeroMonth => format!("{:02}", t.month),
        Tok::Month => month().get(..3).unwrap_or_default().to_owned(),
        Tok::LongMonth => month().to_owned(),
        Tok::ZeroDay => format!("{:02}", t.day),
        Tok::Day => t.day.to_string(),
        Tok::Hour => format!("{:02}", t.hour),
        Tok::ZeroMinute => format!("{:02}", t.min),
        Tok::ZeroSecond => format!("{:02}", t.sec),
        // Steps start in UTC.
        Tok::ColonTz => "Z".to_owned(),
        _ => String::new(),
    };
    layout.iter().map(one).collect()
}

/// The days a question can name, from the slot first to the slot last: as
/// the table first writes each, or, when it doesn't, the way it writes its
/// first.
fn day_names(
    c: &Cells,
    when: usize,
    times: &[Option<GoTime>],
    cadence: Cadence,
    first: i64,
    last: i64,
) -> Vec<String> {
    let mut written: HashMap<i64, &str> = HashMap::new();
    let mut layout = None;
    for (r, t) in c.rows.iter().zip(times) {
        let Some(t) = t else { continue };
        let v = cell(r, when);
        written.entry(cadence.slot(t)).or_insert(v);
        if layout.is_none() {
            let mut all = LAYOUTS.iter().map(|l| pieces(l));
            layout = all.find(|l| gotime::parse(l, v).is_some());
        }
    }
    let layout = layout.unwrap_or_else(|| pieces("2006-01-02"));
    let name = |slot| match written.get(&slot) {
        Some(v) => (*v).to_owned(),
        None => write(&cadence.time(slot), &layout),
    };
    (first..=last).map(name).collect()
}

/// What every series usually does on the days a question can name.
struct Table {
    /// How many days, and one more for a day it doesn't know.
    days: usize,
    expected: Vec<f32>,
    spread: Vec<f32>,
    /// The mean distance of the values from the usual ones.
    mae: f64,
}

impl Table {
    fn of(h: &Histories, season: usize, days: usize, w: &dyn Watch) -> Result<Table> {
        let n = h.series.len();
        // The first day's place, counting back from the last step.
        let back = h.longest().min(MOST_DAYS);
        let mut t = Table {
            days,
            expected: Vec::with_capacity((n + 1) * days),
            spread: Vec::with_capacity(n + 1),
            mae: 0.0,
        };
        let (mut total, mut spreads) = (vec![0.0; days], Vec::new());
        let (mut sum, mut scored) = (0.0, 0usize);
        for (i, s) in h.series.iter().enumerate() {
            go_on(w)?;
            w.progress(i + 1, n);
            if s.is_empty() {
                // None of its dates could be read. See below.
                t.expected.resize(t.expected.len() + days, 0.0);
                t.spread.push(0.0);
                continue;
            }
            let u = Usual::of(s, season);
            for d in off(s, &u.expected) {
                (sum, scored) = (sum + d, scored + 1);
            }
            for (j, total) in total.iter_mut().enumerate() {
                let step = (s.len() + j).checked_sub(back);
                let usual = match step {
                    Some(at) if j + 1 < days => u.at(at),
                    // Before its first, or on no day it knows.
                    _ => u.typical,
                };
                *total += usual;
                t.expected.push(usual as f32);
            }
            t.spread.push(u.spread as f32);
            spreads.push(u.spread);
        }
        t.mae = sum / scored.max(1) as f64;
        if h.names.is_empty() {
            return Ok(t);
        }
        // A series it doesn't know, or knows no dates of, does as the
        // others do on average.
        let known = spreads.len().max(1) as f64;
        let average: Vec<f32> = total.iter().map(|v| (v / known) as f32).collect();
        let spread = median(&mut spreads).unwrap_or(1.0) as f32;
        let rows = t.expected.chunks_mut(days).zip(&mut t.spread);
        for ((row, own), _) in rows.zip(&h.series).filter(|(_, s)| s.is_empty()) {
            row.copy_from_slice(&average);
            *own = spread;
        }
        t.expected.extend(average);
        t.spread.push(spread);
        Ok(t)
    }
}

/// What a table says over time.
struct Past {
    at: Columns,
    /// The column that says when, and the time it says in each row.
    when: usize,
    times: Vec<Option<GoTime>>,
    cadence: Cadence,
    history: Histories,
}

impl Past {
    fn of(c: &Cells) -> Result<Past> {
        let Some(value) = c.find(&c.target) else {
            return no_column(&c.target);
        };
        if !numbers(&c.column(value)) {
            return table_error(format!(
                "the {} column needs a number in every row, like sign-ups or kWh",
                go_quote(&c.target)
            ));
        }
        let at = Columns::of(c, value);
        let Some(when) = at.when else {
            return table_error("no column holds dates; add one that says when each value was measured, like 2026-03-01");
        };
        let times = at.times(c);
        let cadence = Cadence::of(&times);
        let history = Histories::read(c, &at, &times, cadence)?;
        Ok(Past {
            at,
            when,
            times,
            cadence,
            history,
        })
    }

    /// How many days a question can name, and one more for a day it can't.
    fn days(&self) -> usize {
        self.history.longest().min(MOST_DAYS) + self.cadence.horizon() + 1
    }
}

/// What [`unusual`] makes of a table: the usual value of every series on each
/// day a question can name, beside the values of every step, of which the
/// longest series takes a few times as many while it is worked out.
fn makes(c: &Cells) -> Makes {
    let Ok(past) = Past::of(c) else {
        return Makes::default();
    };
    let (series, width) = (past.history.series.len() + 1, past.days());
    if series.saturating_mul(width) > MOST_STEPS {
        return Makes::default();
    }
    Makes {
        rows: series,
        width,
        beside: past.history.steps() + 8 * past.history.longest(),
        ..Makes::default()
    }
}

/// Learns what is usual, and when.
fn unusual(c: &Cells, w: &dyn Watch) -> Result<Learned> {
    let past = Past::of(c)?;
    let days = past.days();
    let Past {
        at,
        when,
        times,
        cadence,
        history,
    } = past;
    let longest = history.longest();
    if longest < FEWEST {
        return table_error(format!("at least {FEWEST} steps of history are needed to know what is usual; the longest series has {longest}"));
    }
    let season = cadence.season();
    let season = if longest < 2 * season { 0 } else { season };
    let kept = longest.min(MOST_DAYS);
    if (history.series.len() + 1).saturating_mul(days) > MOST_STEPS {
        return table_error(format!(
            "{} series of {days} {} are too many to keep; at most {MOST_STEPS} series × {}",
            history.series.len(),
            cadence.name(),
            cadence.name()
        ));
    }
    let table = Table::of(&history, season, days, w)?;
    let names = day_names(
        c,
        when,
        &times,
        cadence,
        history.last + 1 - kept as i64,
        history.last + cadence.horizon() as i64,
    );
    let shape = Shape {
        rows: table.spread.len(),
        days: table.days,
        keyed: at.series.is_some(),
    };
    let column = |j: usize, kind: &str, values| Column {
        name: c.header.get(j).cloned().unwrap_or_default(),
        kind: kind.into(),
        values,
        ..Column::default()
    };
    let mut columns = Vec::new();
    columns.extend(at.series.map(|j| column(j, KEY, history.names)));
    columns.push(column(when, KEY, names));
    columns.push(column(at.value, NUMBER, Vec::new()));
    let mut model = Tensors::new();
    model.put_floats("Expected", &[table.expected.len(), 1], &table.expected);
    model.put_floats("Spread", &[table.spread.len(), 1], &table.spread);
    Ok(Learned {
        model: model.with_shape(serde_json::to_string(&shape)?),
        columns,
        labels: vec![
            "how unusual".into(),
            format!("usual {}", c.target),
            "usual low".into(),
            "usual high".into(),
        ],
        mae: table.mae,
        ..Learned::default()
    })
}

pub static UNUSUAL_DAYS: Learner = Learner {
    how: How::Cells(ByCells {
        learn: unusual,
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
    use mimir_data::dates::parse_date;

    #[test]
    fn writes_a_date_every_way_it_reads_one() {
        let t = parse_date("2026-03-07T05:04:09").unwrap();
        for (layout, want) in LAYOUTS.iter().zip([
            "2026-03-07T05:04:09Z",
            "2026-03-07T05:04:09",
            "2026-03-07T05:04",
            "2026-03-07 05:04:09",
            "2026-03-07 05:04",
            "2026-03-07",
            "2026/03/07",
            "2026-03",
            "2026/03",
            "07.03.2026",
            "Mar 2026",
            "March 2026",
            "7 Mar 2026",
        ]) {
            let l = pieces(layout);
            assert_eq!(write(&t, &l), want);
            assert!(gotime::parse(&l, want).is_some(), "{want}");
        }
    }

    #[test]
    fn a_median_leaves_out_what_is_not_known() {
        assert_eq!(median(&mut vec![3.0, f64::NAN, 1.0, 2.0]), Some(2.0));
        assert_eq!(median(&mut vec![3.0, 1.0]), Some(2.0));
        assert_eq!(median(&mut vec![f64::NAN]), None);
    }

    #[test]
    fn a_series_without_dates_does_as_the_others() {
        let h = Histories {
            names: ["a", "b", "c"].map(String::from).to_vec(),
            series: vec![vec![1.0; 14], Vec::new(), vec![3.0; 14]],
            last: 100,
        };
        let t = Table::of(&h, 0, 20, &crate::learner::Unwatched).unwrap();
        assert_eq!((t.expected.len(), t.spread.len()), (80, 4));
        assert_eq!(t.expected[20..40], [2.0; 20]);
        assert_eq!(t.expected[60..80], [2.0; 20]);
        assert_eq!(t.spread[1], t.spread[3]);
    }

    #[test]
    fn knows_a_weekend_from_a_strange_day() {
        // Quiet weekends, and a burst in the third week.
        let mut s: Vec<f32> = (0..70)
            .map(|t| {
                if t % 7 > 4 {
                    20.0
                } else {
                    100.0 + (t % 3) as f32
                }
            })
            .collect();
        s[16] = 400.0;
        let u = Usual::of(&s, 7);
        assert!((u.at(19) - 20.0).abs() < 5.0, "a weekend: {}", u.at(19));
        assert!((u.at(16) - 100.0).abs() < 5.0, "the burst: {}", u.at(16));
        // The steps to come keep the season.
        assert!((u.at(70) - 100.0).abs() < 5.0 && (u.at(75) - 20.0).abs() < 5.0);
        assert!(u.spread < 10.0, "{}", u.spread);
    }
}
