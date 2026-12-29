// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Days nobody works, past and coming, as a forecast reads them (Go's
//! internal/arch/daysoff.go).
//!
//! A forecast over time can take days off, such as Lebaran or Christmas.
//! Each step of a series then also reads how much of it is off, and how
//! far the nearest day off is before and after it, so the trees learn what
//! the days around a holiday do.

use super::steps::Cadence;
use crate::learner::DayOff;

/// How many columns days off add to each step.
pub(super) const INPUTS: usize = 3;

/// Stands for "no day off near", in days.
const FAR_OFF: i64 = 60;

/// Days off as calendar days, first to last, in order.
fn ranges(days: &[DayOff]) -> Vec<(i64, i64)> {
    let mut out: Vec<(i64, i64)> = days
        .iter()
        .map(|d| (d.first, d.last.max(d.first)))
        .collect();
    out.sort_by_key(|r| r.0);
    out
}

/// The days-off columns of a step covering n days from first: the share of
/// them off, the days from the step's start to the next day off (0 when
/// the step has one), and the days since the last one ended before it,
/// both at most [`FAR_OFF`].
fn step(ranges: &[(i64, i64)], first: i64, n: i64) -> [f32; INPUTS] {
    let (mut off, mut to, mut since) = (0, FAR_OFF, FAR_OFF);
    let last = first + n - 1;
    let near = ranges.iter().take_while(|r| r.0 <= first + FAR_OFF + n);
    for &(from, until) in near {
        if from > last {
            to = to.min(from - first);
        } else if until < first {
            since = since.min(first.saturating_sub(until));
        } else {
            off += until.min(last) - from.max(first) + 1;
            to = 0;
        }
    }
    [off as f32 / n as f32, to as f32, since as f32]
}

/// The days-off columns of the steps up to the slot last, as many as the
/// longest series has, and of the steps ahead of it. A shorter series
/// reads the end of them.
pub(super) fn inputs(
    days: &[DayOff],
    last: i64,
    longest: usize,
    ahead: usize,
    cadence: Cadence,
) -> Vec<[f32; INPUTS]> {
    let ranges = ranges(days);
    let first = last + 1 - longest as i64;
    (first..=last + ahead as i64)
        .map(|slot| {
            let (day, n) = cadence.days(slot);
            step(&ranges, day, n)
        })
        .collect()
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use mimir_data::dates::parse_date;

    fn day(v: &str) -> i64 {
        parse_date(v).unwrap().unix() / 86_400
    }

    #[test]
    fn a_step_knows_the_days_off_around_it() {
        let off = |first: &str, last: &str| DayOff {
            first: day(first),
            last: day(last),
            name: String::new(),
        };
        let days = [
            off("2026-12-24", "2026-12-25"),
            off("2026-12-10", "2026-12-10"),
        ];
        let ranges = ranges(&days);
        let at = day("2026-12-20");
        assert_eq!(step(&ranges, at, 1), [0.0, 4.0, 10.0]);
        assert_eq!(step(&ranges, at, 7), [2.0 / 7.0, 0.0, 10.0]);
        assert_eq!(step(&[], at, 1), [0.0, 60.0, 60.0]);
        // The 19th to the 21st, with two steps before the last.
        let all = inputs(&days, day("2026-12-20"), 2, 1, Cadence::Days);
        assert_eq!(all, [[0.0, 5.0, 9.0], [0.0, 4.0, 10.0], [0.0, 3.0, 11.0]]);
    }
}
