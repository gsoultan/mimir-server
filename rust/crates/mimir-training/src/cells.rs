// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Teaching the kinds that read a table's cells themselves, such as forecasts,
//! groups and suggestions.

use std::time::Instant;

use mimir_arch::learner::DayOff as Days;
use mimir_arch::{ByCells, Cells, Learned, Spec};
use mimir_data::csv;
use mimir_data::gotime::{days_from_civil, days_in};
use mimir_data::grid::Grid;
use mimir_data::schema;
use mimir_data::table::{MAX_ROWS, MIN_ROWS};
use mimir_os::cpus;

use crate::error::{Error, Result};
use crate::load::Source;
use crate::narrow::Narrow;
use crate::report::Report;
use crate::settings::{DatasetKind, DayOff, Epoch, Settings};
use crate::task::{go_on, millis, Follow, Outcome, Task, Ticks};

/// Fits a kind that reads a table's cells.
pub(crate) fn learn(t: &Task<'_>, by: &ByCells, follow: &dyn Follow) -> Result<Outcome> {
    if t.source.kind != DatasetKind::Table {
        return Err(Error::Table(format!(
            "{} learns from a table; upload a CSV",
            t.arch.title
        )));
    }
    let c = cells_of(t.source, &t.settings)?;
    let start = Instant::now();
    follow.progress(0, 0, 1, &[]);
    let (c, left) = narrowed(t, by, c, follow)?;
    let got = (by.learn)(&c, &Ticks::new(follow)).map_err(|e| match e {
        mimir_arch::Error::Stopped => Error::Stopped,
        e if left == 0 => Error::Table(e.to_string()),
        // It may be right of the rows that were kept, and not of the table.
        e => Error::Table(format!(
            "{e}. There was memory for only {} of its {} rows: leave out columns the model doesn't need, or teach it on a connected worker with more memory",
            c.rows.len(),
            c.rows.len() + left
        )),
    })?;
    drop(c);
    let history = vec![Epoch {
        epoch: 1,
        millis: millis(start),
        accuracy: got.accuracy,
        mae: got.mae,
        ..Epoch::default()
    }];
    follow.progress(1, 0, 1, &history);
    let weights = got
        .model
        .write()
        .map_err(|e| Error::from(e).during("couldn't save the model"))?;
    let mut report = report_of(&got, weights.len());
    if left > 0 {
        report.get_or_insert_default().left = left;
    }
    let mut columns = got.columns;
    for c in &mut columns {
        if let Some(was) = t.source.columns.iter().find(|was| was.name == c.name) {
            c.reads.clone_from(&was.reads);
        }
    }
    let features = schema::features(&columns);
    Ok(Outcome {
        weights,
        history,
        spec: Spec {
            input_shape: vec![features.len()],
            labels: got.labels,
            ..Spec::default()
        },
        features,
        columns,
        fresh: false,
        report,
        devices: 0,
    })
}

/// The cells of a source for a run with these settings.
pub(crate) fn cells_of(src: &Source, s: &Settings) -> Result<Cells> {
    Ok(Cells {
        also: s.also_columns(),
        groups: s.groups,
        days_off: days_off(&s.days_off),
        ..read_cells(src)?
    })
}

/// The cells a run learns from, and how many rows it leaves out because there
/// is no memory for them.
fn narrowed(
    t: &Task<'_>,
    by: &ByCells,
    mut c: Cells,
    follow: &dyn Follow,
) -> Result<(Cells, usize)> {
    let budget = t.settings.budget;
    if budget <= 0 {
        return Ok((c, 0));
    }
    let kept = Narrow::new(t.arch, by, &c).rows(budget, cpus::count(), || go_on(follow))?;
    c.room = kept.plan.room(budget);
    let all = c.rows.len();
    if let Some(rows) = kept.rows {
        // The others give their memory back.
        c.rows = rows.alone();
    }
    let left = all - c.rows.len();
    Ok((c, left))
}

/// The report of a kind that says itself how it came out, such as how the
/// groups look or what a plan would bring. The others have none.
fn report_of(got: &Learned, size: usize) -> Option<Report> {
    if got.report.is_empty() {
        return None;
    }
    let mut r = Report::default();
    if let Some(groups) = got.report.get("groups") {
        // A grouping has no answers to score; its report says how the
        // groups came out, for the run's pictures.
        r.kind = "groups".into();
        r.on_training = true;
        let rows = groups.get("rows").and_then(serde_json::Value::as_u64);
        r.examples = rows.and_then(|n| usize::try_from(n).ok()).unwrap_or(0);
    }
    r = r.with_parts(&got.report);
    r.size_bytes = i64::try_from(size).unwrap_or(i64::MAX);
    Some(r)
}

/// Reads a source's table as text.
pub(crate) fn read_cells(src: &Source) -> Result<Cells> {
    let mut r = csv::Reader::new(&src.file);
    r.trim_leading_space = true;
    r.fields_per_record = 0;
    let csv::Read::Record(header) = r.read() else {
        return Err(Error::table("the first row must name the columns"));
    };
    let header: Vec<String> = header
        .iter()
        .map(|h| h.strip_prefix('\u{feff}').unwrap_or(h).trim().to_owned())
        .collect();
    let mut rows = Grid::with_room_for(&r);
    let mut row = csv::Record::default();
    for line in 2.. {
        match r.read_into(&mut row) {
            csv::Step::End => break,
            csv::Step::Broken(e) => return Err(Error::Table(format!("line {line}: {e}"))),
            csv::Step::Record if rows.len() == MAX_ROWS => {
                return Err(Error::Table(format!("at most {MAX_ROWS} rows")));
            }
            csv::Step::Record => rows
                .push(row.fields().iter().map(String::as_str))
                .ok_or_else(|| Error::table("it is over 4 GB"))?,
        }
    }
    if rows.len() < MIN_ROWS {
        return Err(Error::Table(format!(
            "at least {MIN_ROWS} rows are needed to learn anything"
        )));
    }
    let last = || header.last().cloned().unwrap_or_default();
    Ok(Cells {
        target: if src.target.is_empty() {
            last()
        } else {
            src.target.clone()
        },
        kinds: src.hints(),
        header,
        rows: rows.into(),
        ..Cells::default()
    })
}

/// A run's days off for a kind that learns around them. A bad date is left
/// out, as it was checked when the run was made.
fn days_off(all: &[DayOff]) -> Vec<Days> {
    all.iter()
        .filter_map(|d| {
            let first = day(&d.date)?;
            let last = day(&d.end).filter(|&e| e >= first).unwrap_or(first);
            Some(Days {
                first,
                last,
                name: d.name.clone(),
            })
        })
        .collect()
}

/// A date like 2026-12-31 as days since 1970.
fn day(v: &str) -> Option<i64> {
    let b = v.as_bytes();
    let dashes = b.get(4) == Some(&b'-') && b.get(7) == Some(&b'-');
    let digits = b.iter().filter(|b| b.is_ascii_digit()).count();
    if b.len() != 10 || !dashes || digits != 8 {
        return None;
    }
    let (y, m, d) = (v.get(..4)?, v.get(5..7)?, v.get(8..)?);
    let (y, m, d): (i64, u32, u32) = (y.parse().ok()?, m.parse().ok()?, d.parse().ok()?);
    ((1..=12).contains(&m) && (1..=days_in(m, y)).contains(&d)).then(|| days_from_civil(y, m, d))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn days_off_that_make_no_sense_are_left_out() {
        let of = |date: &str, end: &str| DayOff {
            date: date.into(),
            end: end.into(),
            name: "x".into(),
        };
        let all = days_off(&[
            of("1970-01-02", ""),
            of("1970-01-05", "1970-01-07"),
            of("1970-01-05", "1970-01-01"),
            of("2026-02-30", ""),
            of("+026-02-03", ""),
        ]);
        let days: Vec<_> = all.iter().map(|d| (d.first, d.last)).collect();
        assert_eq!(days, [(1, 1), (4, 6), (4, 4)]);
    }

    #[test]
    fn cells_are_read_as_written() {
        let table = |rows: usize| Source {
            kind: DatasetKind::Table,
            file: format!("\u{feff}who, what\n{}", "a, b\n".repeat(rows)).into(),
            ..Source::default()
        };
        let c = read_cells(&table(12)).unwrap();
        assert_eq!((c.header[0].as_str(), c.target.as_str()), ("who", "what"));
        let row = c.rows.get(0).unwrap();
        assert_eq!((c.rows.len(), row.get(1)), (12, Some("b")));
        let why = |s: &Source| read_cells(s).unwrap_err().to_string();
        assert!(why(&table(3)).ends_with("at least 10 rows are needed to learn anything"));
        let mut broken = table(12);
        broken.file = [&*broken.file, b"a\n"].concat().into();
        assert!(why(&broken).contains("line 14:"), "{}", why(&broken));
    }
}
