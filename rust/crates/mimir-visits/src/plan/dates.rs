// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The days a plan visits on: from its start, without the weekdays it
//! skips and the days off, and each salesperson's own leave among them.
//! Go's `planDates` and `applyDaysOff`.

use std::collections::{HashMap, HashSet};

use mimir_data::gotime::{self, Tok::*};
use mimir_data::text::go_quote;

use super::settings::{Person, Settings};
use crate::daysoff::DayOff;
use crate::forecast::{equal_fold, go_lower};

/// A date written YYYY-MM-DD, as days since 1970.
pub fn date_only(s: &str) -> Option<i64> {
    let t = gotime::parse(&[LongYear, Lit("-"), ZeroMonth, Lit("-"), ZeroDay], s)?;
    Some(gotime::days_from_civil(t.year, t.month, t.day))
}

/// The weekday of a day since 1970: 0 is Sunday.
fn weekday(day: i64) -> i64 {
    (day + 4).rem_euclid(7)
}

/// The dates a plan visits on; `today` is the day in its time zone.
pub fn plan_dates(set: &Settings, today: i64) -> Result<Vec<i64>, String> {
    let start = if set.start_date.is_empty() {
        today
    } else {
        date_only(&set.start_date).ok_or_else(|| {
            format!(
                "{} isn't a date; use YYYY-MM-DD.",
                go_quote(&set.start_date)
            )
        })?
    };
    let out: Vec<i64> = (start..start.saturating_add(set.days))
        .filter(|&d| !set.skip_weekdays.contains(&weekday(d)))
        .collect();
    if out.is_empty() {
        return Err("Every day of the plan is skipped; plan more days or skip fewer.".into());
    }
    Ok(out)
}

/// One salesperson's days off among a plan's dates: the plan days, from
/// 1, and the days off they came from.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Leave {
    pub days: Vec<i64>,
    pub from: Vec<DayOff>,
}

/// What a days-off list does to a plan's dates: the dates left, the days
/// off it kept clear, and each salesperson's own.
#[derive(Debug, Default, PartialEq)]
pub(super) struct Off {
    pub dates: Vec<i64>,
    pub kept: Vec<DayOff>,
    pub leave: HashMap<String, Leave>,
}

/// Takes the days off for everyone out of `dates`, and finds each of
/// `people`'s own among those left.
pub(super) fn apply_days_off(dates: &[i64], list: &[DayOff], people: &[Person]) -> Off {
    let mut out = Off {
        dates: dates.to_vec(),
        ..Off::default()
    };
    let (Some(&first), Some(&last)) = (dates.first(), dates.last()) else {
        return out;
    };
    let within: Vec<&DayOff> = list
        .iter()
        .filter(|d| d.end >= first && d.start <= last)
        .collect();
    let ids: HashSet<String> = people.iter().map(|sp| go_lower(&sp.id)).collect();
    out.kept = within
        .iter()
        .filter(|d| d.everyone() || ids.contains(&go_lower(&d.salesperson)))
        .map(|d| (*d).clone())
        .collect();
    out.dates
        .retain(|&day| !within.iter().any(|d| d.everyone() && d.covers(day)));
    let own: Vec<&DayOff> = within.into_iter().filter(|d| !d.everyone()).collect();
    for sp in people {
        let theirs: Vec<&DayOff> = own
            .iter()
            .filter(|d| equal_fold(&d.salesperson, &sp.id))
            .copied()
            .collect();
        let mut l = Leave::default();
        for (day, i) in out.dates.iter().zip(1i64..) {
            let Some(d) = theirs.iter().find(|d| d.covers(*day)) else {
                continue;
            };
            l.days.push(i);
            if l.from.last() != Some(*d) {
                l.from.push((*d).clone());
            }
        }
        if !l.days.is_empty() {
            out.leave.insert(sp.id.clone(), l);
        }
    }
    out
}

/// The plan day, from 1, to visit a customer whose next order a forecast
/// expects on plan day `likely`: the last date before that order's day,
/// or the first; 0 when `likely` is 0. Go's `visitDay`.
pub(super) fn visit_day(dates: &[i64], today: i64, likely: i64) -> i64 {
    if likely <= 0 {
        return 0;
    }
    let before = today.saturating_add(likely - 2); // the day before the order
    dates
        .iter()
        .zip(1i64..)
        .filter(|(d, _)| **d <= before)
        .map(|(_, i)| i)
        .last()
        .unwrap_or(1)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn weekdays_and_dates() {
        assert_eq!(weekday(0), 4); // 1 January 1970 was a Thursday
        assert_eq!(weekday(date_only("2026-12-27").unwrap()), 0);
        assert_eq!(date_only("2026-2-3"), None);
        let set = Settings {
            days: 3,
            start_date: "2026-12-26".into(),
            skip_weekdays: vec![0],
            ..Settings::default()
        };
        let sat = date_only("2026-12-26").unwrap();
        assert_eq!(plan_dates(&set, 0).unwrap(), [sat, sat + 2]);
        assert_eq!(visit_day(&[sat, sat + 2], sat, 4), 2);
        assert_eq!(visit_day(&[sat, sat + 2], sat, 1), 1);
        assert_eq!(visit_day(&[sat, sat + 2], sat, 0), 0);
    }
}
