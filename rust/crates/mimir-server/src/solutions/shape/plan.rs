// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! A plan: rows given to people over working days. Each day is filled best
//! rows first, must rows before all; by place ([`super::route`]), each day
//! is the shortest drive.

use std::sync::Arc;

use mimir_api::mimir::v1::SolutionResult as Settings;
use mimir_data::gotime::{self, Tok};
use serde_json::{json, Map, Value};

use super::cells::{day_of, json_number, today_utc, yes, Cells};
use super::held::{By, Held, Row};
use super::people::{self, From, Person, Takers};
use super::ready::{Checking, Columns};
use super::route::Route;
use super::similar::Similar;
use super::{stream, Reader, Shaped};
use crate::solutions::calc::format_date;
use crate::solutions::cond::eq_fold;

const PERSON: &str = "Person";
const DAY: &str = "Day";
const STOP: &str = "Stop";

/// Go's `maxShapePlanDays` and `maxPlanPerDay`.
const MAX_DAYS: i32 = 60;
const MAX_PER_DAY: i32 = 200;

/// `time.DateOnly`.
const DATE_ONLY: &[Tok] = &[
    Tok::LongYear,
    Tok::Lit("-"),
    Tok::ZeroMonth,
    Tok::Lit("-"),
    Tok::ZeroDay,
];

pub struct Plan {
    people: From,
    /// The column that says whose a row is.
    takes: Option<usize>,
    pub by: By,
    /// What to offer at each visit, from similar ids: one visit for each.
    offers: Option<Similar>,
    pub days: usize,
    pub per_day: usize,
    weekdays: [bool; 7],
    /// The first day it may use; tomorrow when none.
    start: Option<i64>,
    /// The column of rows that must go in.
    must: Option<usize>,
    pub cap: Option<Cap>,
    route: Option<Route>,
}

/// How many rows a day one person takes with a value, such as 2 prospects.
pub struct Cap {
    col: usize,
    value: String,
    pub per_day: usize,
}

/// What a plan works with, once its rows are held.
pub struct Work<'w, 'a> {
    pub cols: &'w Columns,
    pub people: Vec<Person>,
    pub takers: Takers,
    /// The working days, as days since 1970-01-01.
    pub days: Vec<i64>,
    pub warnings: Vec<String>,
    /// The columns with what to offer, after the kept ones.
    pub offered: Vec<String>,
    pub next: Reader<'a>,
}

fn days(r: &Settings) -> Result<(usize, usize, [bool; 7], Option<i64>), String> {
    let days = if r.days == 0 { 5 } else { r.days };
    let per_day = if r.per_day == 0 { 8 } else { r.per_day };
    if !(1..=MAX_DAYS).contains(&days) {
        return Err(format!("Plan between 1 and {MAX_DAYS} days"));
    }
    if !(1..=MAX_PER_DAY).contains(&per_day) {
        return Err(format!(
            "Plan between 1 and {MAX_PER_DAY} rows a day for each person"
        ));
    }
    let mut on = [false; 7];
    for d in &r.weekdays {
        match usize::try_from(*d).ok().and_then(|d| on.get_mut(d)) {
            Some(day) => *day = true,
            None => return Err("Weekdays go from 0 (Sunday) to 6 (Saturday)".into()),
        }
    }
    if r.weekdays.is_empty() {
        on = [false, true, true, true, true, true, false];
    }
    let start = match r.start.as_str() {
        "" => None,
        s => Some(gotime::parse(DATE_ONLY, s).ok_or("Give the start date as YYYY-MM-DD")?),
    };
    let count = |n: i32| usize::try_from(n).unwrap_or(1);
    Ok((count(days), count(per_day), on, start.map(|t| day_of(&t))))
}

/// A day as the result writes it.
#[allow(clippy::cast_precision_loss)]
pub fn date(day: i64) -> String {
    format_date(day as f64)
}

impl Plan {
    pub fn new(c: &Checking<'_>) -> Result<Plan, String> {
        let r = c.r;
        let (people, takes) = people::of_settings(c)?;
        let by = c.by("to put first")?;
        let mut offers = None;
        if !r.from_list.trim().is_empty() {
            let key = c
                .key
                .ok_or("Pick the id column: each id gets one visit with what to offer")?;
            offers = Some(Similar::new(c, key)?);
        }
        let (days, per_day, weekdays, start) = days(r)?;
        let must = c.find.any(&r.must, "of rows that must go in")?;
        let cap = match c.find.any(&r.cap_column, "to limit a day")? {
            Some(_) if r.cap_per_day < 1 || r.cap_value.trim().is_empty() => {
                return Err(format!(
                    "Say which value of {} to limit, and to how many a day",
                    r.cap_column
                ));
            }
            col => col.map(|col| Cap {
                col,
                value: r.cap_value.trim().to_owned(),
                per_day: usize::try_from(r.cap_per_day).unwrap_or(1),
            }),
        };
        let route = if r.route { Some(Route::new(c)?) } else { None };
        Ok(Plan {
            people,
            takes,
            by,
            offers,
            days,
            per_day,
            weekdays,
            start,
            must,
            cap,
            route,
        })
    }

    /// The columns of a plan by place with each row's place.
    pub fn places(&self) -> [Option<usize>; 2] {
        self.route
            .as_ref()
            .map_or([None, None], |r| [Some(r.lat), Some(r.lon)])
    }

    /// Its working days: as many as it has from its start on its weekdays.
    /// Go's `planDays`.
    fn working_days(&self) -> Vec<i64> {
        let from = self.start.unwrap_or_else(|| today_utc() + 1);
        // 1970-01-01 was a Thursday.
        let on = |d: &i64| {
            let weekday = usize::try_from((d + 4).rem_euclid(7)).unwrap_or(0);
            self.weekdays.get(weekday).copied().unwrap_or(false)
        };
        (from..).filter(on).take(self.days).collect()
    }

    /// Whether a row must go in.
    pub fn is_must(&self, row: &Row) -> bool {
        self.must.is_some() && yes(row.cell(self.must))
    }

    /// Whether a row counts toward the cap a day.
    pub fn is_capped(&self, row: &Row) -> bool {
        self.cap
            .as_ref()
            .is_some_and(|c| eq_fold(row.cell(Some(c.col)), &c.value))
    }

    pub fn apply<'a>(&self, cols: &Columns, mut next: Reader<'a>) -> Result<Shaped<'a>, String> {
        let mut rows = self.by.hold(&mut next, "plan", |_| true)?;
        let mut offered = Vec::new();
        if let Some(similar) = &self.offers {
            rows = similar.offers(cols, self.by.col, rows, &mut next.ticks)?;
            offered = similar.offer_header();
        }
        let column = self.takes.map_or("", |i| cols.name(i));
        let (people, warnings) = self.people.people(&rows, self.takes, column)?;
        rows.sort_by_cached_key(|h| !self.is_must(&h.row));
        // Within must and not, best first; both sorts keep ties in order.
        let musts = rows.partition_point(|h| self.is_must(&h.row));
        let (first, rest) = rows.split_at_mut(musts);
        self.by.sort(first);
        self.by.sort(rest);
        let work = Work {
            cols,
            takers: Takers::new(self.takes, &people),
            people,
            days: self.working_days(),
            warnings,
            offered,
            next,
        };
        match &self.route {
            Some(route) => route.apply(self, work, rows),
            None => self.fill(work, rows),
        }
    }

    /// Spreads the best rows over each person's working days, each to the
    /// person with the fewest so far, on their first day with room. Go's
    /// `planRows`.
    fn fill<'a>(&self, mut w: Work<'_, 'a>, rows: Vec<Held>) -> Result<Shaped<'a>, String> {
        let mut load: Vec<Load> = w
            .people
            .iter()
            .map(|p| Load::new(p, &w.days, self))
            .collect();
        let mut placed: Vec<(usize, usize, Held)> = Vec::new();
        let mut left = 0_usize;
        for h in rows {
            w.next.ticks.tick(1)?;
            let capped = self.is_capped(&h.row);
            let free = |i: usize| load.get(i).and_then(|l| Some((l.day(capped)?, l.total)));
            let mut best: Option<(usize, usize, usize)> = None;
            for &i in w.takers.of(&h.row).iter() {
                if let Some((day, total)) = free(i) {
                    if best.is_none_or(|(_, _, least)| total < least) {
                        best = Some((i, day, total));
                    }
                }
            }
            match best.and_then(|(i, day, _)| Some((i, day, load.get_mut(i)?))) {
                Some((i, day, l)) => {
                    l.add(day, capped, self);
                    placed.push((i, day, h));
                }
                None => left += 1,
            }
        }
        placed.sort_by_key(|(person, day, _)| (*person, *day));
        let notes = w.notes(left, |i| Share {
            rows: load.get(i).map_or(0, |l| l.total),
            ..Share::default()
        });
        let names: Vec<String> = w.people.into_iter().map(|p| p.name).collect();
        let days: Vec<String> = w.days.iter().map(|d| date(*d)).collect();
        let keep = Arc::clone(&w.cols.keep);
        let mut last = None;
        let mut stop = 0;
        let rows = placed.into_iter().map(move |(person, day, h)| {
            if last != Some((person, day)) {
                (last, stop) = (Some((person, day)), 0);
            }
            stop += 1;
            let first = [
                names.get(person).cloned().unwrap_or_default(),
                days.get(day).cloned().unwrap_or_default(),
                stop.to_string(),
            ];
            keep.after(first, h)
        });
        let mut header = w.cols.header(&[PERSON, DAY, STOP]);
        header.append(&mut w.offered);
        Ok(Shaped {
            header,
            rows: stream(rows),
            key: w.cols.kept_key(3),
            notes: Some(Value::Object(notes)),
        })
    }
}

/// One person's days so far.
struct Load {
    /// Rows and capped rows of each day; none for a day off.
    days: Vec<Option<(usize, usize)>>,
    total: usize,
    limit: usize,
    /// The first day with room for a row, and for a capped one. Days only
    /// fill up, so neither goes back.
    open: usize,
    open_capped: usize,
}

impl Load {
    fn new(p: &Person, days: &[i64], plan: &Plan) -> Load {
        let mut l = Load {
            days: days
                .iter()
                .map(|d| (!p.off.contains(d)).then_some((0, 0)))
                .collect(),
            total: 0,
            // The most they take over the whole plan.
            limit: usize::try_from(p.limit)
                .ok()
                .filter(|n| *n > 0)
                .unwrap_or(usize::MAX),
            open: 0,
            open_capped: 0,
        };
        l.look(plan);
        l
    }

    /// The first day with room; none when there is none left.
    fn day(&self, capped: bool) -> Option<usize> {
        let day = if capped { self.open_capped } else { self.open };
        (day < self.days.len() && self.total < self.limit).then_some(day)
    }

    fn add(&mut self, day: usize, capped: bool, plan: &Plan) {
        if let Some(Some((rows, some))) = self.days.get_mut(day) {
            *rows += 1;
            *some += usize::from(capped);
        }
        self.total += 1;
        self.look(plan);
    }

    fn look(&mut self, plan: &Plan) {
        let cap = plan.cap.as_ref().map_or(usize::MAX, |c| c.per_day);
        let next = |from: usize, room: &dyn Fn(usize, usize) -> bool| {
            let mut days = self.days.iter().enumerate().skip(from);
            days.find(|(_, d)| d.is_some_and(|(rows, capped)| room(rows, capped)))
                .map_or(self.days.len(), |(i, _)| i)
        };
        let open = next(self.open, &|rows, _| rows < plan.per_day);
        let open_capped = next(self.open_capped, &|rows, capped| {
            rows < plan.per_day && capped < cap
        });
        (self.open, self.open_capped) = (open, open_capped);
    }
}

/// What the notes say of one person. Go's `planShare`.
#[derive(Clone, Copy, Default)]
pub struct Share {
    pub rows: usize,
    pub km: f64,
    /// Where a plan by place starts their day.
    pub lat: f64,
    pub lon: f64,
}

impl Work<'_, '_> {
    /// What a plan found besides its rows. Go's `planNotes`.
    pub fn notes(&self, left: usize, share: impl Fn(usize) -> Share) -> Map<String, Value> {
        let people: Vec<Value> = self
            .people
            .iter()
            .enumerate()
            .map(|(i, p)| {
                let s = share(i);
                let off = self.days.iter().filter(|d| p.off.contains(d)).count();
                let mut o = Map::new();
                o.insert("name".into(), p.name.as_str().into());
                o.insert("rows".into(), s.rows.into());
                if off > 0 {
                    o.insert("days_off".into(), off.into());
                }
                o.insert("work_days".into(), (self.days.len() - off).into());
                for (name, v) in [("km", s.km), ("lat", s.lat), ("lon", s.lon)] {
                    if v != 0.0 {
                        o.insert(name.into(), json_number(v));
                    }
                }
                Value::Object(o)
            })
            .collect();
        let days: Vec<String> = self.days.iter().map(|d| date(*d)).collect();
        let mut notes = Map::new();
        notes.insert("left_out".into(), left.into());
        notes.insert("people".into(), people.into());
        notes.insert("days".into(), json!(days));
        if !self.warnings.is_empty() {
            notes.insert("warnings".into(), json!(self.warnings));
        }
        notes
    }
}
