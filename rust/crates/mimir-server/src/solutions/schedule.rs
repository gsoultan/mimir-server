// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Solutions that run again on their own (internal/api's
//! solutionschedule.go): every hour, day or week at a time, or each time
//! another solution of the team finishes.

use crate::log;
use chrono::{DateTime, Days, Duration, NaiveDateTime, NaiveTime, Timelike as _, Utc};
use serde_json::Value;
use stormbreaker::driver::postgres::AsyncPgDb;

use super::queue::{self, Refused, Scheduled};
use super::store;
use crate::visits::zone::{self, Found, Zone};

/// Who starts the runs a schedule starts.
const BY_THE_CLOCK: &str = "schedule";

/// When a schedule without a time runs: 06:00.
const EARLY: u32 = 6 * 60;

/// Minutes after midnight of a time written HH:MM, or of a number of
/// minutes; none when it is neither. Go's `minuteOf`.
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
/// run; none when it runs only after another solution. Go's `lastDue`.
pub fn last_due(schedule: &Value, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
    let text = |k: &str| schedule[k].as_str().unwrap_or("");
    let zone = match zone::find(text("time_zone")) {
        Found::Zone(z) if !text("time_zone").is_empty() => z,
        _ => Zone::here(),
    };
    let at = minute_of(text("at")).unwrap_or(EARLY);
    let local = zone.local(now);
    let on = |day: chrono::NaiveDate, minute: u32| -> NaiveDateTime {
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
        _ => None,
    }
}

/// The day of the week, 0 for Sunday.
fn weekday(t: NaiveDateTime) -> u32 {
    use chrono::Datelike as _;
    t.weekday().num_days_from_sunday()
}

/// Queues a run of a scheduled solution; false when one is waiting
/// already, or it is gone. Go's `startScheduled`.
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
/// Go's `runSchedules`.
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

/// Queues the solutions of `team` that run after solution `id`. Go's
/// `runAfter`.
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
    fn minutes_read_as_go_reads_them() {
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
}
