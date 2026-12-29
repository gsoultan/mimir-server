// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Solutions that run again on their own: every hour, day, week, month,
//! quarter, half year or year at a time, or each time another solution of the
//! team finishes.

use crate::log;
use chrono::{
    DateTime, Datelike as _, Days, Duration, Months, NaiveDate, NaiveDateTime, NaiveTime,
    Timelike as _, Utc,
};
use serde_json::Value;
use stormbreaker::driver::postgres::AsyncPgDb;

use super::queue::{self, Refused, Scheduled};
use super::store;
use crate::visits::zone::{self, Found, Zone};

/// Who starts the runs a schedule starts.
const BY_THE_CLOCK: &str = "schedule";

/// When a schedule without a time runs: 06:00.
const EARLY: u32 = 6 * 60;

/// Minutes after midnight of a time written HH:MM, or of a number of minutes;
/// none when it is neither.
pub fn minute_of(s: &str) -> Option<u32> {
    let Some((h, m)) = s.split_once(':') else {
        let f: f64 = s.parse().ok()?;
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        return (0.0..=24.0 * 60.0).contains(&f).then_some(f as u32);
    };
    let two: String = m.chars().take(2).collect();
    let number = |s: &str| s.strip_prefix('+').unwrap_or(s).parse::<u32>().ok();
    let (h, m) = (number(h)?, number(&two)?);
    (h <= 24 && m <= 59).then_some(h * 60 + m)
}

/// The newest time at or before `now` that a solution's `schedule` says to
/// run; none when it runs only after another solution.
pub fn last_due(schedule: &Value, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
    let text = |k: &str| schedule[k].as_str().unwrap_or("");
    let zone = match zone::find(text("time_zone")) {
        Found::Zone(z) if !text("time_zone").is_empty() => z,
        _ => Zone::here(),
    };
    let at = minute_of(text("at")).unwrap_or(EARLY);
    let local = zone.local(now);
    let on = |day: NaiveDate, minute: u32| -> NaiveDateTime {
        // 24:00 is the next day's midnight.
        day.and_time(NaiveTime::MIN) + Duration::minutes(i64::from(minute))
    };
    match text("every") {
        "hour" => {
            let hour = local.date().and_hms_opt(local.hour(), at % 60, 0)?;
            let t = zone.at(hour);
            Some(if t > now { t - Duration::hours(1) } else { t })
        }
        every @ ("day" | "week") => {
            let mut day = local.date();
            if zone.at(on(day, at)) > now {
                day = day.checked_sub_days(Days::new(1))?;
            }
            if every == "week" {
                let want = u32::try_from(schedule["weekday"].as_i64().unwrap_or(0)).ok()?;
                while weekday(on(day, at)) != want % 7 {
                    day = day.checked_sub_days(Days::new(1))?;
                }
            }
            Some(zone.at(on(day, at)))
        }
        every => {
            let n = months_in(every)?;
            let pick = |k: &str| u32::try_from(schedule[k].as_i64().unwrap_or(0)).unwrap_or(0);
            let (day, month) = (pick("day"), pick("month"));
            // The first month of the period now is in, and of those before.
            let today = local.date();
            let mut first = today
                .with_day(1)?
                .checked_sub_months(Months::new(today.month0() % n))?;
            loop {
                let t = zone.at(on(day_of_period(first, n, day, month)?, at));
                if t <= now {
                    return Some(t);
                }
                first = first.checked_sub_months(Months::new(n))?;
            }
        }
    }
}

/// How many months a monthly to yearly period has; none for what isn't one.
pub(super) fn months_in(every: &str) -> Option<u32> {
    match every {
        "month" => Some(1),
        "quarter" => Some(3),
        "semester" => Some(6),
        "year" => Some(12),
        _ => None,
    }
}

/// The day a period of `n` months from `first` runs on: `day` of its
/// `month`-th month. 0 is the last month or day, and so is a day the month
/// doesn't have.
fn day_of_period(first: NaiveDate, n: u32, day: u32, month: u32) -> Option<NaiveDate> {
    let month = if (1..=n).contains(&month) { month } else { n };
    let start = first.checked_add_months(Months::new(month - 1))?;
    match day {
        0 => None,
        day => start.with_day(day),
    }
    .or_else(|| {
        start
            .checked_add_months(Months::new(1))?
            .checked_sub_days(Days::new(1))
    })
}

/// The day of the week, 0 for Sunday.
fn weekday(t: NaiveDateTime) -> u32 {
    t.weekday().num_days_from_sunday()
}

/// Queues a run of a scheduled solution; false when one is waiting already, or
/// it is gone.
async fn begin(db: &AsyncPgDb, data: &str, id: &str) -> bool {
    match queue::start(db, data, id, None, BY_THE_CLOCK).await {
        Ok(_) => true,
        Err(Refused::Failed(e)) => {
            log::error(
                "solution: scheduled run",
                &[("solution_id", id.into()), ("error", (&e.message).into())],
            );
            false
        }
        Err(_) => false,
    }
}

/// Queues a run of each solution whose time has come since it last ran.
pub async fn run_due(db: &AsyncPgDb, data: &str, now: DateTime<Utc>) -> kakarot::Result<()> {
    let mut due: Vec<(String, DateTime<Utc>)> = queue::scheduled(db, None)
        .await?
        .into_iter()
        .filter_map(|s| last_due(&s.schedule, now).map(|t| (s, t)))
        .filter(|(s, t)| s.created < *t)
        .map(|(s, t)| (s.id, t))
        .collect();
    let ids: Vec<String> = due.iter().map(|(id, _)| id.clone()).collect();
    let latest = store::latest_runs(db, &ids).await?;
    due.retain(|(id, t)| latest.get(id).is_none_or(|r| r.create_time < *t));
    for (id, _) in &due {
        begin(db, data, id).await;
    }
    Ok(())
}

/// Queues the solutions of `team` that run after solution `id`.
pub async fn run_after(db: &AsyncPgDb, data: &str, team: &str, id: &str) -> kakarot::Result<()> {
    let after = |s: &Scheduled| s.schedule["after"].as_str() == Some(id) && s.id != id;
    for s in queue::scheduled(db, Some(team))
        .await?
        .iter()
        .filter(|s| after(s))
    {
        begin(db, data, &s.id).await;
    }
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use serde_json::json;

    fn t(s: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(s).unwrap().to_utc()
    }

    #[test]
    fn minutes_read() {
        for (s, want) in [
            ("06:00", Some(360)),
            ("6:5", Some(365)),
            ("24:00", Some(1440)),
            ("06:305", Some(390)),
            ("25:00", None),
            ("06:60", None),
            ("", None),
            ("x", None),
            ("90", Some(90)),
            ("-1", None),
        ] {
            assert_eq!(minute_of(s), want, "{s}");
        }
    }

    #[test]
    fn the_newest_time_a_schedule_says() {
        // A Wednesday, half past ten in Jakarta (UTC+7).
        let now = t("2026-12-09T10:30:00+07:00");
        for (schedule, want) in [
            (
                json!({"every": "day", "at": "06:00"}),
                "2026-12-09T06:00:00+07:00",
            ),
            (
                json!({"every": "day", "at": "11:00"}),
                "2026-12-08T11:00:00+07:00",
            ),
            (json!({"every": "day"}), "2026-12-09T06:00:00+07:00"),
            (
                json!({"every": "hour", "at": "00:45"}),
                "2026-12-09T09:45:00+07:00",
            ),
            (
                json!({"every": "week", "weekday": 1, "at": "07:00"}),
                "2026-12-07T07:00:00+07:00",
            ),
            (
                json!({"every": "week", "weekday": 3, "at": "11:00"}),
                "2026-12-02T11:00:00+07:00",
            ),
        ] {
            let mut schedule = schedule;
            schedule["time_zone"] = "Asia/Jakarta".into();
            assert_eq!(last_due(&schedule, now), Some(t(want)), "{schedule}");
        }
        assert_eq!(last_due(&json!({"after": "x"}), now), None);
    }

    /// Monthly to yearly schedules on fixed dates: the last day, a day past
    /// a short month's end, 29 February, the month of a quarter, half year or
    /// year, and a run time a clock change skips.
    #[test]
    fn the_newest_time_by_the_calendar() {
        let (jkt, ber) = ("Asia/Jakarta", "Europe/Berlin");
        for (zone, schedule, now, want) in [
            (
                jkt,
                json!({"every": "month"}),
                "2026-12-29T10:00:00+07:00",
                "2026-11-30T06:00:00+07:00",
            ),
            (
                jkt,
                json!({"every": "month"}),
                "2026-12-31T06:00:00+07:00",
                "2026-12-31T06:00:00+07:00",
            ),
            (
                jkt,
                json!({"every": "month", "day": 31}),
                "2027-03-15T00:00:00+07:00",
                "2027-02-28T06:00:00+07:00",
            ),
            (
                jkt,
                json!({"every": "month", "day": 30}),
                "2028-03-01T00:00:00+07:00",
                "2028-02-29T06:00:00+07:00",
            ),
            (
                jkt,
                json!({"every": "month", "day": 1, "at": "08:00"}),
                "2027-01-01T07:59:00+07:00",
                "2026-12-01T08:00:00+07:00",
            ),
            (
                jkt,
                json!({"every": "quarter"}),
                "2026-12-29T00:00:00+07:00",
                "2026-09-30T06:00:00+07:00",
            ),
            (
                jkt,
                json!({"every": "quarter", "day": 1, "month": 1}),
                "2026-12-29T00:00:00+07:00",
                "2026-10-01T06:00:00+07:00",
            ),
            (
                jkt,
                json!({"every": "quarter", "day": 15, "month": 2}),
                "2026-11-14T00:00:00+07:00",
                "2026-08-15T06:00:00+07:00",
            ),
            (
                jkt,
                json!({"every": "semester"}),
                "2026-12-29T00:00:00+07:00",
                "2026-06-30T06:00:00+07:00",
            ),
            (
                jkt,
                json!({"every": "year", "at": "23:00"}),
                "2026-12-31T22:00:00+07:00",
                "2025-12-31T23:00:00+07:00",
            ),
            (
                jkt,
                json!({"every": "year", "month": 2, "day": 29}),
                "2027-06-01T00:00:00+07:00",
                "2027-02-28T06:00:00+07:00",
            ),
            (
                ber,
                json!({"every": "month", "at": "02:30"}),
                "2026-04-02T00:00:00+02:00",
                "2026-03-31T02:30:00+02:00",
            ),
        ] {
            let mut schedule = schedule;
            schedule["time_zone"] = zone.into();
            assert_eq!(last_due(&schedule, t(now)), Some(t(want)), "{schedule}");
        }
        // The clocks go back on 25 October 2026 in Berlin, so 02:30 comes
        // twice, and forward on 29 March, so it doesn't come at all; the run
        // is on that day either way.
        for (day, now, on) in [
            (25, "2026-10-26T00:00:00+01:00", "2026-10-25"),
            (29, "2026-03-30T00:00:00+02:00", "2026-03-29"),
        ] {
            let schedule = json!({"every": "month", "day": day, "at": "02:30", "time_zone": ber});
            let got = last_due(&schedule, t(now)).unwrap();
            assert_eq!(got.date_naive().to_string(), on);
        }
    }
}
