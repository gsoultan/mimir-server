// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Values measured over time, as forecast and unusual-days read them: how
//! far apart a table's steps are, and each series' value at every one.

use mimir_data::dates::parse_date;
use mimir_data::gotime::{days_from_civil, from_unix, GoTime};
use mimir_data::schema::parse_number;

use super::cells::{dates, distinct, index, numbers, pick, table_error, yes_no};
use super::recommend::{cell, places};
use crate::error::Result;
use crate::learner::{Cells, Keeps};
use crate::sheet::Row;

const SERIES_WORDS: &[&str] = &[
    "store", "shop", "branch", "series", "product", "item", "sku", "region", "location", "site",
    "city", "country", "machine", "sensor", "device", "account", "customer", "channel", "category",
];

/// The most steps all series of a table may have together, which bounds
/// the memory they take: 200 MB. Only a mistyped year makes so many.
pub(super) const MOST_STEPS: usize = 50_000_000;

/// The moment Go reads a date it can't as: the start of year 1.
const NO_TIME: i64 = -62_135_596_800;
/// The longest gap between two moments Go can tell, in seconds.
const LONGEST_GAP: f64 = i64::MAX as f64 / 1e9;

const DAY: i64 = 86_400;

/// How many days after a Monday 1 January 1970 was, a Thursday.
const TO_MONDAY: i64 = 3;

/// The first day of a month, counted from January of year 0.
fn month_start(month: i64) -> i64 {
    let of_year = u32::try_from(month.rem_euclid(12)).unwrap_or(0) + 1;
    days_from_civil(month.div_euclid(12), of_year, 1)
}

/// How far apart the steps of a series are. Weeks go from Monday to Sunday,
/// and the longer ones by the calendar, from January on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Cadence {
    Hours,
    Days,
    Weeks,
    Months,
    Quarters,
    HalfYears,
    Years,
}

impl Cadence {
    const ALL: [Cadence; 7] = [
        Cadence::Hours,
        Cadence::Days,
        Cadence::Weeks,
        Cadence::Months,
        Cadence::Quarters,
        Cadence::HalfYears,
        Cadence::Years,
    ];

    /// The one nearest the usual gap between times.
    pub fn of(times: &[Option<GoTime>]) -> Cadence {
        let seconds = |t: &Option<GoTime>| t.as_ref().map_or((NO_TIME, 0), |t| (t.unix(), t.nsec));
        let mut at: Vec<(i64, u32)> = times.iter().map(seconds).collect();
        at.sort_unstable();
        let mut gaps: Vec<f64> = at
            .iter()
            .zip(at.iter().skip(1))
            .filter(|(a, b)| a != b)
            .map(|(a, b)| {
                let nanoseconds = f64::from(b.1) - f64::from(a.1);
                ((b.0 - a.0) as f64 + nanoseconds / 1e9).min(LONGEST_GAP) / 3600.0
            })
            .collect();
        gaps.sort_by(f64::total_cmp);
        let Some(usual) = gaps.get(gaps.len() / 2) else {
            return Cadence::Days;
        };
        let far = |c: &Cadence| (usual / c.hours()).ln().abs();
        let nearest = Cadence::ALL
            .into_iter()
            .min_by(|a, b| far(a).total_cmp(&far(b)));
        nearest.unwrap_or(Cadence::Days)
    }

    /// What its steps are called, as in "days ahead".
    pub fn name(self) -> &'static str {
        match self {
            Cadence::Hours => "hours",
            Cadence::Days => "days",
            Cadence::Weeks => "weeks",
            Cadence::Months => "months",
            Cadence::Quarters => "quarters",
            Cadence::HalfYears => "half years",
            Cadence::Years => "years",
        }
    }

    /// How many steps a cycle has, 0 when there is none.
    pub fn season(self) -> usize {
        match self {
            Cadence::Hours => 24,
            Cadence::Days => 7,
            Cadence::Weeks => 52,
            Cadence::Months => 12,
            Cadence::Quarters => 4,
            Cadence::HalfYears => 2,
            Cadence::Years => 0,
        }
    }

    /// How many steps to say something of beyond the table's last.
    pub fn horizon(self) -> usize {
        match self {
            Cadence::Hours => 48,
            Cadence::Days => 30,
            Cadence::Weeks => 13,
            Cadence::Months => 12,
            Cadence::Quarters => 8,
            Cadence::HalfYears => 4,
            Cadence::Years => 3,
        }
    }

    /// The fewest steps a series needs for a forecast. Few people have a
    /// dozen years of records.
    pub fn fewest(self) -> usize {
        match self {
            Cadence::Quarters => 8,
            Cadence::HalfYears => 6,
            Cadence::Years => 4,
            _ => 12,
        }
    }

    /// How many months a step has, by the calendar.
    fn months(self) -> Option<i64> {
        match self {
            Cadence::Hours | Cadence::Days | Cadence::Weeks => None,
            Cadence::Months => Some(1),
            Cadence::Quarters => Some(3),
            Cadence::HalfYears => Some(6),
            Cadence::Years => Some(12),
        }
    }

    fn hours(self) -> f64 {
        match self {
            Cadence::Hours => 1.0,
            Cadence::Days => 24.0,
            Cadence::Weeks => 7.0 * 24.0,
            Cadence::Months => 30.0 * 24.0,
            Cadence::Quarters => 91.0 * 24.0,
            Cadence::HalfYears => 182.0 * 24.0,
            Cadence::Years => 365.0 * 24.0,
        }
    }

    /// The number of the step t falls in, one more for each that follows.
    /// Those of months count from January of year 0, which is 1.
    pub fn slot(self, t: &GoTime) -> i64 {
        if let Some(n) = self.months() {
            return (t.year * 12 + i64::from(t.month) - 1).div_euclid(n) + 1;
        }
        let days = t.unix().div_euclid(DAY);
        match self {
            Cadence::Hours => t.unix().div_euclid(3600),
            Cadence::Weeks => (days + TO_MONDAY).div_euclid(7),
            _ => days,
        }
    }

    /// The calendar days a slot covers: the first, as days from 1 January
    /// 1970, and how many.
    pub fn days(self, slot: i64) -> (i64, i64) {
        if let Some(n) = self.months() {
            let first = month_start((slot - 1) * n);
            return (first, month_start(slot * n) - first);
        }
        match self {
            Cadence::Hours => (slot.div_euclid(24), 1),
            Cadence::Weeks => (slot * 7 - TO_MONDAY, 7),
            _ => (slot, 1),
        }
    }

    /// When a slot starts.
    pub fn time(self, slot: i64) -> GoTime {
        match self {
            Cadence::Hours => from_unix(slot * 3600, 0),
            _ => from_unix(self.days(slot).0 * DAY, 0),
        }
    }
}

/// Which columns of a table say what was measured, when, and of what.
pub(super) struct Columns {
    pub value: usize,
    /// The first other column of dates.
    pub when: Option<usize>,
    /// The column that says which series a row is of, when dates repeat.
    pub series: Option<usize>,
}

impl Columns {
    pub fn of(c: &Cells, value: usize) -> Columns {
        let others: Vec<usize> = (0..c.header.len()).filter(|&j| j != value).collect();
        let when = others.iter().copied().find(|&j| dates(&c.column(j)));
        let repeat = |j: usize| distinct(&c.column(j)) < c.rows.len() * 95 / 100;
        let series = when.filter(|&j| repeat(j)).and_then(|when| {
            let mut could = others;
            could.retain(|&j| {
                let cells = c.column(j);
                j != when && !numbers(&cells) && !yes_no(&cells)
            });
            pick(&c.header, &could, SERIES_WORDS).or(could.first().copied())
        });
        Columns {
            value,
            when,
            series,
        }
    }

    /// When each row is of; empty without a column of dates.
    pub fn times(&self, c: &Cells) -> Vec<Option<GoTime>> {
        let of = |j| c.rows.iter().map(|r| parse_date(cell(r, j))).collect();
        self.when.map(of).unwrap_or_default()
    }
}

/// The latest rows of a table, every series' of the same step together; the
/// last ones when no column says when. Those whose date can't be read, which
/// say nothing, go first.
pub(super) fn latest(c: &Cells) -> Keeps {
    let at = c.find(&c.target).map(|value| Columns::of(c, value));
    let Some(at) = at.filter(|at| at.when.is_some()) else {
        return Keeps::Latest((0..).take(c.rows.len()).collect());
    };
    let times = at.times(c);
    let cadence = Cadence::of(&times);
    let step = |t: &Option<GoTime>| t.as_ref().map_or(i64::MIN, |t| cadence.slot(t));
    Keeps::Latest(times.iter().map(step).collect())
}

/// The values of a table's series at every step, from each one's first to
/// the table's last.
pub(super) struct Histories {
    /// What the series are called, in order; empty when there is one that
    /// has no name.
    pub names: Vec<String>,
    /// Each one's values, NaN at a step without any. All end at the same
    /// step.
    pub series: Vec<Vec<f32>>,
    /// The slot of the last step.
    pub last: i64,
}

/// Numbers past this are slips of the hand, and would add up to more than a
/// 32-bit float holds: they count as left out.
const TOO_MUCH: f64 = 1e30;

/// The number a row has in column j.
fn amount(r: Row<'_>, j: usize) -> Option<f64> {
    parse_number(r.get(j)?).filter(|v| v.abs() < TOO_MUCH)
}

impl Histories {
    /// The rows as they come, for a table without dates.
    pub fn in_order(c: &Cells, value: usize) -> Histories {
        let of = |r| amount(r, value).map_or(f32::NAN, |v| v as f32);
        let values = c.rows.iter().map(of);
        Histories {
            names: Vec::new(),
            series: vec![values.collect()],
            last: 0,
        }
    }

    /// Reads them from the rows of c, those of the same step added up.
    pub fn read(
        c: &Cells,
        at: &Columns,
        times: &[Option<GoTime>],
        cadence: Cadence,
    ) -> Result<Histories> {
        let mut names = at.series.map_or(Vec::new(), |j| index(&c.column(j)));
        names.sort_unstable();
        let place = places(&names);
        // Which series each row is of, and at which slot.
        let of = |r| {
            at.series
                .map_or(Some(0), |j| place.get(cell(r, j)).copied())
        };
        let rows: Vec<(usize, i64, Option<f64>)> = c
            .rows
            .iter()
            .zip(times)
            .filter_map(|(r, t)| Some((of(r)?, cadence.slot(t.as_ref()?), amount(r, at.value))))
            .collect();
        let last = rows.iter().map(|(_, slot, _)| *slot).max().unwrap_or(0);
        let mut first: Vec<Option<i64>> = vec![None; names.len().max(1)];
        for &(k, slot, _) in &rows {
            if let Some(f) = first.get_mut(k) {
                *f = Some(f.map_or(slot, |f| f.min(slot)));
            }
        }
        let steps =
            |f: &Option<i64>| f.map_or(0, |f| usize::try_from(last - f + 1).unwrap_or(usize::MAX));
        let total = first.iter().map(steps).fold(0, usize::saturating_add);
        if total > MOST_STEPS {
            return table_error(format!(
                "its dates run over {total} {}, more than the {MOST_STEPS} there can be; look for a mistyped year",
                cadence.name()
            ));
        }
        let mut series: Vec<Vec<f32>> = first.iter().map(|f| vec![f32::NAN; steps(f)]).collect();
        for (k, slot, value) in rows {
            let from = first.get(k).copied().flatten().unwrap_or(slot);
            let step = usize::try_from(slot - from).unwrap_or(usize::MAX);
            let to = series.get_mut(k).and_then(|s| s.get_mut(step));
            if let (Some(to), Some(v)) = (to, value) {
                *to = if to.is_nan() {
                    v as f32
                } else {
                    *to + v as f32
                };
            }
        }
        Ok(Histories {
            names,
            series,
            last,
        })
    }

    /// How many steps the longest series has.
    pub fn longest(&self) -> usize {
        self.series.iter().map(Vec::len).max().unwrap_or(0)
    }

    /// How many steps all of them have.
    pub fn steps(&self) -> usize {
        self.series.iter().map(Vec::len).sum()
    }
}

/// Which row of a table of answers a question's first number names, of
/// rows, the last for one it doesn't know.
pub(super) fn row_of(v: f32, rows: usize) -> usize {
    let last = rows.saturating_sub(1);
    if v.is_nan() {
        last
    } else {
        (v.max(0.0) as usize).min(last)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn time(v: &str) -> GoTime {
        parse_date(v).unwrap()
    }

    #[test]
    fn finds_how_far_apart_steps_are() {
        let of = |v: &[&str]| Cadence::of(&v.iter().map(|v| parse_date(v)).collect::<Vec<_>>());
        assert_eq!(
            of(&["2026-01-03", "2026-01-01", "2026-01-02"]),
            Cadence::Days
        );
        assert_eq!(
            of(&["2026-01-01", "2026-02-01", "2026-03-01"]),
            Cadence::Months
        );
        assert_eq!(
            of(&["2026-01-05", "2026-01-12", "2026-01-19"]),
            Cadence::Weeks
        );
        assert_eq!(
            of(&["2026-01-05 10:00", "2026-01-05 11:00"]),
            Cadence::Hours
        );
        // Nothing to go by, and one that can't be read among those that can.
        assert_eq!(of(&["2026-01-05"]), Cadence::Days);
        assert_eq!(
            of(&["?", "2026-01-01", "2026-02-01", "2026-03-01"]),
            Cadence::Months
        );
    }

    #[test]
    fn finds_quarters_half_years_and_years() {
        for (months, want) in [
            (1, Cadence::Months),
            (3, Cadence::Quarters),
            (6, Cadence::HalfYears),
            (12, Cadence::Years),
        ] {
            let start = 2015 * 12;
            let times: Vec<_> = (0..10)
                .map(|i| Some(from_unix(month_start(start + i * months) * DAY, 0)))
                .collect();
            assert_eq!(Cadence::of(&times), want, "{months} months apart");
        }
    }

    /// Weeks from Monday, and months, quarters, half years and years by the
    /// calendar, before 1970 too.
    #[test]
    fn steps_follow_the_calendar() {
        for (cadence, on, first, n) in [
            (Cadence::Weeks, "2026-12-29", "2026-12-28", 7), // a Tuesday
            (Cadence::Weeks, "2026-12-28", "2026-12-28", 7), // a Monday
            (Cadence::Weeks, "2027-01-03", "2026-12-28", 7), // a Sunday
            (Cadence::Weeks, "1970-01-01", "1969-12-29", 7),
            (Cadence::Weeks, "1969-12-28", "1969-12-22", 7),
            (Cadence::Months, "2028-02-29", "2028-02-01", 29),
            (Cadence::Quarters, "2026-12-31", "2026-10-01", 92),
            (Cadence::Quarters, "2026-02-15", "2026-01-01", 90),
            (Cadence::HalfYears, "2026-06-30", "2026-01-01", 181),
            (Cadence::HalfYears, "2026-07-01", "2026-07-01", 184),
            (Cadence::Years, "2028-07-01", "2028-01-01", 366),
            (Cadence::Years, "1969-05-01", "1969-01-01", 365),
        ] {
            let slot = cadence.slot(&time(on));
            let what = format!("{cadence:?} of {on}");
            let start = time(first).unix() / DAY;
            assert_eq!(cadence.days(slot), (start, n), "{what}");
            assert_eq!(cadence.time(slot).date_only(), first, "{what}");
            let next = from_unix((start + n) * DAY, 0);
            assert_eq!(cadence.slot(&next), slot + 1, "{what}");
        }
    }

    #[test]
    fn a_slot_knows_its_days() {
        let months = Cadence::Months;
        let slot = months.slot(&time("2026-02-14"));
        assert_eq!(months.days(slot), (time("2026-02-01").unix() / DAY, 28));
        assert_eq!(months.time(slot).date_only(), "2026-02-01");
        let december = months.slot(&time("2025-12-14"));
        assert_eq!((december + 2, months.days(december).1), (slot, 31));
        let hours = Cadence::Hours;
        let slot = hours.slot(&time("2026-12-20 15:00"));
        assert_eq!(hours.days(slot), (time("2026-12-20").unix() / DAY, 1));
        assert_eq!(hours.time(slot).clock(), "15:00:00");
    }

    #[test]
    fn adds_up_a_step_and_marks_gaps() {
        let rows = [
            ["2026-01-01", "a", "1"],
            ["2026-01-01", "a", "2"],
            ["2026-01-03", "a", "4"],
            ["2026-01-03", "b", "x"],
            ["2026-01-04", "b", "5"],
            ["never", "b", "7"],
        ];
        let c = Cells {
            header: ["day", "shop", "sold"].map(String::from).to_vec(),
            rows: rows.into_iter().collect(),
            ..Cells::default()
        };
        let at = Columns {
            value: 2,
            when: Some(0),
            series: Some(1),
        };
        let h = Histories::read(&c, &at, &at.times(&c), Cadence::Days).unwrap();
        assert_eq!(h.names, ["a", "b"]);
        assert_eq!(h.last, time("2026-01-04").unix() / DAY);
        let same = |s: &[f32], want: &[f32]| {
            s.len() == want.len()
                && s.iter()
                    .zip(want)
                    .all(|(a, b)| a == b || a.is_nan() && b.is_nan())
        };
        let gap = f32::NAN;
        assert!(same(&h.series[0], &[3.0, gap, 4.0, gap]), "{:?}", h.series);
        assert!(same(&h.series[1], &[gap, 5.0]), "{:?}", h.series);
    }

    #[test]
    fn refuses_more_steps_than_fit_in_memory() {
        // Hours from year 1 on, for a few series.
        let mut rows = Vec::new();
        for shop in ["a", "b", "c"] {
            for day in ["0001-01-01 00:00", "2026-01-01 00:00", "2026-01-01 01:00"] {
                rows.push([day, shop, "1"]);
            }
        }
        let c = Cells {
            header: ["at", "shop", "sold"].map(String::from).to_vec(),
            rows: rows.into_iter().collect(),
            ..Cells::default()
        };
        let at = Columns {
            value: 2,
            when: Some(0),
            series: Some(1),
        };
        let times = at.times(&c);
        assert!(times.iter().all(Option::is_some));
        assert!(Histories::read(&c, &at, &times, Cadence::Hours).is_err());
    }
}
