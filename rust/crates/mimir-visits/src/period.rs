// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The calendar periods a question can answer for, instead of a number of
//! days: a day, a week from Monday to Sunday, a month, a quarter (January
//! to March and so on), a half year (January to June, July to December)
//! or a year.

use mimir_data::gotime::{days_from_civil, from_unix};

use crate::history::Question;

/// The most calendar periods a question can count and skip together.
pub const MAX_PERIODS: i64 = 24;

/// A calendar period. Its names are those the API and a kept question use.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Period {
    Day,
    Week,
    Month,
    Quarter,
    Semester,
    Year,
}

impl Period {
    /// The period with this name.
    pub fn named(name: &str) -> Option<Period> {
        Some(match name {
            "day" => Period::Day,
            "week" => Period::Week,
            "month" => Period::Month,
            "quarter" => Period::Quarter,
            "semester" => Period::Semester,
            "year" => Period::Year,
            _ => return None,
        })
    }

    /// The most days it can have.
    fn longest(self) -> i64 {
        match self {
            Period::Day => 1,
            Period::Week => 7,
            Period::Month => 31,
            Period::Quarter => 92,
            Period::Semester => 184,
            Period::Year => 366,
        }
    }

    /// How many months it has; none for a day or a week.
    fn months(self) -> Option<i64> {
        match self {
            Period::Day | Period::Week => None,
            Period::Month => Some(1),
            Period::Quarter => Some(3),
            Period::Semester => Some(6),
            Period::Year => Some(12),
        }
    }

    /// The first day of the period that holds `day`, and of the one after
    /// it. Days are counted from 1 January 1970.
    fn around(self, day: i64) -> (i64, i64) {
        let Some(n) = self.months() else {
            return match self {
                // 1 January 1970 was a Thursday, three days into its week.
                Period::Week => {
                    let monday = day - (day + 3).rem_euclid(7);
                    (monday, monday + 7)
                }
                _ => (day, day + 1),
            };
        };
        let date = from_unix(day * 86_400, 0);
        // Months counted from January of year 0.
        let month = date.year * 12 + i64::from(date.month) - 1;
        let first = month - month.rem_euclid(n);
        (month_start(first), month_start(first + n))
    }

    /// The first day of the period that holds `day`.
    pub fn start(self, day: i64) -> i64 {
        self.around(day).0
    }

    /// The first day of the period after the one that holds `day`.
    pub fn next(self, day: i64) -> i64 {
        self.around(day).1
    }
}

/// The first day of a month, counted from January of year 0.
fn month_start(month: i64) -> i64 {
    let of_year = u32::try_from(month.rem_euclid(12)).unwrap_or(0) + 1;
    days_from_civil(month.div_euclid(12), of_year, 1)
}

impl Question {
    /// The calendar period it answers for; none when it answers for a number
    /// of days.
    fn calendar(&self) -> Option<Period> {
        Period::named(&self.period)
    }

    /// How many periods it covers.
    fn periods(&self) -> i64 {
        self.count.max(1)
    }

    /// The days it answers for as of `day`: from the first up to the second,
    /// which isn't included. With a period, it is `count` whole periods
    /// after `skip` more, from the next one on; or, when it asks for the
    /// rest, what is left of the period `day` is in and `count` - 1 more.
    /// Without one, it is the `ahead` days from `day`.
    pub fn window(&self, day: i64) -> (i64, i64) {
        let Some(period) = self.calendar() else {
            return (day, day + self.ahead);
        };
        let after = |from: i64, n: i64| (0..n).fold(from, |to, _| period.next(to));
        let next = period.next(day);
        if self.rest {
            return (day, after(next, self.periods() - 1));
        }
        let from = after(next, self.skip);
        (from, after(from, self.periods()))
    }

    /// The first date from `first` on whose answer isn't known, when the days
    /// before `known` are.
    pub fn known_before(&self, known: i64, first: i64) -> i64 {
        if self.calendar().is_none() {
            return known - self.ahead;
        }
        // The later the date, the later its window ends.
        let whole = |day: i64| self.window(day).1 <= known;
        let back = (first..known).rev().take_while(|&day| !whole(day));
        known - back.count() as i64
    }

    /// The most days from a date to the end of its answer.
    pub fn reach(&self) -> i64 {
        let Some(period) = self.calendar() else {
            return self.ahead;
        };
        let whole = self.periods() + self.skip + i64::from(!self.rest);
        whole * period.longest()
    }

    /// What a calendar question's window is called: "next_month",
    /// "next_3_months", "next_month_after_1", "rest_of_month",
    /// "rest_of_month_and_2_more"; none for a question without a period.
    pub fn span(&self) -> Option<String> {
        self.calendar()?;
        let (n, p) = (self.periods(), &self.period);
        Some(match (self.rest, n) {
            (true, 1) => format!("rest_of_{p}"),
            (true, _) => format!("rest_of_{p}_and_{}_more", n - 1),
            (false, _) => {
                let next = match n {
                    1 => format!("next_{p}"),
                    _ => format!("next_{n}_{p}s"),
                };
                match self.skip {
                    0 => next,
                    skip => format!("{next}_after_{skip}"),
                }
            }
        })
    }

    /// The clues a calendar question adds: how many days until the period
    /// starts and how long it is, or how many days of it are left.
    pub fn period_columns(&self) -> Vec<String> {
        match self.span() {
            None => Vec::new(),
            Some(span) if self.rest => vec![format!("{span}_days_left")],
            Some(span) => vec![format!("days_until_{span}"), format!("{span}_days")],
        }
    }

    /// The values of [`period_columns`](Question::period_columns) as of `day`.
    pub fn period_clues(&self, day: i64) -> Vec<f64> {
        if self.calendar().is_none() {
            return Vec::new();
        }
        let (from, to) = self.window(day);
        let long = (to - from) as f64;
        if self.rest {
            vec![long]
        } else {
            vec![(from - day) as f64, long]
        }
    }

    /// What is wrong with how far ahead it looks.
    pub(crate) fn check_window(&self, most_days: i64) -> Result<(), String> {
        let counts = self.count != 0 || self.skip != 0 || self.rest;
        if self.period.is_empty() {
            if self.ahead < 1 || self.ahead > most_days {
                return Err(format!(
                    "the question looks {} days ahead; pick 1 to {most_days}",
                    self.ahead
                ));
            }
            if counts {
                return Err("pick a calendar period to count, skip or finish".into());
            }
            return Ok(());
        }
        if self.calendar().is_none() {
            return Err("answer for a day, week, month, quarter, half year or year".into());
        }
        let together = self.periods().saturating_add(self.skip);
        if self.count < 0 || self.skip < 0 || together > MAX_PERIODS {
            return Err(format!(
                "count and skip at most {MAX_PERIODS} periods together"
            ));
        }
        if self.rest && self.skip > 0 {
            return Err("the rest of this period can't skip periods; skip them or answer for the rest, not both".into());
        }
        Ok(())
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::daysoff::{date, parse_day};

    fn day(s: &str) -> i64 {
        parse_day(s).unwrap()
    }

    fn period(p: &str) -> Question {
        Question {
            period: p.into(),
            ..Question::default()
        }
    }

    fn rest(p: &str) -> Question {
        Question {
            rest: true,
            ..period(p)
        }
    }

    fn many(p: &str, count: i64, skip: i64) -> Question {
        Question {
            count,
            skip,
            ..period(p)
        }
    }

    /// Short months, 29 February, the last day, weeks from Monday, quarters,
    /// half years and years, counting, skipping and the rest of a period.
    #[test]
    fn windows_follow_the_calendar() {
        let days = Question {
            ahead: 30,
            ..Question::default()
        };
        let more = Question {
            count: 4,
            ..rest("month")
        };
        // The last is the last day covered.
        for (q, on, from, to) in [
            (days, "2026-12-29", "2026-12-29", "2027-01-27"),
            (period("day"), "2026-12-31", "2027-01-01", "2027-01-01"),
            (rest("day"), "2026-12-31", "2026-12-31", "2026-12-31"),
            (period("week"), "2026-12-29", "2027-01-04", "2027-01-10"), // a Tuesday
            (period("week"), "2026-12-28", "2027-01-04", "2027-01-10"), // a Monday
            (period("week"), "2027-01-03", "2027-01-04", "2027-01-10"), // a Sunday
            (rest("week"), "2027-01-03", "2027-01-03", "2027-01-03"),
            (period("month"), "2027-01-31", "2027-02-01", "2027-02-28"),
            (period("month"), "2028-01-30", "2028-02-01", "2028-02-29"),
            (period("month"), "2028-02-29", "2028-03-01", "2028-03-31"),
            (period("month"), "2026-11-30", "2026-12-01", "2026-12-31"),
            (period("month"), "2026-12-01", "2027-01-01", "2027-01-31"),
            (rest("month"), "2026-09-10", "2026-09-10", "2026-09-30"),
            (more, "2026-09-10", "2026-09-10", "2026-12-31"),
            (
                many("month", 3, 0),
                "2026-12-29",
                "2027-01-01",
                "2027-03-31",
            ),
            (
                many("month", 0, 1),
                "2026-08-31",
                "2026-10-01",
                "2026-10-31",
            ),
            (period("quarter"), "2026-11-15", "2027-01-01", "2027-03-31"),
            (period("quarter"), "2026-09-30", "2026-10-01", "2026-12-31"),
            (rest("quarter"), "2026-05-02", "2026-05-02", "2026-06-30"),
            (period("semester"), "2026-03-01", "2026-07-01", "2026-12-31"),
            (period("semester"), "2026-07-01", "2027-01-01", "2027-06-30"),
            (period("year"), "2026-12-31", "2027-01-01", "2027-12-31"),
            (many("year", 2, 1), "2026-06-01", "2028-01-01", "2029-12-31"),
        ] {
            let (first, end) = q.window(day(on));
            assert_eq!(
                (date(first), date(end - 1)),
                (from.to_owned(), to.to_owned()),
                "{q:?} on {on}"
            );
            assert!(end - day(on) <= q.reach(), "{q:?} on {on}");
        }
    }

    #[test]
    fn periods_start_and_follow_each_other() {
        for (p, on, start, next) in [
            (Period::Week, "1970-01-01", "1969-12-29", "1970-01-05"),
            (Period::Week, "1969-12-28", "1969-12-22", "1969-12-29"),
            (Period::Month, "2024-02-29", "2024-02-01", "2024-03-01"),
            (Period::Quarter, "2026-12-31", "2026-10-01", "2027-01-01"),
            (Period::Semester, "2026-06-30", "2026-01-01", "2026-07-01"),
            (Period::Year, "2028-02-29", "2028-01-01", "2029-01-01"),
            (Period::Day, "2026-03-29", "2026-03-29", "2026-03-30"),
        ] {
            let d = day(on);
            assert_eq!(
                (date(p.start(d)), date(p.next(d))),
                (start.to_owned(), next.to_owned()),
                "{p:?} of {on}"
            );
        }
    }

    #[test]
    fn windows_have_names() {
        let two = Question {
            count: 2,
            ..rest("quarter")
        };
        for (q, name) in [
            (period("month"), "next_month"),
            (many("month", 3, 0), "next_3_months"),
            (many("month", 1, 1), "next_month_after_1"),
            (many("week", 2, 3), "next_2_weeks_after_3"),
            (rest("year"), "rest_of_year"),
            (two, "rest_of_quarter_and_1_more"),
        ] {
            assert_eq!(q.span().as_deref(), Some(name));
        }
        assert_eq!(Question::default().span(), None);
        assert!(Question::default().period_columns().is_empty());
    }
}
